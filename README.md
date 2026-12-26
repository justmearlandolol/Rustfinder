# RustFinder

![RustFinder logo concept](assets/rustfinder_logo_concept.png)

A from-scratch, native **Rust** reimplementation of the **macOS High Sierra Finder**,
built to be drastically lighter than Finder: split-process (thin GUI + one shared
daemon), a custom **mmap inverted index** with near-zero RSS, event-driven watching
(FSEvents, no polling), and bounded caches everywhere.

Full specification: [`docs/rustfinder.md`](docs/rustfinder.md) ·
planning doc: [`docs/PLAN.md`](docs/PLAN.md)

## Hard targets (from the spec)

| Constraint | Target |
|---|---|
| Idle RSS (single window) | **< 120 MB** (GUI < 40 MB + daemon < 80 MB) |
| Cold launch | < 300 ms |
| Idle CPU | ~0% (event-driven only) |
| Thumbnail memory | bounded LRU, < 60 MB |
| Search (100k files) | < 200 ms p95 |
| App size | < 25 MB |
| CI | RSS gate fails the build over budget |

## Architecture

```
┌──────────────────────────────────────────────┐
│  GUI (crates/rustfinder-gui, macOS-only)     │  Slint + winit + vibrancy shim
│  thin, < 40 MB — multiple windows connect    │  + built-in Image/Video viewers
└───────────────┬──────────────────────────────┘
                │  framed postcard (Cap'n Proto schema ready) over Unix socket
┌───────────────▼──────────────────────────────┐
│  rustfinderd (crates/rustfinderd)            │  watcher · indexer · search
│  shared daemon, < 80 MB                      │  tags (xattr) · thumbnails · preview
└───────────────┬──────────────────────────────┘
                │
┌───────────────▼──────────────────────────────┐
│  rustfinder-core (crates/rustfinder-core)    │  custom mmap inverted index
│  platform-independent engine, sync           │  search · fs metadata · tags
└──────────────────────────────────────────────┘
```

## Workspace crates

| Crate | What it is | Status |
|---|---|---|
| `rustfinder-core` | mmap inverted index, query parser, fs kinds, xattr tags, date buckets. No async/GUI deps — testable anywhere. | ✅ implemented + tested |
| `rustfinder-ipc` | Request/Response wire contract, length-prefixed postcard framing over a Unix socket. | ✅ implemented + tested |
| `rustfinderd` | tokio daemon: `notify` watcher (debounced rebuilds), index publish-by-rename, search/thumbs/tags/preview dispatch. | ✅ implemented |
| `rustfinder-cli` | `index` / `search` / `list` / `tag` / `rpc …` command-line front-end. | ✅ implemented |
| `rustfinder-gui` | Slint GUI + vibrancy + viewers. **Detached scaffold** (needs macOS); see its README. | 🚧 Phase 0/3 |

## The index (the RAM crown jewel)

No tantivy, no Lucene — a tiny custom format in five files, all little-endian:

- `meta.bin` — header (`RFD1`, version, doc/term counts) + fixed 44-byte doc records
- `paths.bin` — concatenated UTF-8 paths
- `terms.idx` — fixed 24-byte term records, **sorted**, so lookup binary-searches the mmap directly
- `terms.dat` / `postings.bin` — term strings and `(doc_id, score)` posting lists

The dictionary is never loaded into RAM: a search faults in only the term records
it probes and the posting lists it matches. Metadata is O(1) by doc id.

Query filters ride along as tokens: `kind:image`, `tag:red`,
`date:2026-12-26` / `date:thisweek` / `date:today`. Parent-folder names are also
indexed (low weight), so `rs sub` finds Rust files inside `sub/`.

## IPC note: postcard v1, Cap'n Proto target

The locked spec calls for Cap'n Proto zero-copy IPC. That needs the `capnpc`
code generator at build time, which isn't available in every environment, so v1
ships the **identical Request/Response contract** over postcard framing, with the
Cap'n Proto schema checked in at
[`crates/rustfinder-ipc/schema/rustfinder.capnp`](crates/rustfinder-ipc/schema/rustfinder.capnp).
Swapping codecs later touches only `rustfinder-ipc/src/framing.rs`.

## Build & run

```sh
cargo test --workspace          # core + ipc + daemon + cli tests (Linux/macOS)
cargo clippy --workspace --all-targets -- -D warnings

# 1) build an index and poke the core directly
cargo run -p rustfinder-cli -- index ~/src --out /tmp/rustfinder-index
cargo run -p rustfinder-cli -- search "kind:code main" --index /tmp/rustfinder-index
cargo run -p rustfinder-cli -- list ~/Downloads
cargo run -p rustfinder-cli -- tag ~/photo.png red          # xattr tags
cargo run -p rustfinder-cli -- tags ~/photo.png

# 2) run the daemon, then talk to it over IPC
cargo run --release -p rustfinderd -- --root ~ --socket /tmp/rustfinderd.sock
cargo run -p rustfinder-cli -- rpc ping --socket /tmp/rustfinderd.sock
cargo run -p rustfinder-cli -- rpc search "date:thisweek kind:image" --socket /tmp/rustfinderd.sock

# 3) RAM budget gate (same check CI runs)
cargo build --release -p rustfinderd
bash scripts/rss_gate.sh target/release/rustfinderd 120
```

## Roadmap (spec phases)

0. **Spike** — winit/vibrancy + mmap RSS proof · 🚧 GUI scaffold ready, macOS pending
1. **Daemon** — fs-core + watcher + IPC · ✅ (`rustfinderd` + `rustfinder-ipc`)
2. **Index + search** — custom mmap index + query · ✅ (incremental updates next)
3. **Frontend shell** — Slint window, toolbar, sidebar, Column view · 🚧
4. **Other views** — Icon / List / Cover Flow, virtualized · ⏳
5. **Tags/preview** — xattr tags ✅ · thumbnails ✅ (bounded LRU) · Quick Look ⏳
6. **Media viewers** — Image/Video viewers (libmpv / AVPlayerLayer) · ⏳
7. **Perf hardening** — jemalloc/mimalloc, profiling, RAM audit · ⏳ (RSS gate live)
8. **Packaging** — `rustfinder.dmg` via cargo-packager, sign/notarize · 🚧
   (CI builds a dev `.dmg` of daemon+CLI today; draft config in `packaging/`)

## CI

`.github/workflows/ci.yml` — on every push/PR: `cargo fmt --check`, clippy with
`-D warnings`, and `cargo test` on Ubuntu + macOS; an RSS gate job that launches
the daemon headless and fails if idle RSS ≥ 120 MB; on `v*` tags, macOS-14
(aarch64) + macos-13 (x86_64) release builds producing **`rustfinder.dmg`**,
with signing/notarization wired as a TODO behind secrets.

## Known limitations (honest list)

- GUI crate is a macOS-pending scaffold; all shipped, testable value is in the
  portable crates today.
- Index rebuilds are full passes published by directory rename (incremental
  segment updates are the Phase 2 follow-up).
- Video dimension probing / frame extraction (ffmpeg) and HEIC decode are not
  implemented yet; image thumbnails cover PNG/JPEG/GIF/BMP/WebP/TIFF.
- Finder-native tag mirroring (`_kMDItemUserTags` bplist) is TODO; tags persist
  in RustFinder's own xattr today.
- "RustFinder Grotesk" font (Inter fork) is still a brief in the spec; the GUI
  phase bundles it via `write-fonts`/`cosmic-text`.
