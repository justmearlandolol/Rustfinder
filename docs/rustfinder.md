# RustFinder — Full Build Prompt / Master Specification

> **File:** `rustfinder.md`
> **Purpose:** A single, self-contained prompt + specification an AI coding agent (or a human) can use to build the entire **RustFinder** product from scratch.
> **Status:** v1 master spec (planning → implementation-ready)
> **Companion:** `PLAN.md` (detailed planning doc). This file is the *consolidated prompt*.

---

## 0. Product Identity
- **Name:** RustFinder
- **Distributable:** **`rustfinder.dmg`**
- **What it is:** A from-scratch, native **Rust** reimplementation of the **macOS High Sierra Finder**, focused on **drastically lower RAM** and **higher performance**, while preserving the classic High Sierra look-and-feel (translucent sidebar, three-pane column view, Cover Flow, tags, Quick Look) — **and adding its own built-in image viewer and video viewer**.
- **Aesthetic reference:** macOS High Sierra (vibrancy/glass), not modern Sequoia.

---

## 1. Hard Constraints (non-negotiable)
| Constraint | Target |
|---|---|
| Resident memory (idle, single window) | **< 120 MB** |
| Cold launch to interactive | **< 300 ms** |
| Idle CPU | **~0%** (event-driven, no polling) |
| Thumbnail memory ceiling | **bounded LRU, < 60 MB** |
| Search latency (100k files) | **< 200 ms** p95 |
| Binary size (.app) | **< 25 MB** |
| **No** Electron / webview / Chromium | Pure native Rust + OS compositor |
| Memory regression | Caught automatically in CI (RSS gate) |

**Architectural RAM rule:** split-process model — a **thin GUI** + a **`rustfinderd` daemon** over zero-copy IPC, so RAM does not multiply per window.

---

## 2. Tech Stack (locked)
- **Language:** Rust (stable)
- **UI framework:** **Slint** (Rust-native, declarative, tiny runtime)
- **Windowing:** **winit** + `raw-window-handle`
- **macOS vibrancy:** `objc`/`cocoa` shim wrapping `NSVisualEffectView` (High Sierra glass)
- **Rendering:** **Skia** (`skia-safe`) or **WGPU** + `femtovg` (hardware-accelerated)
- **Async runtime:** **tokio** (multi-threaded, work-stealing)
- **File watching:** **`notify`** (FSEvents on macOS) + coalescing layer (no polling)
- **Extended attributes (tags):** `xattr` crate
- **Search index:** **custom mmap inverted index** (zero-copy, near-zero RAM) — *tantivy dropped*
- **Images:** `image` (decode), `resvg` (SVG), `libheif-rs` (HEIC)
- **Video:** `libmpv` (embedded player) on cross-platform; native `AVPlayerLayer` shim on macOS (best perf). Frame extraction via `ffmpeg-next` for thumbnails.
- **Quick Look:** native `qlmanage -p` + custom renderers fallback
- **IPC:** **Cap'n Proto** (zero-copy) over Unix socket (XPC-like)
- **Allocator:** **jemalloc** or **mimalloc** (lower fragmentation)
- **Observability:** `tracing`
- **Config:** `config` (TOML)
- **Packaging:** `cargo-packager` (→ `rustfinder.dmg`), `sparkle` (updates)
- **CI:** GitHub Actions on `macos-14` (aarch64) + `macos-13` (x86_64)

---

## 3. Architecture
```
┌─────────────────────────────────────────────┐
│  rustfinder (GUI) — thin & cheap (< 40 MB)    │
│  Slint UI + winit + vibrancy shim + Skia      │
│  includes: built-in Image Viewer & Video Viewer│
└───────────────┬─────────────────────────────┘
                │  Cap'n Proto IPC (zero-copy, Unix socket)
┌───────────────▼─────────────────────────────┐
│  rustfinderd (daemon) — heavy lifting (< 80 MB)│
│  indexer · watcher · thumbnailer · search ·   │
│  preview (image decode + video frames)        │
└───────────────────────────────────────────────┘
```
- Multiple windows share **one** backend daemon → memory does not multiply.
- Daemon is a `launchd` resident; GUI processes come and go → instant re-open.

---

