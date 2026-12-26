//! Daemon service core: index ownership + IPC request dispatch.
//!
//! The index lives behind `RwLock<Arc<IndexReader>>`. Rebuilds write a fresh
//! segment set into a staging directory and publish it by directory rename, so
//! in-flight readers keep mapping the old (still-linked) files while new
//! connections open the new set — no torn reads, near-zero swap cost.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::Sender as StdSender;

use anyhow::{Context, Result};
use rustfinder_core::fs::{DocMeta, Kind};
use rustfinder_core::index::{build as build_index, IndexReader, IndexStats};
use rustfinder_core::tags::TagSet;
use rustfinder_ipc::{
    decode_request, encode_response, EntryDto, HitDto, PreviewDto, Request, Response,
    MAX_FRAME_BYTES,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tracing::{debug, info, warn};

use crate::thumbnailer::Thumbnailer;
use crate::watcher::WatchCmd;

pub struct Service {
    reader: std::sync::RwLock<Arc<IndexReader>>,
    index_dir: PathBuf,
    root: Mutex<PathBuf>,
    thumb: Arc<Thumbnailer>,
    watch_cmd: StdSender<WatchCmd>,
}

impl Service {
    pub fn new(
        reader: IndexReader,
        index_dir: PathBuf,
        root: PathBuf,
        thumb: Arc<Thumbnailer>,
        watch_cmd: StdSender<WatchCmd>,
    ) -> Self {
        Service {
            reader: std::sync::RwLock::new(Arc::new(reader)),
            index_dir,
            root: Mutex::new(root),
            thumb,
            watch_cmd,
        }
    }

    fn reader(&self) -> Arc<IndexReader> {
        Arc::clone(&self.reader.read().unwrap())
    }

    fn root(&self) -> PathBuf {
        self.root.lock().unwrap().clone()
    }

    /// Rebuild the index from the current root (blocking work moved off-thread)
    /// and atomically-ish publish it. Returns fresh stats.
    pub async fn rebuild(self: &Arc<Self>) -> Result<IndexStats> {
        let root = self.root();
        let index_dir = self.index_dir.clone();
        let stats = tokio::task::spawn_blocking(move || build_and_publish(&root, &index_dir))
            .await
            .context("index build task panicked")??;

        let reader = IndexReader::open(&self.index_dir)
            .context("reopen index after rebuild")?;
        *self.reader.write().unwrap() = Arc::new(reader);
        Ok(stats)
    }

    /// Fire-and-forget rebuild (after tag writes / fs bursts already debounced).
    pub fn rebuild_async(self: &Arc<Self>) {
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            match svc.rebuild().await {
                Ok(s) => debug!(docs = s.docs, terms = s.terms, "index rebuilt"),
                Err(e) => warn!(error = %e, "index rebuild failed"),
            }
        });
    }

    async fn handle(self: &Arc<Self>, req: Request) -> Response {
        match req {
            Request::Ping => Response::Pong {
                protocol: rustfinder_ipc::PROTOCOL_VERSION,
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            Request::ListDir { path } => match list_dir(Path::new(&path)) {
                Ok(entries) => Response::Entries(entries),
                Err(e) => err(e),
            },
            Request::Search { query, limit } => {
                let reader = self.reader();
                let raw_limit = if limit == 0 { 100 } else { limit.min(10_000) };
                let limit = raw_limit as usize;
                match rustfinder_core::search::run(&reader, &query, limit) {
                    Ok(hits) => Response::SearchHits(
                        hits.iter().map(HitDto::from_hit).collect(),
                    ),
                    Err(e) => err(e),
                }
            }
            Request::GetThumb { path, width } => {
                let thumb = Arc::clone(&self.thumb);
                let path = PathBuf::from(path);
                match tokio::task::spawn_blocking(move || thumb.get(&path, width)).await {
                    Ok(Ok(t)) => Response::Thumb {
                        width: t.width,
                        height: t.height,
                        data: t.data.clone(),
                    },
                    Ok(Err(e)) => err(e),
                    Err(e) => err(e),
                }
            }
            Request::SetTag { path, mask } => {
                let p = PathBuf::from(&path);
                match rustfinder_core::fs::write_tags(&p, TagSet::from_mask(mask)) {
                    Ok(()) => {
                        // Tag tokens in the index are now stale; refresh async.
                        self.rebuild_async();
                        Response::Tagged
                    }
                    Err(e) => err(e),
                }
            }
            Request::Preview { path } => {
                let p = PathBuf::from(&path);
                match DocMeta::for_path(&p) {
                    Ok(meta) => {
                        let (w, h) = if meta.kind == Kind::Image {
                            crate::thumbnailer::probe_dimensions(&p)
                        } else {
                            (0, 0) // video probing (ffmpeg/avf) is a later phase
                        };
                        Response::Preview(PreviewDto {
                            entry: EntryDto::from_meta(&meta),
                            width: w,
                            height: h,
                        })
                    }
                    Err(e) => err(e),
                }
            }
            Request::Stats => {
                let r = self.reader();
                Response::Stats { docs: r.doc_count(), terms: r.term_count() }
            }
            Request::Reindex { root } => {
                if !root.is_empty() {
                    *self.root.lock().unwrap() = PathBuf::from(&root);
                    let _ = self.watch_cmd.send(WatchCmd::Watch(PathBuf::from(&root)));
                }
                match self.rebuild().await {
                    Ok(s) => Response::Stats {
                        docs: s.docs as u32,
                        terms: s.terms as u32,
                    },
                    Err(e) => err(e),
                }
            }
            Request::Watch { path } => {
                match self.watch_cmd.send(WatchCmd::Watch(PathBuf::from(&path))) {
                    Ok(()) => Response::Subscribed,
                    Err(e) => err(e),
                }
            }
        }
    }
}

