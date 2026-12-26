//! `rustfinderd` — the RustFinder daemon.
//!
//! Owns the heavy, shared work behind one long-lived process: filesystem
//! watching (FSEvents via `notify`), the custom mmap inverted index + search,
//! xattr tags, thumbnails, and preview metadata. Thin GUI processes connect
//! over a Unix socket (`rustfinder-ipc` framing) and come and go cheaply.
//!
//! Usage:
//! ```text
//! rustfinderd [--root DIR] [--index-dir DIR] [--socket PATH]
//! ```
//! Defaults: root = `$HOME` (or `.`), index = `$TMPDIR/rustfinder-index`,
//! socket = [`rustfinder_ipc::default_socket_path`].

mod server;
mod thumbnailer;
mod watcher;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::net::UnixListener;
use tracing::{info, warn};

use server::{ensure_index, handle_conn, Service};
use thumbnailer::Thumbnailer;

struct Args {
    root: PathBuf,
    index_dir: PathBuf,
    socket: PathBuf,
}

fn parse_args() -> Result<Args> {
    let mut root: Option<PathBuf> = None;
    let mut index_dir: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("rustfinderd [--root DIR] [--index-dir DIR] [--socket PATH]");
                std::process::exit(0);
            }
            "--root" => root = Some(PathBuf::from(it.next().context("--root needs a value")?)),
            "--index-dir" => {
                index_dir = Some(PathBuf::from(it.next().context("--index-dir needs a value")?))
            }
            "--socket" => {
                socket = Some(PathBuf::from(it.next().context("--socket needs a value")?))
            }
            other => anyhow::bail!("unknown argument: {other} (try --help)"),
        }
    }
    let root = root
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let index_dir = index_dir
        .or_else(|| std::env::var_os("RUSTFINDER_INDEX_DIR").map(PathBuf::from))
        .unwrap_or_else(|| std::env::temp_dir().join("rustfinder-index"));
    let socket = socket.unwrap_or_else(rustfinder_ipc::default_socket_path);
    Ok(Args { root, index_dir, socket })
}

/// Debounce loop: coalesce watcher batches for `window`, then rebuild once.
/// Fs bursts (builds, syncs) collapse into a single index pass.
async fn rebuild_loop(
    service: Arc<Service>,
    mut events: tokio::sync::mpsc::UnboundedReceiver<Vec<PathBuf>>,
) {
    use std::time::Duration;
    while let Some(_batch) = events.recv().await {
        // True debounce: each new batch restarts the quiet window.
        loop {
            match tokio::time::timeout(Duration::from_millis(150), events.recv()).await {
                Ok(Some(_)) => continue,
                Ok(None) => return, // watcher channel closed
                Err(_) => break,    // quiet for 150ms -> rebuild
            }
        }
        if let Err(e) = service.rebuild().await {
            warn!(error = %e, "debounced rebuild failed");
        }
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = parse_args()?;

    // Initial index (blocking build on a worker thread).
    let (root, index_dir) = (args.root.clone(), args.index_dir.clone());
    let reader = tokio::task::spawn_blocking(move || ensure_index(&root, &index_dir))
        .await
        .context("index task panicked")??;
    info!(docs = reader.doc_count(), terms = reader.term_count(), "index ready");

    let (watch_cmd, watch_events) = watcher::start(args.root.clone());
    let service = Arc::new(Service::new(
        reader,
        args.index_dir.clone(),
        args.root.clone(),
        Arc::new(Thumbnailer::new()),
        watch_cmd.clone(),
    ));

    tokio::spawn(rebuild_loop(Arc::clone(&service), watch_events));

    // Bind the socket (remove a stale socket file from a previous run first).
    if args.socket.exists() {
        std::fs::remove_file(&args.socket)
            .with_context(|| format!("remove stale socket {}", args.socket.display()))?;
    }
    if let Some(parent) = args.socket.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let listener = UnixListener::bind(&args.socket)
        .with_context(|| format!("bind socket {}", args.socket.display()))?;
    info!(socket = %args.socket.display(), root = %args.root.display(), "rustfinderd listening");

    let accept_loop = async {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(handle_conn(stream, Arc::clone(&service)));
                }
                Err(e) => warn!(error = %e, "accept failed"),
            }
        }
    };

    tokio::select! {
        _ = accept_loop => {}
        _ = tokio::signal::ctrl_c() => {
            info!("shutdown requested");
        }
    }

    let _ = watch_cmd.send(watcher::WatchCmd::Shutdown);
    let _ = std::fs::remove_file(&args.socket);
    Ok(())
}
