//! IPC contract between the thin RustFinder GUI and the `rustfinderd` daemon.
//!
//! Transport: a Unix-domain socket, one connection per GUI process, length-prefixed
//! frames. Payloads are [`postcard`]-encoded `serde` messages — compact, no JSON.
//!
//! > **Cap'n Proto note:** the locked spec calls for Cap'n Proto zero-copy framing.
//! > Cap'n Proto requires the `capnpc` code generator at build time, which is not
//! > available in every environment (including the one this was first written in).
//! > v1 therefore ships the *same* Request/Response contract over postcard, and
//! > `schema/rustfinder.capnp` in this crate documents the exact Cap'n Proto schema
//! > to migrate to. Swapping the codec in [`framing`] is the only change required;
//! > the daemon, CLI, and (future) GUI dispatch on the same enums.
//!
//! Frame format: `len: u32 LE` followed by `len` postcard bytes. See [`framing`].

pub mod framing;
pub mod protocol;

pub use framing::{decode_request, decode_response, encode_request, encode_response, Error, Result};
pub use protocol::{
    EntryDto, HitDto, PreviewDto, Request, Response, PROTOCOL_VERSION,
};

use std::path::PathBuf;

/// Default Unix socket path for the daemon: `$RUSTFINDER_SOCKET` if set, else
/// `$TMPDIR/rustfinderd.sock` (per-user on macOS via `std::env::temp_dir`).
pub fn default_socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RUSTFINDER_SOCKET") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::temp_dir().join("rustfinderd.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_path_is_sock_file() {
        let p = default_socket_path();
        assert!(p.to_string_lossy().ends_with(".sock"), "{p:?}");
    }
}
