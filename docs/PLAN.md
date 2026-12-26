# RustFinder — Planning Document

> **Codename:** RustFinder
> **One-liner:** A from-scratch reimplementation of the macOS High Sierra *Finder*, written in Rust, with dramatically lower RAM usage and higher performance, while preserving the classic High Sierra look-and-feel.
> **Status:** Planning mode (no implementation yet)
> **Last updated:** 2026-12-26

---

## 0. Table of Contents
1. Vision & Goals
2. Assumptions & Scope (v1 vs later)
3. High-Level Architecture
4. Tech Stack (with rationale + alternatives)
5. Backend Plan (`rustfinderd`)
6. Frontend Plan (UI / UX mapped to High Sierra Finder)
7. Performance & RAM Strategy
8. Logo (design brief + generation prompt)
9. Custom Font (design brief + generation prompt + Rust build pipeline)
10. Master Build Prompt (paste-ready for a coding agent)
11. Phased Roadmap
12. CI / GitHub Actions — Build & Release (`rustfinder.dmg`)
13. Risks & Open Questions

> **Locked decisions (2026-12-26):** UI = **Slint** · Search = **custom mmap inverted index** · Font = **fork Inter / IBM Plex** · Distributable = **`rustfinder.dmg`** · Save = workspace only.

---

## 1. Vision & Goals

**Why this exists**
macOS Finder is a decades-old Objective-C/Cocoa app. On modern machines it routinely consumes **300–600 MB RAM** per process, wakes the CPU on routine filesystem events, and is hard to extend. RustFinder rewrites the Finder experience natively in Rust to hit:

| Target | Goal |
|---|---|
| Resident memory (idle, single window) | **< 120 MB** (vs ~350–600 MB Finder) |
| Cold launch to interactive | **< 300 ms** |
| Idle CPU | **~0%** (event-driven, no polling) |
| Thumbnail memory ceiling | **bounded LRU, < 60 MB** |
| Search latency (100k files) | **< 200 ms** p95 |
| Binary size | **< 25 MB** (.app) |

**Design North Star**
"High Sierra, but lighter." Keep the beloved translucent sidebar, three-pane column view, Cover Flow, tags, and Quick Look — but with a leaner runtime and a snappier feel.

---

## 2. Assumptions & Scope

> These are planning assumptions. Confirm or adjust before coding.

- **Primary target:** macOS 12+ (Apple Silicon + Intel). The High Sierra *aesthetic* is the reference; the runtime targets modern macOS.
- **Cross-platform later:** Architecture is kept portable so a Linux/Windows build can follow (UI adapts per-OS).
- **v1 IN scope:** Browsing (icon/list/column/cover-flow), sidebar, tabs, tags (xattr), search/index, Quick Look, thumbnails, drag-drop, basic preferences.
- **v1 OUT of scope:** Full iCloud Drive sync parity, Finder Sync extensions, Automator/AppleScript parity, network FS deep integration (SMB/NFS browsing is read-only v1).
- **No Electron, no webview, no bundled Chromium.** Pure native Rust + OS compositor.

---

## 3. High-Level Architecture

A **split process model** is the key RAM decision:

```
┌─────────────────────────────────────────────┐
│  rustfinder (GUI process)  — thin & cheap    │
│  Slint UI  + winit window + vibrancy shim     │
│  RAM target: < 40 MB                         │
└───────────────┬─────────────────────────────┘
                │  typed IPC (Cap'n Proto / FlatBuffers)
                │  over Unix socket (XPC-like)
┌───────────────▼─────────────────────────────┐
│  rustfinderd (daemon) — does the heavy lifting│
│  indexer · watcher · thumbnailer · search     │
│  RAM target: < 80 MB (shared across windows)  │
└───────────────────────────────────────────────┘
```

**Why split?**
- Multiple Finder windows share **one** backend → memory doesn't multiply per window.
- Heavy I/O, indexing, and thumbnailing live in the daemon; the GUI stays responsive and tiny.
- The daemon can stay resident (launchd) while GUI processes come and go → instant re-open.

---

## 4. Tech Stack

