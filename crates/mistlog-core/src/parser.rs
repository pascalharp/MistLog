use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use tokio_util::sync::CancellationToken;

use crate::error::Result;

/// Raw JSON output emitted by a parser backend for one combat log.
/// When dropped, the temporary output directory (and raw 5-30 MB JSON file) is deleted
/// automatically unless converted via [`Self::into_persisted_path`].
#[derive(Debug)]
pub struct RawJsonOutput {
    pub json_path: PathBuf,
    pub elapsed_ms: u64,
    pub status: String,
    temp_dir: Option<PathBuf>,
}

impl RawJsonOutput {
    pub fn from_temp_dir(
        json_path: PathBuf,
        elapsed_ms: u64,
        status: String,
        temp_dir: PathBuf,
    ) -> Self {
        Self {
            json_path,
            elapsed_ms,
            status,
            temp_dir: Some(temp_dir),
        }
    }

    pub fn into_persisted_path(mut self) -> PathBuf {
        self.temp_dir = None;
        self.json_path.clone()
    }
}

impl Drop for RawJsonOutput {
    fn drop(&mut self) {
        if let Some(dir) = self.temp_dir.take()
            && let Err(err) = fs::remove_dir_all(&dir)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %dir.display(),
                error = %err,
                "failed to clean up temporary parser output directory"
            );
        }
    }
}

/// Async parser boundary decoupling cache, watcher, state, and UI from how Elite Insights runs.
/// Today this is implemented by one-shot [`crate::ei_runner::EiRunner`]; a warm sidecar can
/// implement the same trait later without changing callers.
pub trait LogParser: Send + Sync {
    fn parse_to_raw_json<'a>(
        &'a self,
        log_path: &'a Path,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<RawJsonOutput>> + Send + 'a>>;
}