## 4. Backend Plan (`rustfinderd`)
Long-running daemon. Modules:
1. **`fs-core`** — path resolution, metadata, aliases/bookmarks, xattr tags, symlinks.
2. **`watcher`** — FSEvents subscription; coalesces bursts (debounce 50–100 ms).
3. **`indexer`** — incremental crawler; **custom mmap inverted index**; metadata + optional content hash (`xxhash`); near-zero RAM.
4. **`thumbnailer`** — bounded thread pool; on-demand thumbnails → **LRU disk cache**; RAM-bounded.
5. **`search`** — query parser (filename + metadata tokens + content); Spotlight-like filters (`kind:image`, `date:today`, `tag:red`); ranking by recency/relevance.
6. **`tags`** — 7 High Sierra tag colors; xattr read/write; global tag registry.
7. **`preview`** — **media engine**:
   - *Images:* decode via `image`/`libheif-rs`/`resvg`; produce bitmaps for the viewer + thumbnails.
   - *Video:* extract frames for thumbnails; expose a playback surface (libmpv / AVPlayerLayer) handle for the Video Viewer; supply metadata (duration, resolution, codec).
8. **`viewer-api`** — serves decoded image bitmaps and video playback handles to the GUI's Image/Video Viewer over IPC.

**IPC contract (sketch):**
```rust
enum Request {
  ListDir(PathBuf), Watch(PathBuf), Search(Query),
  GetThumb(PathBuf, u32),
  SetTag(PathBuf, Tag),
  Preview(PathBuf),
  OpenImage(PathBuf),          // -> Image Viewer
  OpenVideo(PathBuf, Rect),    // -> Video Viewer (surface handle)
}
enum Response { Entries(Vec<Entry>), SearchHits(Vec<Hit>), Thumb(Bytes),
  ImageFrame { wpx:u32,hpx:u32, rgba:Vec<u8> },
  VideoSurface(Id), ... }
```

---

## 5. Frontend Plan (Slint UI)
Recreate the Finder window, panel by panel:
- **Toolbar:** view toggles (Icon / List / Column / Cover Flow), Back/Forward, Path control, tokenized search field, Action (⚙) + View (•••) menus.
- **Sidebar (vibrancy glass):** Favorites, Devices, Shared, **Tags** (7 colors).
- **Main views:** Icon (grid + metadata overlays), List (sortable columns), Column (signature 3-pane), Cover Flow (flip-through + preview).
- **Status bar:** item count + free space. **Tabs:** multiple folders per window.
- **Interactions:** context menus, drag-drop, spring-loaded folders, Quick Look (Space), tag coloring.
- **Preferences:** Appearance, Sidebar, Advanced (index scope, cache size).

### 5.1 Built-in Image Viewer (NEW)
A dedicated, standalone **RustFinder Image Viewer** window (open via double-click or Space/Quick Look on an image):
- Formats: PNG/JPEG/HEIC/GIF (animated)/TIFF/WebP/SVG via the backend `preview` decoders.
- Controls: zoom (pinch/wheel/buttons), pan, rotate, flip, fit-to-screen, actual-size, prev/next (arrow keys), slideshow, fullscreen, metadata overlay (dimensions, size, EXIF).
- Rendered on the Skia/WGPU surface; bitmaps streamed from `rustfinderd` (zero-copy where possible).
- Virtualized prev/next so opening a 10,000-image folder stays cheap.

### 5.2 Built-in Video Viewer (NEW)
A dedicated **RustFinder Video Viewer** window (open via double-click or Space on a video):
- Backend: embedded **libmpv** (cross-platform) with a native **`AVPlayerLayer`** shim on macOS for best battery/perf.
- Controls: play/pause, seek timeline (scrub), volume/mute, speed, fullscreen, picture-in-picture, prev/next, subtitle track selection, chapter jumps.
- Frame-accurate thumbnails from `ffmpeg-next` in the backend.
- Hardware-accelerated decode; memory bounded; releases the decoder when closed.

---

