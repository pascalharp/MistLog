use std::io;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum MistLogError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Could not locate ArcDPS logs directory: {0}")]
    LogsDirNotFound(String),
}

pub type Result<T> = std::result::Result<T, MistLogError>;