### 4.1 GUI / Frontend
| Concern | Recommendation | Alternatives | Why |
|---|---|---|---|
| UI framework | **Slint** (Rust-native, declarative, tiny runtime) | Iced (pure Rust, elm-style), Druid (experimental), egui (immediate mode) | Slint gives native-feel widgets + low overhead + good macOS support; Iced if we want 100% Rust + cross-platform first |
| Windowing | **winit** + `raw-window-handle` | — | Cross-platform, minimal |
| macOS vibrancy/translucency | **`objc`/`cocoa` shim** wrapping an `NSVisualEffectView` behind the Slint view | — | Recreates the High Sierra glass sidebar exactly |
| Rendering | **Skia** (`skia-safe`) or **WGPU** + `femtovg` | — | Hardware-accelerated, low CPU, smooth Cover Flow |
| Icons / images | `image` (decode), `resvg` (SVG), `libheif-rs` (HEIC) | — | Native-format support |

### 4.2 Backend / Core
| Concern | Recommendation | Why |
|---|---|---|
| Async runtime | **tokio** (multi-threaded, work-stealing) | Mature; great for I/O-bound FS work |
| File watching | **`notify`** (uses FSEvents on macOS) + coalescing layer | Zero-polling, event-driven |
| Filesystem ops | `std::fs`, `walkdir`, `fs_extra` | Standard |
| Extended attributes (tags) | `xattr` crate | Mirrors Finder tag storage exactly |
| Search index | **Custom mmap'd inverted index** (lean, zero-copy) — *decided* | mmap = near-zero RAM, best for the "reduce RAM" goal; `tantivy` explicitly dropped |
| Thumbnails | On-demand generation + **LRU disk cache** (SQLite or custom mmap) | Bounded memory |
| Quick Look | Shell to `qlmanage -p` (native) + custom renderers as fallback | Pixel-perfect previews |
| IPC | **Cap'n Proto** (zero-copy) or FlatBuffers over Unix socket | No (de)serialization overhead |
| Allocator | **`jemallocator`** or **`mimalloc`** | Less fragmentation → lower RSS |
| Observability | `tracing` + `tracing-subscriber` | Profiling-friendly |
| Config | `config` (TOML) | Simple |

### 4.3 Packaging & Delivery
| Concern | Tool |
|---|---|
| .app bundling | `cargo-packager` (or `cargo-bundle`) |
| Auto-update | `sparkle` (macOS) via thin Rust wrapper |
| Code signing / notarization | `rcodesign` or `xcrun notarytool` in CI |
| CI | GitHub Actions (aarch64 + x86_64 macOS runners) |

### 4.4 Stack Summary (one line)
> **Rust + Slint + winit + Skia/WGPU + macOS vibrancy shim + tokio daemon (`rustfinderd`) + Cap'n Proto IPC + jemalloc + custom mmap inverted index + GitHub Actions → `rustfinder.dmg`.**

---

## 5. Backend Plan (`rustfinderd`)

Long-running launchd daemon. Modules:

1. **`fs-core`** — path resolution, metadata, aliases/bookmarks, xattr tags, symlink handling.
2. **`watcher`** — FSEvents subscription; coalesces bursts (debounce 50–100 ms) before notifying UI.
3. **`indexer`** — incremental crawler; indexes metadata (name, kind, dates, size, tags, content-hash via `xxhash`) by default; optional content indexing. Stores in an mmap'd inverted index for near-zero RAM.
4. **`thumbnailer`** — bounded thread pool; generates thumbnails on demand; writes to an LRU disk cache; never holds more than N in RAM.
5. **`search`** — query parser (filename + metadata tokens + content), ranking by recency/relevance, Spotlight-like filters (`kind:image`, `date:today`, `tag:red`).
6. **`tags`** — 7 High Sierra tag colors; read/write via xattr; global tag registry.
7. **`preview`** — Quick Look server (native `qlmanage` + custom PDF/image/video frame renderers).

**IPC contract (sketch):**
```
enum Request {
  ListDir(PathBuf),
  Watch(PathBuf),
  Search(Query),
  GetThumb(PathBuf, u32),
  SetTag(PathBuf, Tag),
  Preview(PathBuf),
}
enum Response { Entries(Vec<Entry>), SearchHits(Vec<Hit>), Thumb(Bytes), ... }
```

