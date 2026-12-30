use std::io;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum MistLogError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("I/O error for {path}: {source}")]
    IoPath {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Could not locate ArcDPS logs directory: {0}")]
    LogsDirNotFound(String),

    #[error("ZIP archive error: {0}")]
    Zip(String),

    #[error("SHA256 digest mismatch (expected {expected}, got {actual})")]
    DigestMismatch { expected: String, actual: String },

    #[error("Release asset not found: {0}")]
    EiReleaseAssetMissing(String),

    #[error("GW2EICLI failed (exit={exit_code:?}, reason={reason}): {stderr}")]
    EiProcessFailed {
        exit_code: Option<i32>,
        reason: String,
        stderr: String,
    },

    #[error("Expected GW2EICLI output file not found in {0}")]
    EiOutputMissing(PathBuf),

    #[error("Cache serialization error: {0}")]
    CacheCodec(String),

    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("database worker stopped")]
    StoreClosed,

    #[error("Background task failed: {0}")]
    TaskJoin(String),

    #[error("Operation cancelled")]
    Cancelled,
}

impl MistLogError {
    pub fn io_path(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::IoPath {
            path: path.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, MistLogError>;
