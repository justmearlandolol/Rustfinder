//! `rustfinder-cli` — command-line front-end for `rustfinder-core` and `rustfinderd`.
//!
//! ```text
//! rustfinder-cli index  <dir> [--out DIR]
//! rustfinder-cli search <query...> [--index DIR] [--limit N]
//! rustfinder-cli list   <dir>
//! rustfinder-cli tags   <path>
//! rustfinder-cli tag    <path> <color> [color...]     ("none" clears)
//! rustfinder-cli rpc    ping | list <dir> | search <query...> [--socket PATH] [--limit N]
//! rustfinder-cli version
//! ```

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rustfinder_core::fs::{DocMeta, Kind};
use rustfinder_core::index::{build as build_index, IndexReader};
use rustfinder_core::tags::{TagColor, TagSet};

fn usage() -> ! {
    eprintln!(
        "rustfinder-cli — RustFinder core/daemon CLI\n\
         \n\
         USAGE:\n\
         \x20 index  <dir> [--out DIR]                 build the mmap index for <dir>\n\
         \x20 search <query...> [--index DIR] [--limit N]\n\
         \x20 list   <dir>                            list a directory (dirs first)\n\
         \x20 tags   <path>                           show xattr tag mask\n\
         \x20 tag    <path> <color> [color...]        set tags ('none' clears)\n\
         \x20 rpc    ping | list <dir> | search <q...> [--socket PATH]\n\
         \x20 version\n\
         \n\
         Search filters: kind:image|video|audio|text|document|code|archive|app|directory,\n\
         \x20               tag:red|orange|yellow|green|blue|purple|gray,\n\
         \x20               date:today|thisweek|thismonth|YYYY-MM-DD"
    );
    std::process::exit(2);
}

fn default_index_dir() -> PathBuf {
    std::env::var_os("RUSTFINDER_INDEX_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rustfinder-index"))
}

/// Extract `--flag VALUE` (consuming both) from the arg list. Returns (value, rest).
fn take_flag(args: Vec<String>, flag: &str) -> Result<(Option<String>, Vec<String>)> {
    let mut out: Vec<String> = Vec::with_capacity(args.len());
    let mut value: Option<String> = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == flag {
            value = Some(it.next().with_context(|| format!("{flag} needs a value"))?);
        } else {
            out.push(a);
        }
    }
    Ok((value, out))
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Directory => "dir",
        Kind::Image => "image",
        Kind::Video => "video",
        Kind::Audio => "audio",
        Kind::Text => "text",
        Kind::Document => "doc",
        Kind::Code => "code",
        Kind::Archive => "archive",
        Kind::App => "app",
        Kind::Other => "file",
    }
}

fn print_entry(meta: &DocMeta) {
    let tags = meta.tags.to_string();
    let tags = if tags.is_empty() { "-".to_string() } else { tags };
    println!(
        "{:<28} {:>10}  {:<7} {}",
        truncate(&meta.name, 28),
        meta.size,
        kind_label(meta.kind),
        tags
    );
    println!("    {}", meta.path.display());
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    } else {
        s.to_string()
    }
}

