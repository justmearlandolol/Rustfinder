//! RustFinder GUI — Phase 0 spike placeholder (macOS-only).
//!
//! The real GUI is a Slint + winit window with an `NSVisualEffectView` vibrancy
//! shim behind the sidebar, built-in Image/Video viewers, and a thin IPC client
//! (`rustfinder-ipc`) talking to `rustfinderd`. Those dependencies require a
//! macOS toolchain, so this crate is kept as a detached scaffold (see
//! `crates/rustfinder-gui/README.md`) rather than a workspace member.
//!
//! This stub intentionally does nothing but explain itself; replace `main` with
//! the Slint app entry point on macOS.

fn main() {
    println!(
        "RustFinder GUI (scaffold)\n\
         \n\
         The Slint/winit GUI + macOS vibrancy shim land here (Phase 0/3).\n\
         Until then, use `rustfinder-cli` and the `rustfinderd` daemon —\n\
         they share this crate's future IPC contract (rustfinder-ipc)."
    );
}