**Memory guardrails:** all collections bounded; thumbnails pooled; index mmap'd; no unbounded caches.

---

## 6. Frontend Plan (UI mapped to High Sierra Finder)

Recreate the Finder window, panel by panel:

- **Toolbar:** view toggles (Icon / List / Column / Cover Flow), Back/Forward, Path control, segmented search field with token filters, Action (⚙) and View (•••) menus.
- **Sidebar (vibrancy glass):** Favorites, Devices, Shared, **Tags** (7 colors) — exactly like High Sierra.
- **Main views:**
  - *Icon view* — grid with metadata overlays, inline rename.
  - *List view* — sortable columns (Name, Date Modified, Size, Kind, Tags).
  - *Column view* — the signature 3-pane breadcrumb browser.
  - *Cover Flow* — horizontal flip-through with large preview + metadata strip.
- **Status bar:** item count + available disk space.
- **Tabs:** multiple folders per window (native tab strip).
- **Interactions:** context menus, drag-and-drop, spring-loaded folders, selection, Quick Look on Space, tag coloring, labels.
- **Preferences:** Appearance, Sidebar items, Advanced (indexing scope, cache size limit).

**State management:** Slint models bound to backend streams; virtualized lists (only visible rows in memory) → low RAM at scale.

---

## 7. Performance & RAM Strategy

- **Event-driven, never poll.** FSEvents + kqueue only.
- **Virtualized rendering.** 1,000,000 files in a folder = only visible rows allocated.
- **mmap the index & thumbnail metadata.** OS pages it; RSS stays tiny until accessed.
- **Bounded thread pools & LRU caches.** Explicit ceilings, monitored at runtime.
- **Zero-copy IPC.** Cap'n Proto; no JSON (de)serialization churn.
- **jemalloc/mimalloc.** Lower fragmentation than system malloc.
- **Lazy everything.** Thumbnails, previews, and metadata computed on demand.
- **Profiling gates.** `cargo flamegraph`, `instruments`, `malloc_history` in CI; RAM regression tests (RSS budget enforced).

---

## 8. Logo

### 8.1 Design Brief
- **Concept:** A stylized **magnifying glass** (Finder search) whose handle morphs into a **Rust crab claw** (the Rust mascot Ferris), fused into a single geometric mark.
- **Form:** Rounded-square macOS app-icon silhouette with subtle High Sierra *vibrancy/glass* gradient.
- **Palette:** Rust orange `#CE422B` (primary), graphite `#3A3A3C` → macOS blue `#0A84FF` gradient, soft translucent white highlights.
- **Constraints:** Works at **16 px** (menubar/sidebar), **512 px** (app icon), and monochrome. Flat, geometric, high-contrast, **no text, no letters**.
- **Deliverables:** 10 macOS icon sizes (16–512 @1x/2x), plus a monochrome variant.

### 8.2 Logo Generation Prompt (ready to use)
> A minimalist macOS app icon for "RustFinder", a Rust-rewritten file manager inspired by macOS High Sierra Finder. Clean rounded-square macOS app-icon silhouette with a subtle translucent vibrancy/glass effect. Centered mark: a stylized magnifying glass (Finder search) whose handle seamlessly becomes a Rust crab claw (Ferris). Soft graphite-to-blue High Sierra gradient background, rust-orange #CE422B accent on the claw. Flat vector aesthetic, geometric, high-contrast, works at both 512px and 16px, soft drop shadow, NO text, NO letters, transparent background.

*(A concept render is being generated alongside this plan — pick your favorite, and we can refine.)*

---

## 9. Custom Font

### 9.1 Design Brief — "RustFinder Grotesk" *(decision: fork Inter / IBM Plex — fast path)*
- **Purpose:** UI typeface tuned for file-manager legibility at 11–13 px, with **tabular numerals** (so file sizes/date columns align), a **monospace variant** for paths, and tight but open spacing.
- **Personality:** Neutral grotesk, slightly squared terminals — a nod to High Sierra's system font (San Francisco) but with a touch of Rust "industrial" character.
- **Weights:** Regular, Medium, Semibold (UI needs only 3). Variable font with `wght` axis.
- **Glyph set:** Latin Extended + common symbols + UI arrows/chevrons + tabular figures.
- **Base (locked):** Fork **Inter** (or IBM Plex Sans) and apply the customization brief — fastest route to a shipping, high-quality UI font. Original outlines deferred.