## 6. Custom Logo
- **Concept (already generated):** a stylized **magnifying glass** (Finder search) whose handle morphs into a **Rust crab claw (Ferris)**, on a rounded-square macOS app-icon silhouette with High Sierra **vibrancy/glass** gradient.
- **Palette:** Rust orange `#CE422B` (accent), graphite `#3A3A3C` → macOS blue `#0A84FF` gradient, translucent white highlights.
- **Constraints:** works at 16 px (menubar/sidebar) and 512 px (app icon); monochrome variant; flat, geometric, high-contrast; **no text, no letters**.
- **Deliverables:** 10 macOS icon sizes (16–512 @1x/2x) + monochrome. Concept render saved at `rustfinder/logo/rustfinder_logo_concept.png`.
- **Logo prompt (ready):** *"A minimalist macOS app icon for RustFinder… magnifying glass whose handle becomes a Rust crab claw… soft graphite-to-blue High Sierra gradient, rust-orange #CE422B accent… flat vector, NO text, transparent background."*

---

## 7. Custom Font — "RustFinder Grotesk" (fork Inter / IBM Plex)
- **Decision:** **fork Inter** (or IBM Plex Sans) — fast, high-quality path. Original outlines deferred.
- **Brief:** neutral geometric grotesk for 11–13 px UI; **tabular numerals** (file-size/date columns align); a **monospace variant** for paths; slightly squared terminals ("industrial/rust" nod); weights Regular/Medium/Semibold on a `wght` variable axis; Latin Extended + UI symbols/chevrons.
- **Rust build pipeline (ship it natively):**
  - Define/adjust glyph outlines with **`kurbo`** (Bézier).
  - Build the binary font with **`write-fonts`** (Google Fonts Rust OTF/TTF builder) → emit variable `.otf`/`.ttf`.
  - Shape/layout at runtime with **`cosmic-text`**; rasterize with **`fontdue`** + **`swash`**.
  - Bundle the `.ttf` in the `.app`; load via `fontdb`.
- **Font prompt (ready):** *"Design a variable UI typeface 'RustFinder Grotesk'… start from Inter/IBM Plex Sans, apply tighter sidebearings, squared dot on i/j, tabular numerals, monospace path variant, rust-orange optional accent glyph marks."*

---

## 8. CI / GitHub Actions — Build & Release (`rustfinder.dmg`)
**Goal:** every push to `main` and every `v*` tag compiles on macOS runners and produces a signed/notarized **`rustfinder.dmg`**, with an RSS budget gate.

**GitHub Actions prompt (ready):**
> Set up a GitHub Actions workflow for RustFinder. On `push` to `main` and `tag` `v*`, run on `macos-14` (aarch64) + `macos-13` (x86_64). Steps: checkout; install Rust stable (`dtolnay/rust-toolchain`); cache (`Swatinem/rust-cache`); `cargo build --release` for `rustfinder` + `rustfinderd`; bundle with `cargo packager` → **`rustfinder.dmg`**; on tags codesign (Developer ID) + notarize (`xcrun notarytool`) + staple; upload `rustfinder.dmg` as artifact/release asset. Add an RSS gate: launch headless, assert resident memory < 120 MB, fail build otherwise.

**Sample workflow:**
```yaml
name: build
on:
  push: { branches: [main] }
  push: { tags: ['v*'] }
jobs:
  macos:
    strategy: { matrix: { os: [macos-14, macos-13] } }
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - run: cargo build --release
      - run: cargo packager --release          # -> rustfinder.dmg
      - name: codesign + notarize (tags only)
        if: startsWith(github.ref, 'refs/tags/')
        env:
          MACOS_CERT: ${{ secrets.MACOS_CERT }}
          APPLE_ID: ${{ secrets.APPLE_ID }}
          APPLE_PASSWORD: ${{ secrets.APPLE_PASSWORD }}
        run: |
          # codesign rustfinder.app (Developer ID)
          # xcrun notarytool submit rustfinder.dmg --notarize
          # xcrun stapler staple rustfinder.dmg
      - uses: actions/upload-artifact@v4
        with: { name: rustfinder-${{ matrix.os }}, path: "dist/rustfinder.dmg" }
```

---