fn err<E: std::fmt::Display>(e: E) -> Response {
    Response::Error { message: e.to_string() }
}

fn list_dir(path: &Path) -> Result<Vec<EntryDto>> {
    let mut entries: Vec<EntryDto> = Vec::new();
    for entry in std::fs::read_dir(path)
        .with_context(|| format!("read_dir {}", path.display()))?
    {
        let entry = entry?;
        if let Ok(meta) = DocMeta::for_path(&entry.path()) {
            entries.push(EntryDto::from_meta(&meta));
        }
    }
    // Directories first, then case-insensitive name — like Finder list view.
    entries.sort_by(|a, b| {
        let da = a.kind == Kind::Directory.code();
        let db = b.kind == Kind::Directory.code();
        db.cmp(&da).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

/// Build into a staging dir next to `index_dir`, then swap directories so the
/// live index is never half-written. Old readers keep their mmaps (unlinked
/// files stay alive on Unix until unmapped).
fn build_and_publish(root: &Path, index_dir: &Path) -> Result<IndexStats> {
    let parent = index_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    std::fs::create_dir_all(&parent)?;
    let staging = parent.join(format!(".index-staging-{}", std::process::id()));
    let trash = parent.join(format!(".index-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&trash);

    let stats = build_index(root, &staging)
        .with_context(|| format!("build index of {}", root.display()))?;

    if index_dir.exists() {
        std::fs::rename(index_dir, &trash)
            .with_context(|| format!("rotate old index {}", index_dir.display()))?;
    }
    std::fs::rename(&staging, index_dir).with_context(|| {
        // Best effort: put the old index back if the swap failed.
        if trash.exists() {
            let _ = std::fs::rename(&trash, index_dir);
        }
        format!("publish index {}", index_dir.display())
    })?;
    let _ = std::fs::remove_dir_all(&trash);
    info!(docs = stats.docs, terms = stats.terms, "index published");
    Ok(stats)
}

/// Build (or rebuild) the index directory if it is missing/invalid, then open it.
pub fn ensure_index(root: &Path, index_dir: &Path) -> Result<IndexReader> {
    let valid = index_dir.join("meta.bin").exists()
        && IndexReader::open(index_dir).is_ok();
    if !valid {
        info!(root = %root.display(), index = %index_dir.display(), "building initial index");
        build_and_publish(root, index_dir)?;
    }
    IndexReader::open(index_dir).with_context(|| format!("open index {}", index_dir.display()))
}

/// Serve one connection: frame loop until EOF.
pub async fn handle_conn(mut stream: UnixStream, service: Arc<Service>) {
    loop {
        // Header (u32 LE). UnexpectedEof at a boundary = client went away.
        let mut hdr = [0u8; 4];
        if stream.read_exact(&mut hdr).await.is_err() {
            return;
        }
        let len = u32::from_le_bytes(hdr);
        if len > MAX_FRAME_BYTES {
            warn!(len, "frame too large; closing connection");
            return;
        }
        let mut buf = vec![0u8; len as usize];
        if stream.read_exact(&mut buf).await.is_err() {
            return;
        }
        let req = match decode_request(&buf) {
            Ok(r) => r,
            Err(e) => {
                let _ = write_response(&mut stream, &err(e)).await;
                continue;
            }
        };
        let resp = service.handle(req).await;
        if write_response(&mut stream, &resp).await.is_err() {
            return; // client gone
        }
    }
}

async fn write_response(stream: &mut UnixStream, resp: &Response) -> Result<()> {
    let payload = encode_response(resp).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let len = payload.len() as u32;
    if len > MAX_FRAME_BYTES {
        return Err(anyhow::anyhow!("response too large: {len}"));
    }
    stream.write_all(&len.to_le_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(())
}
