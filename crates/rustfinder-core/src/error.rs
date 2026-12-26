use std::path::PathBuf;

/// Unified error type for the core crate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("mmap error: {0}")]
    Mmap(String),

    #[error("index corrupt at offset {offset}: {reason}")]
    Corrupt { offset: u64, reason: String },

    #[error("unsupported kind code {0}")]
    UnknownKind(u8),

    #[error("xattr error on {path:?}: {source}")]
    Xattr {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("serialization error: {0}")]
    Codec(String),
}

/// Convenience alias.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }
}