## 9. Phased Roadmap
| Phase | Focus | Exit |
|---|---|---|
| 0 — Spike | winit + NSVisualEffectView vibrancy + mmap index RSS proof | Translucent window; index mmap < 5 MB |
| 1 — Daemon | `rustfinderd`: fs-core + watcher + IPC | List folder < 50 ms |
| 2 — Index+Search | incremental indexer + **custom mmap index** + query | 100k-file search < 200 ms p95 |
| 3 — Frontend shell | Slint window, toolbar, vibrancy sidebar, **Column view** | Browse smoothly |
| 4 — Other views | Icon / List / Cover Flow (Skia/WGPU) | All 4 virtualized |
| 5 — Tags/Preview | xattr tags, Quick Look, thumbnails (LRU) | Tags persist; Space previews |
| 6 — **Media Viewers** | **Image Viewer** + **Video Viewer** (libmpv/AVPlayer) | Open/seek media natively |
| 7 — Perf hardening | jemalloc, pooling, profiling, RAM audit | Idle RSS < 120 MB, launch < 300 ms |
| 8 — Packaging | `rustfinder.dmg` bundle, sign, notarize, auto-update, beta | Signed/notarized beta |

---

## 10. Master Prompt (copy-paste into a coding agent)

```
Build "RustFinder": a native Rust reimplementation of the macOS High Sierra Finder
with LOW RAM (<120MB idle) and HIGH performance, distributed as `rustfinder.dmg`.

ARCHITECTURE: split process — a thin Slint GUI (winit + macOS NSVisualEffectView
vibrancy shim + Skia/WGPU render) and a long-running tokio daemon `rustfinderd`
owning fs-core, watcher (FSEvents via `notify`, no polling), indexer, thumbnailer,
search, tags (xattr), and a media `preview` engine. Communicate via Cap'n Proto
over a Unix socket (zero-copy). RAM rules: mmap the index, virtualize all lists,
bound every cache/LRU, jemalloc, event-driven only.

TECH STACK: Rust, Slint, winit, skia-safe or wgpu+femtovg, objc/cocoa (vibrancy),
tokio, notify, xattr, CUSTOM MMAP INVERTED INDEX (no tantivy), image/libheif-rs/
resvg, libmpv (video) with AVPlayerLayer shim on macOS, ffmpeg-next (frames),
qlmanage (Quick Look), cargo-packager (-> rustfinder.dmg), sparkle (updates),
GitHub Actions (macos-14 + macos-13) with RSS<120MB gate.

FRONTEND (map 1:1 to High Sierra Finder): toolbar (4 view toggles + token search),
vibrancy sidebar (Favorites/Devices/Shared/Tags), Icon/List/Column/Cover Flow views,
status bar, tabs, Quick Look (Space), xattr tags (7 colors), preferences.

BUILT-IN MEDIA VIEWERS (required):
- Image Viewer: standalone window, formats PNG/JPEG/HEIC/GIF/TIFF/WebP/SVG, zoom/pan/
  rotate/flip/fit/actual-size, prev/next, slideshow, fullscreen, EXIF overlay;
  bitmaps streamed from rustfinderd; virtualized prev/next.
- Video Viewer: standalone window, embedded libmpv (AVPlayerLayer on macOS),
  play/pause, seek timeline, volume, speed, fullscreen, PiP, subtitles, chapters,
  prev/next; hardware-decode; bounded memory; releases decoder on close.

CUSTOM LOGO: magnifying glass -> Rust crab claw on rounded-square macOS icon with
High Sierra vibrancy gradient, rust-orange #CE422B accent, works 16px & 512px,
monochrome variant, no text.

CUSTOM FONT "RustFinder Grotesk": fork Inter/IBM Plex; tabular numerals; monospace
path variant; weights 400/500/600 on wght axis; build via kurbo + write-fonts ->
.ttf, shape with cosmic-text, rasterize with fontdue/swash, bundle in .app.

CI: GitHub Actions builds rustfinder.dmg on macos-14 + macos-13, codesigns +
notarizes on tags, and fails the build if resident memory exceeds 120 MB.

DELIVER IN PHASES (0..8): spike -> daemon -> index+search -> frontend shell ->
other views -> tags/preview -> MEDIA VIEWERS -> perf hardening -> packaging/beta.
Produce clean, modular, tested Rust. Start with Phase 0 spike proving winit window
+ NSVisualEffectView vibrancy + mmap index RSS < 5 MB.
```

---

*End of `rustfinder.md`. Companion planning doc: `PLAN.md`.*