fn list_dir(path: &Path) -> Result<Vec<DocMeta>> {
    let mut out: Vec<DocMeta> = Vec::new();
    for entry in std::fs::read_dir(path).with_context(|| format!("read_dir {}", path.display()))? {
        let entry = entry?;
        if let Ok(meta) = DocMeta::for_path(&entry.path()) {
            out.push(meta);
        }
    }
    out.sort_by(|a, b| {
        let da = a.kind == Kind::Directory;
        let db = b.kind == Kind::Directory;
        db.cmp(&da).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

fn cmd_index(args: Vec<String>) -> Result<()> {
    let (out, rest) = take_flag(args, "--out")?;
    if rest.is_empty() {
        usage();
    }
    let root = PathBuf::from(&rest[0]);
    let out = out.map(PathBuf::from).unwrap_or_else(default_index_dir);
    let stats = build_index(&root, &out)
        .with_context(|| format!("index {} -> {}", root.display(), out.display()))?;
    println!(
        "indexed {} docs, {} terms, {} postings bytes -> {}",
        stats.docs,
        stats.terms,
        stats.postings_bytes,
        out.display()
    );
    Ok(())
}

fn cmd_search(args: Vec<String>) -> Result<()> {
    let (index, args) = take_flag(args, "--index")?;
    let (limit, args) = take_flag(args, "--limit")?;
    if args.is_empty() {
        usage();
    }
    let index_dir = index.map(PathBuf::from).unwrap_or_else(default_index_dir);
    let reader = IndexReader::open(&index_dir)
        .with_context(|| format!("open index {}; run `index` first", index_dir.display()))?;
    let query = args.join(" ");
    let limit: usize = limit.as_deref().and_then(|s| s.parse().ok()).unwrap_or(100);
    let hits = rustfinder_core::search::run(&reader, &query, limit)?;
    if hits.is_empty() {
        println!("(no hits)");
    }
    for hit in &hits {
        println!("[score {}] {}", hit.score, hit.meta.path.display());
    }
    println!("{} hit(s) in {} docs", hits.len(), reader.doc_count());
    Ok(())
}

fn cmd_list(args: Vec<String>) -> Result<()> {
    if args.is_empty() {
        usage();
    }
    let path = PathBuf::from(&args[0]);
    let entries = list_dir(&path)?;
    for e in &entries {
        print_entry(e);
    }
    println!("{} item(s)", entries.len());
    Ok(())
}

fn cmd_tags(args: Vec<String>) -> Result<()> {
    if args.is_empty() {
        usage();
    }
    let path = PathBuf::from(&args[0]);
    let tags = rustfinder_core::fs::read_tags(&path)
        .with_context(|| format!("read tags {}", path.display()))?;
    println!("mask={} tags=[{}]", tags.mask(), tags);
    Ok(())
}

fn cmd_tag(args: Vec<String>) -> Result<()> {
    if args.len() < 2 {
        usage();
    }
    let path = PathBuf::from(&args[0]);
    let mut set = TagSet::EMPTY;
    for name in &args[1..] {
        if name == "none" {
            continue;
        }
        let color = TagColor::from_label(&capitalize(name))
            .with_context(|| format!("unknown tag color: {name}"))?;
        set.insert(color);
    }
    rustfinder_core::fs::write_tags(&path, set)?;
    println!("{} -> mask={} [{}]", path.display(), set.mask(), set);
    Ok(())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

// ── IPC client ─────────────────────────────────────────────────────────────────

fn rpc_connect(socket: &Path) -> Result<BufReader<std::os::unix::net::UnixStream>> {
    let stream = std::os::unix::net::UnixStream::connect(socket)
        .with_context(|| format!("connect {} (is rustfinderd running?)", socket.display()))?;
    Ok(BufReader::new(stream))
}

fn cmd_rpc(args: Vec<String>) -> Result<()> {
    let (socket, args) = take_flag(args, "--socket")?;
    let (limit, args) = take_flag(args, "--limit")?;
    if args.is_empty() {
        usage();
    }
    let socket = socket
        .map(PathBuf::from)
        .unwrap_or_else(rustfinder_ipc::default_socket_path);
    let mut reader = rpc_connect(&socket)?;
    let mut writer = reader.get_ref().try_clone()?;

    let req = match args[0].as_str() {
        "ping" => rustfinder_ipc::Request::Ping,
        "list" => {
            if args.len() < 2 {
                usage();
            }
            rustfinder_ipc::Request::ListDir { path: args[1].clone() }
        }
        "search" => {
            if args.len() < 2 {
                usage();
            }
            let limit: u32 = limit.as_deref().and_then(|s| s.parse().ok()).unwrap_or(100);
            rustfinder_ipc::Request::Search { query: args[1..].join(" "), limit }
        }
        "stats" => rustfinder_ipc::Request::Stats,
        other => bail!("unknown rpc command: {other}"),
    };

    rustfinder_ipc::framing::write_request(&mut writer, &req)?;
    writer.flush()?;
    let resp = rustfinder_ipc::framing::read_response(&mut reader)?
        .context("daemon closed connection without responding")?;
    match resp {
        rustfinder_ipc::Response::Pong { protocol, version } => {
            println!("pong protocol={protocol} rustfinderd={version}");
        }
        rustfinder_ipc::Response::Entries(entries) => {
            for e in &entries {
                let meta = e.to_meta();
                print_entry(&meta);
            }
            println!("{} item(s)", entries.len());
        }
        rustfinder_ipc::Response::SearchHits(hits) => {
            for h in &hits {
                println!("[score {}] {}", h.score, h.entry.path);
            }
            println!("{} hit(s)", hits.len());
        }
        rustfinder_ipc::Response::Stats { docs, terms } => {
            println!("docs={docs} terms={terms}");
        }
        rustfinder_ipc::Response::Error { message } => bail!("daemon error: {message}"),
        other => println!("{other:?}"),
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    match cmd.as_str() {
        "index" => cmd_index(rest),
        "search" => cmd_search(rest),
        "list" => cmd_list(rest),
        "tags" => cmd_tags(rest),
        "tag" => cmd_tag(rest),
        "rpc" => cmd_rpc(rest),
        "version" | "--version" | "-V" => {
            println!(
                "rustfinder-cli {} (protocol {})",
                env!("CARGO_PKG_VERSION"),
                rustfinder_ipc::PROTOCOL_VERSION
            );
            Ok(())
        }
        _ => usage(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_flag_extracts_value() {
        let (v, rest) = take_flag(vec!["q".into(), "--index".into(), "/tmp/i".into()], "--index").unwrap();
        assert_eq!(v.as_deref(), Some("/tmp/i"));
        assert_eq!(rest, vec!["q".to_string()]);
    }

    #[test]
    fn kind_labels() {
        assert_eq!(kind_label(Kind::Image), "image");
        assert_eq!(kind_label(Kind::Directory), "dir");
    }
}
