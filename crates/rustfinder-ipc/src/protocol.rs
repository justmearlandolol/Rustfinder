//! Request/Response message types exchanged over the socket.
//!
//! DTOs use plain `String`/`u8` fields (not `PathBuf`/enums) so the wire format is
//! stable regardless of how the core types evolve; conversions to/from
//! [`rustfinder_core::fs::DocMeta`] live here.

use rustfinder_core::fs::{DocMeta, Kind};
use rustfinder_core::tags::TagSet;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Bumped when the wire format changes incompatibly.
pub const PROTOCOL_VERSION: u32 = 1;

/// Serializable mirror of `DocMeta` (path as String; kind/tags as raw codes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryDto {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub kind: u8,
    pub tags: u8,
}

impl EntryDto {
    pub fn from_meta(meta: &DocMeta) -> Self {
        EntryDto {
            path: meta.path.to_string_lossy().into_owned(),
            name: meta.name.clone(),
            size: meta.size,
            mtime_ns: meta.mtime_ns,
            kind: meta.kind.code(),
            tags: meta.tags.mask(),
        }
    }

    pub fn to_meta(&self) -> DocMeta {
        DocMeta {
            path: PathBuf::from(&self.path),
            name: self.name.clone(),
            size: self.size,
            mtime_ns: self.mtime_ns,
            kind: Kind::from_code(self.kind),
            tags: TagSet::from_mask(self.tags),
        }
    }
}

/// One search hit: doc id, relevance score, and the full metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitDto {
    pub doc_id: u32,
    pub score: u32,
    pub entry: EntryDto,
}

impl HitDto {
    pub fn from_hit(hit: &rustfinder_core::index::SearchHit) -> Self {
        HitDto {
            doc_id: hit.doc_id,
            score: hit.score,
            entry: EntryDto::from_meta(&hit.meta),
        }
    }
}

/// Metadata for the preview/Quick-Look path; `width`/`height` are 0 when unknown
/// (e.g. video frame probing is not implemented yet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewDto {
    pub entry: EntryDto,
    pub width: u32,
    pub height: u32,
}

/// Everything the GUI (or CLI) can ask the daemon to do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// Liveness/version probe.
    Ping,
    /// List one directory (non-recursive), directories first.
    ListDir { path: String },
    /// Full-text/filter search over the mmap index (`kind:image`, `tag:red`, …).
    Search { query: String, limit: u32 },
    /// Thumbnail PNG for an image, downscaled to at most `width` px wide.
    GetThumb { path: String, width: u32 },
    /// Replace the tag mask (7-bit) on a path.
    SetTag { path: String, mask: u8 },
    /// Metadata + dimensions for the image/video preview surfaces.
    Preview { path: String },
    /// Index contents summary.
    Stats,
    /// (Re)build the index from `root` (empty string = keep current root).
    Reindex { root: String },
    /// Subscribe to filesystem changes under `path`.
    Watch { path: String },
}

/// Everything the daemon can answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Pong { protocol: u32, version: String },
    Entries(Vec<EntryDto>),
    SearchHits(Vec<HitDto>),
    Thumb { width: u32, height: u32, data: Vec<u8> },
    Preview(PreviewDto),
    Stats { docs: u32, terms: u32 },
    Tagged,
    Subscribed,
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustfinder_core::fs::Kind;
    use std::path::PathBuf;

    #[test]
    fn entry_roundtrip() {
        let mut tags = TagSet::EMPTY;
        tags.insert(rustfinder_core::tags::TagColor::Red);
        let meta = DocMeta {
            path: PathBuf::from("/tmp/photo.png"),
            name: "photo.png".into(),
            size: 42,
            mtime_ns: 123,
            kind: Kind::Image,
            tags,
        };
        let dto = EntryDto::from_meta(&meta);
        assert_eq!(dto.kind, Kind::Image.code());
        assert_eq!(dto.to_meta(), meta);
    }
}
