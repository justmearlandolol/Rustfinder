# RustFinder GUI (macOS-only scaffold)

Status: **Phase 0 stub.** The portable workspace (`rustfinder-core`, `rustfinder-ipc`,
`rustfinderd`, `rustfinder-cli`) builds and tests anywhere; this crate is detached
from that workspace and needs macOS + the Slint/winit toolchain.

## What lands here

- **Slint** UI recreating the High Sierra Finder window: toolbar (Icon/List/Column/
  Cover Flow toggles, tokenized search), vibrancy-glass sidebar (Favorites, Devices,
  Shared, 7 Tags), status bar, tabs.
- **winit** windowing + a small `objc`/`cocoa` shim wrapping `NSVisualEffectView`
  behind the sidebar for authentic High Sierra translucency.
- **Built-in Image Viewer** and **Video Viewer** windows (bitmaps / playback
  surfaces served by `rustfinderd` over `rustfinder-ipc`).
- Virtualized lists/models: only visible rows are materialized (RAM rule).

## Integration checklist (on a Mac)

1. Add deps: `slint`, `winit`, `raw-window-handle` (+ `objc`/`cocoa` for the shim);
   the GUI process must stay under ~40 MB RSS, so no heavyweight render stack
   beyond wgpu/skia-lite.
2. Implement an IPC client over `rustfinder-ipc` (Unix socket, framed postcard):
   `ListDir`, `Search`, `GetThumb`, `SetTag`, `Preview`, `Watch`.
3. Spawn-or-connect: if `rustfinderd` is not running, launch it (launchd plist in
   `packaging/launchd/`) and retry the socket.
4. Re-attach this crate to the workspace `members` in the root `Cargo.toml` and
   update `packaging/rustfinder.toml` (cargo-packager → `rustfinder.dmg`).
5. Ship the app icon from `assets/rustfinder_logo_concept.png` (generate the
   16–512 @1x/2x .icns set) and the "RustFinder Grotesk" font (fork of Inter;
   see `docs/rustfinder.md` §7).