### 9.2 Font Generation Prompt (ready to use)
> Design a variable UI typeface called "RustFinder Grotesk". Neutral geometric grotesk optimized for 11–13px UI text. Three master weights (Regular 400, Medium 500, Semibold 600) on a single `wght` axis. Features required: tabular numerals (file sizes/columns align), a separate monospace variant for file paths, open apertures for screen legibility, slightly squared terminals evoking an "industrial/rust" character. Include Latin Extended, common UI symbols, chevrons/arrows, and dashes. Hint: start from Inter/IBM Plex Sans and apply tighter sidebearings, squared dot on 'i'/'j', and a rust-orange optional accent on glyph marks.

### 9.3 Rust Build Pipeline (how we ship it)
Generate/embed the font **in Rust** so the whole product stays Rust-native:
- Define glyph outlines with **`kurbo`** (Bézier paths).
- Build the binary font with **`write-fonts`** (Google Fonts' Rust OTF/TTF builder) → emit `.otf`/`.ttf` (variable axis supported).
- Rasterize/shape at runtime with **`fontdue`** + **`swash`**, or use **`cosmic-text`** for layout.
- Bundle the `.ttf` in the `.app`; load via `fontdb`.

```rust
// sketch: build pipeline (planning only)
use kurbo::BezPath;
use write_fonts::{FontBuilder, tables::glyf::Glyph};

fn build_font() -> Vec<u8> {
    let mut builder = FontBuilder::new();
    // for each glyph: builder.add_glyph(Glyph::new(outline: BezPath));
    builder.build().unwrap()
}
```

---

## 10. Master Build Prompt (paste into a coding agent)

```
You are implementing "RustFinder", a native Rust reimplementation of the macOS
High Sierra Finder focused on LOW RAM (<120MB idle) and HIGH performance.

ARCHITECTURE:
- Split process: a thin GUI (Slint + winit + macOS vibrancy shim, Skia/WGPU render)
  and a long-running daemon `rustfinderd` (tokio) owning the index, watcher,
  thumbnailer, and search. Communicate via Cap'n Proto over a Unix socket (zero-copy).
- RAM rules: mmap the index, virtualize all lists, bound every cache/LRU, use
  jemalloc, event-driven only (FSEvents via `notify`, never poll).

TECH STACK: Rust, Slint (UI), winit, skia-safe or wgpu+femtovg, objc/cocoa (vibrancy),
tokio, notify, xattr (tags), CUSTOM MMAP INVERTED INDEX (no tantivy), image/libheif-rs,
qlmanage (Quick Look), cargo-packager (bundle to rustfinder.dmg), sparkle (updates).
CI: GitHub Actions on macos-14 (aarch64) + macos-13 (x86_64) building rustfinder.dmg.

UI (map 1:1 to High Sierra Finder): toolbar (4 view toggles + search tokens),
vibrancy sidebar (Favorites/Devices/Shared/Tags), Icon/List/Column/Cover Flow views,
status bar, tabs, Quick Look (Space), xattr tags (7 colors), preferences.

DELIVER IN PHASES (see roadmap): backend daemon first, then indexer+search,
then frontend shell + column view, then other views, then tags/Quick Look/thumbnails,
then performance hardening + RAM audit, then packaging/beta.

CONSTRAINTS: no Electron/webview/Chromium; pure native; enforce RSS budget in CI
with profiling gates (flamegraph/instruments). Produce clean, modular, tested Rust.
Start with a spike proving winit window + NSVisualEffectView vibrancy + mmap index RSS.
```

---

## 11. Phased Roadmap

| Phase | Focus | Exit criteria |
|---|---|---|
| **0 — Spike** | winit window + macOS vibrancy shim; mmap index RSS proof | Translucent window renders; index mmap'd under 5 MB |
| **1 — Daemon** | `rustfinderd`: fs-core + watcher (FSEvents) + IPC | List a folder over IPC < 50 ms |
| **2 — Index+Search** | Incremental indexer + **custom mmap inverted index** + query engine | 100k-file search < 200 ms p95, index RSS < 5 MB |
| **3 — Frontend shell** | Slint window, toolbar, vibrancy sidebar, **Column view** | Browse + navigate smoothly |
| **4 — Other views** | Icon / List / Cover Flow (Skia/WGPU) | All 4 views virtualized |
| **5 — Tags/Preview** | xattr tags, Quick Look, thumbnails (LRU) | Tags persist; Space previews |
| **6 — Perf hardening** | jemalloc, pooling, profiling, RAM audit | Idle RSS < 120 MB, launch < 300 ms |
| **7 — Packaging** | .app bundle, signing, notarization, auto-update, beta | Signed/notarized beta shipped |

---

## 12. CI / GitHub Actions — Build & Release (`rustfinder.dmg`)

**Goal:** every push to `main` and every `v*` tag compiles RustFinder on macOS runners and produces a signed/notarized **`rustfinder.dmg`** artifact — with an RSS budget gate so regressions are caught automatically.

### 12.1 GitHub Actions prompt (ready to use)
> Set up a GitHub Actions workflow for the RustFinder repo. On `push` to `main` and on `tag` (`v*`), run on `macos-14` (aarch64) and `macos-13` (x86_64) runners. Steps: (1) checkout; (2) install Rust stable via `dtolnay/rust-toolchain`; (3) cache with `Swatinem/rust-cache`; (4) `cargo build --release` for the `rustfinder` and `rustfinderd` crates; (5) bundle the `.app` with `cargo packager` (or `cargo bundle`) and produce a **`rustfinder.dmg`**; (6) on tags, codesign with a Developer ID cert from secrets and notarize via `xcrun notarytool`, then staple; (7) upload `rustfinder.dmg` as a build artifact and, on tags, as a release asset. Add an RSS gate: launch the app headless, assert resident memory < 120 MB, fail the build otherwise.

### 12.2 Sample workflow (sketch)
```yaml
name: build
on:
  push: { branches: [main] }
  push: { tags: ['v*'] }
jobs:
  macos:
    strategy:
      matrix: { os: [macos-14, macos-13] }
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - run: cargo build --release
      - run: cargo packager --release          # emits rustfinder.dmg
      - name: codesign + notarize (tags only)
        if: startsWith(github.ref, 'refs/tags/')
        env:
          MACOS_CERT:     ${{ secrets.MACOS_CERT }}
          APPLE_ID:       ${{ secrets.APPLE_ID }}
          APPLE_PASSWORD: ${{ secrets.APPLE_PASSWORD }}
        run: |
          # codesign rustfinder.app with Developer ID Application
          # xcrun notarytool submit rustfinder.dmg --notarize
          # xcrun stapler staple rustfinder.dmg
      - uses: actions/upload-artifact@v4
        with: { name: rustfinder-${{ matrix.os }}, path: "dist/rustfinder.dmg" }
```
> Final distributable name (product decision): **`rustfinder.dmg`**.

---

## 13. Risks & Open Questions

**Risks**
- Recreating exact High Sierra *vibrancy* requires `NSVisualEffectView` (objc bridging) — not portable; mitigate with a blur fallback on other OSes.
- Apple Silicon + Intel universal binary testing needed.
- `qlmanage` may be deprecated in future macOS — keep custom renderers as fallback.
- Custom mmap index correctness (incremental updates, crash recovery) needs careful design in Phase 2.

**Open Questions (remaining — confirm before coding)**
1. Target macOS minimum version (12? 13? 14?)?
2. Cross-platform in v1, or macOS-only first?
3. *(resolved)* UI = **Slint**.
4. *(resolved)* Search = **custom mmap inverted index** (tantivy dropped).
5. *(resolved)* Font = **fork Inter / IBM Plex** (original deferred).
6. *(resolved)* Save = workspace only; distributable = **`rustfinder.dmg`**.

---

*Next step (after you confirm the open questions): we exit planning mode and start Phase 0 spike — or I can first refine the logo and font concepts.*
