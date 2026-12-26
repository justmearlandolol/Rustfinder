//! Cheap filesystem metadata + tag read/write.
//!
//! This module is intentionally dependency-light. Kind detection is by extension
//! (fast, no ContentType lookups). Tags are read/written through extended attributes:
//! a portable `com.rustfinder.tags` mask everywhere, plus (on macOS) a mirror into
//! Finder's native `com.apple.metadata:_kMDItemUserTags` so tags survive outside
//! RustFinder.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::tags::TagSet;

/// A coarse file kind — drives the `kind:` search filter and the sidebar grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Directory,
    Image,
    Video,
    Audio,
    Text,
    Document,
    Code,
    Archive,
    App,
    Other,
}

impl Kind {
    /// Stable 1-byte code persisted in the index.
    pub fn code(self) -> u8 {
        match self {
            Kind::Directory => 1,
            Kind::Image => 2,
            Kind::Video => 3,
            Kind::Audio => 4,
            Kind::Text => 5,
            Kind::Document => 6,
            Kind::Code => 7,
            Kind::Archive => 8,
            Kind::App => 9,
            Kind::Other => 0,
        }
    }

    pub fn from_code(c: u8) -> Kind {
        match c {
            1 => Kind::Directory,
            2 => Kind::Image,
            3 => Kind::Video,
            4 => Kind::Audio,
            5 => Kind::Text,
            6 => Kind::Document,
            7 => Kind::Code,
            8 => Kind::Archive,
            9 => Kind::App,
            _ => Kind::Other,
        }
    }

    /// Lowercased token stored in the index (e.g. `kind:image`).
    pub fn token(self) -> &'static str {
        match self {
            Kind::Directory => "kind:directory",
            Kind::Image => "kind:image",
            Kind::Video => "kind:video",
            Kind::Audio => "kind:audio",
            Kind::Text => "kind:text",
            Kind::Document => "kind:document",
            Kind::Code => "kind:code",
            Kind::Archive => "kind:archive",
            Kind::App => "kind:app",
            Kind::Other => "kind:other",
        }
    }

    pub fn from_extension(ext: &str) -> Kind {
        let ext = ext.to_ascii_lowercase();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "tif" | "tiff" | "heic" | "webp" | "bmp"
            | "svg" | "ico" | "raw" | "cr2" | "nef" | "arw" | "dng" => Kind::Image,
            "mp4" | "m4v" | "mov" | "avi" | "mkv" | "webm" | "mpg" | "mpeg" | "wmv"
            | "flv" => Kind::Video,
            "mp3" | "m4a" | "aac" | "flac" | "wav" | "ogg" | "opus" | "wma" => Kind::Audio,
            "txt" | "md" | "rst" | "log" | "csv" | "tsv" | "rtf" => Kind::Text,
            "pdf" | "doc" | "docx" | "pages" | "ppt" | "pptx" | "xls" | "xlsx"
            | "numbers" | "key" => Kind::Document,
            "rs" | "py" | "js" | "ts" | "c" | "cpp" | "h" | "hpp" | "go" | "java"
            | "rb" | "sh" | "json" | "yaml" | "yml" | "toml" | "xml" | "html"
            | "css" | "swift" | "kt" | "php" => Kind::Code,
            "zip" | "gz" | "tgz" | "tar" | "bz2" | "xz" | "7z" | "rar" | "dmg"
            | "iso" => Kind::Archive,
            "app" | "exe" | "apk" | "deb" | "rpm" => Kind::App,
            _ => Kind::Other,
        }
    }
}

/// One indexed document's metadata. Serialized into the mmap'd index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocMeta {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub kind: Kind,
    pub tags: TagSet,
}

impl DocMeta {
    /// Stat a path and derive its [`DocMeta`]. Errors are surfaced so the indexer
    /// can skip unreadable entries instead of aborting.
    pub fn for_path(path: &Path) -> Result<DocMeta> {
        let md = std::fs::symlink_metadata(path).map_err(|e| crate::error::Error::io(path, e))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_dir = md.is_dir();
        let kind = if is_dir {
            Kind::Directory
        } else {
            Kind::from_extension(
                path.extension()
                    .map(|e| e.to_string_lossy())
                    .as_deref()
                    .unwrap_or(""),
            )
        };
        let mtime_ns = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let tags = read_tags(path).unwrap_or_default();
        Ok(DocMeta {
            path: path.to_path_buf(),
            name,
            size: md.len(),
            mtime_ns,
            kind,
            tags,
        })
    }
}

/// Extended attribute key for our portable tag mask.
const XATTR_TAGS: &str = "com.rustfinder.tags";

/// Read the tag mask for `path` from xattr (portable across macOS/Linux).
pub fn read_tags(path: &Path) -> Result<TagSet> {
    #[cfg(feature = "xattr")]
    {
        if let Ok(Some(bytes)) = xattr::get(path, XATTR_TAGS) {
            if let Some(&m) = bytes.first() {
                return Ok(TagSet::from_mask(m));
            }
        }
        Ok(TagSet::EMPTY)
    }
    #[cfg(not(feature = "xattr"))]
    {
        let _ = path;
        Ok(TagSet::EMPTY)
    }
}

/// Write the tag mask for `path` to xattr.
///
/// TODO(macOS): also mirror the mask into Finder's native
/// `com.apple.metadata:_kMDItemUserTags` binary plist so tags appear in the stock
/// Finder. That needs a correct bplist encoder (header, object table, offset table,
/// trailer); intentionally not stubbed with a partial writer here.
pub fn write_tags(path: &Path, tags: TagSet) -> Result<()> {
    #[cfg(feature = "xattr")]
    {
        xattr::set(path, XATTR_TAGS, &[tags.mask()])
            .map_err(|e| crate::error::Error::Xattr { path: path.to_path_buf(), source: e })?;
        Ok(())
    }
    #[cfg(not(feature = "xattr"))]
    {
        let _ = (path, tags);
        Ok(())
    }
}
