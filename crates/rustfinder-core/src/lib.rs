//! `rustfinder-core` — the platform-independent engine behind RustFinder.
//!
//! This crate deliberately has **no GUI, no macOS, and no async dependencies** so it
//! can be unit-tested on any platform (including CI on Linux) and reused by both the
//! daemon (`rustfinderd`) and the GUI.
//!
//! Modules:
//! - [`date`]    — UTC calendar helpers shared by indexer and query parser.
//! - [`tags`]    — the 7 High Sierra tag colors and their xattr bitmask.
//! - [`fs`]      — cheap filesystem metadata + tag read/write (xattr).
//! - [`index`]   — the **custom mmap inverted index** (the RAM-critical centerpiece).
//! - [`search`]  — query parsing + ranking layered on top of [`index`].

pub mod date;
pub mod error;
pub mod fs;
pub mod index;
pub mod search;
pub mod tags;

pub use error::{Error, Result};
