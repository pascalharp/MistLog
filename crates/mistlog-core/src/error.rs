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

    #[error("Digest mismatch (expected {expected}, got {actual})")]
    DigestMismatch { expected: String, actual: String },

    #[error("Release asset not found: {0}")]
    EiReleaseAssetMissing(String),

    #[error(".NET runtime release asset not found: {0}")]
    DotNetReleaseAssetMissing(String),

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

    #[error("dps.report upload failed: {0}")]
    UploadFailed(String),

    #[error("dps.report rate limit reached; try again shortly")]
    RateLimited,

    #[error("Wingman upload failed: {0}")]
    WingmanFailed(String),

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

    /// Returns `true` when `GW2EICLI` rejected the log file itself (for example missing boss
    /// target or too short), meaning automatic retries will never succeed.
    pub fn is_permanent_log_error(&self) -> bool {
        matches!(
            self,
            Self::EiProcessFailed { reason, .. }
                if reason.eq_ignore_ascii_case("FileContent")
                    || reason.eq_ignore_ascii_case("TooShort")
        )
    }

    /// Returns a concise user-facing error summary when [`Self::is_permanent_log_error`] is true.
    pub fn permanent_error_summary(&self) -> Option<String> {
        if !self.is_permanent_log_error() {
            return None;
        }
        match self {
            Self::EiProcessFailed { reason, stderr, .. } => {
                let trimmed = stderr.trim();
                if trimmed.is_empty() {
                    Some(reason.clone())
                } else {
                    Some(trimmed.to_owned())
                }
            }
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, MistLogError>;
