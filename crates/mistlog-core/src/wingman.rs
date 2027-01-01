use std::time::Duration;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::constants::{USER_AGENT, WINGMAN_BASE_URL};
use crate::error::{MistLogError, Result};
use crate::shell::is_trusted_wingman_url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CheckUploadResponse {
    success: bool,
    log: Option<CheckUploadLog>,
    error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CheckUploadLog {
    html: Option<String>,
}

/// Async client for querying GW2 Wingman upload status and resolving log permalinks.
#[derive(Clone)]
pub struct WingmanClient {
    client: reqwest::Client,
    base_url: String,
}

impl WingmanClient {
    /// Builds a client targeting `https://gw2wingman.nevermindcreations.de`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Http`] if the underlying TLS HTTP client fails to initialize.
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self::with_client(WINGMAN_BASE_URL, client))
    }

    /// Builds a client using a caller-supplied `reqwest::Client` (useful for mock tests).
    pub fn with_client(base_url: impl Into<String>, client: reqwest::Client) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        }
    }

    /// Checks whether a log matching `(file_name, file_size, boss_id, account)` is indexed on
    /// GW2 Wingman, returning its trusted HTTPS permalink if available.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, or [`MistLogError::WingmanFailed`] on
    /// transport, HTTP, or JSON errors.
    pub async fn check_upload_permalink(
        &self,
        file_name: &str,
        file_size: u64,
        boss_id: u16,
        account: &str,
        cancel: CancellationToken,
    ) -> Result<Option<String>> {
        if cancel.is_cancelled() {
            return Err(MistLogError::Cancelled);
        }

        let url = format!("{}/checkUploadSuccessfulWithLog", self.base_url);
        let size_str = file_size.to_string();
        let boss_str = boss_id.to_string();
        let form = [
            ("file", file_name),
            ("filesize", size_str.as_str()),
            ("bossID", boss_str.as_str()),
            ("account", account),
        ];

        let req = self.client.post(&url).form(&form);
        let response = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            resp = req.send() => resp.map_err(|err| MistLogError::WingmanFailed(err.without_url().to_string()))?,
        };

        let status = response.status();
        let body = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            text = response.text() => text.map_err(|err| MistLogError::WingmanFailed(err.without_url().to_string()))?,
        };

        if !status.is_success() {
            return Err(MistLogError::WingmanFailed(format!("HTTP {status}")));
        }

        let parsed: CheckUploadResponse = serde_json::from_str(&body)
            .map_err(|err| MistLogError::WingmanFailed(format!("invalid JSON response: {err}")))?;

        if !parsed.success {
            if let Some(err) = parsed
                .error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                tracing::debug!(error = %err, "wingman log not yet indexed");
            }
            return Ok(None);
        }

        let Some(slug) = parsed
            .log
            .and_then(|l| l.html)
            .map(|s| s.trim().to_owned())
            .filter(|s| is_safe_slug(s))
        else {
            return Ok(None);
        };

        let permalink = format!("{WINGMAN_BASE_URL}/log/{slug}");
        if is_trusted_wingman_url(&permalink) {
            Ok(Some(permalink))
        } else {
            Ok(None)
        }
    }

    /// Polls [`Self::check_upload_permalink`] up to `attempts` times spaced by `interval`.
    ///
    /// Returns immediately on `Ok(Some(url))` or cancellation. Transient errors on earlier
    /// attempts are retried; the last error is returned only if every attempt fails.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, or the last
    /// [`MistLogError::WingmanFailed`] error if all attempts fail.
    #[allow(clippy::too_many_arguments)]
    pub async fn poll_upload_permalink(
        &self,
        file_name: &str,
        file_size: u64,
        boss_id: u16,
        account: &str,
        attempts: usize,
        interval: Duration,
        cancel: CancellationToken,
    ) -> Result<Option<String>> {
        let total = attempts.max(1);
        let mut last_err: Option<MistLogError> = None;

        for attempt in 0..total {
            match self
                .check_upload_permalink(file_name, file_size, boss_id, account, cancel.clone())
                .await
            {
                Ok(Some(url)) => return Ok(Some(url)),
                Ok(None) => {
                    last_err = None;
                }
                Err(MistLogError::Cancelled) => return Err(MistLogError::Cancelled),
                Err(err) => {
                    last_err = Some(err);
                }
            }

            if attempt + 1 < total {
                tokio::select! {
                    () = cancel.cancelled() => return Err(MistLogError::Cancelled),
                    () = tokio::time::sleep(interval) => {}
                }
            }
        }

        match last_err {
            Some(err) => Err(err),
            None => Ok(None),
        }
    }
}

fn is_safe_slug(slug: &str) -> bool {
    !slug.is_empty()
        && !slug.contains("..")
        && !slug.starts_with('.')
        && !slug.ends_with('.')
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}
