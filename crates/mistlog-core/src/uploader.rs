use std::fmt;
use std::path::Path;
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::constants::{
    DPS_REPORT_BASE_URL, DPS_REPORT_DETAILED_WVW_MAX_BYTES, DPS_REPORT_FALLBACK_BASE_URL,
    DPS_REPORT_MAX_FILE_BYTES, USER_AGENT,
};
use crate::error::{MistLogError, Result};
use crate::evtc_header::EncounterCategory;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Per-upload request options sent to `dps.report`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DpsReportUploadOptions {
    pub user_token: Option<String>,
    pub anonymous: bool,
    pub detailed_wvw: bool,
}

impl fmt::Debug for DpsReportUploadOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token = self
            .user_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|_| "<redacted>");
        f.debug_struct("DpsReportUploadOptions")
            .field("user_token", &token)
            .field("anonymous", &self.anonymous)
            .field("detailed_wvw", &self.detailed_wvw)
            .finish()
    }
}

/// Successful response metadata returned by `dps.report`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpsReportUploadResult {
    pub permalink: String,
    pub id: Option<String>,
    pub boss_name: Option<String>,
    pub success: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UploadResponseBody {
    error: Option<String>,
    id: Option<String>,
    permalink: Option<String>,
    encounter: Option<UploadEncounterBody>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UploadEncounterBody {
    boss: Option<String>,
    success: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TokenResponseBody {
    #[serde(rename = "userToken")]
    user_token: Option<String>,
    error: Option<String>,
}

enum AttemptOutcome<T> {
    Done(Result<T>),
    Retryable(MistLogError),
}

/// Async HTTP client for uploading EVTC logs to `dps.report` with `5xx`/transport failover.
#[derive(Clone)]
pub struct DpsReportClient {
    client: reqwest::Client,
    primary_base_url: String,
    fallback_base_url: Option<String>,
}

impl DpsReportClient {
    /// Builds a client targeting `https://dps.report` with failover to `https://b.dps.report`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Http`] if the underlying TLS HTTP client fails to initialize.
    pub fn new() -> Result<Self> {
        Self::with_endpoints(
            DPS_REPORT_BASE_URL,
            Some(DPS_REPORT_FALLBACK_BASE_URL.to_owned()),
        )
    }

    /// Builds a client using a caller-supplied `reqwest::Client` (useful for tests that bypass
    /// ambient HTTP proxies or override timeouts).
    pub fn with_client(
        primary_base_url: impl Into<String>,
        fallback_base_url: Option<String>,
        client: reqwest::Client,
    ) -> Self {
        let primary = primary_base_url.into().trim_end_matches('/').to_owned();
        let fallback = fallback_base_url
            .map(|url| url.trim_end_matches('/').to_owned())
            .filter(|url| !url.is_empty());

        Self {
            client,
            primary_base_url: primary,
            fallback_base_url: fallback,
        }
    }

    /// Builds a client targeting custom base URLs (intended for integration tests).
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Http`] if the underlying TLS HTTP client fails to initialize.
    pub fn with_endpoints(
        primary_base_url: impl Into<String>,
        fallback_base_url: Option<String>,
    ) -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self::with_client(
            primary_base_url,
            fallback_base_url,
            client,
        ))
    }

    /// Uploads a combat log file to `dps.report` via multipart `POST /uploadContent`.
    ///
    /// Fails over once to the backup mirror only on transport/timeout errors or HTTP `5xx`.
    /// Never fails over on HTTP `4xx` or `429` responses.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if `cancel` is triggered,
    /// [`MistLogError::RateLimited`] on HTTP `429`, [`MistLogError::UploadFailed`] on invalid
    /// input/server error payloads, or [`MistLogError::IoPath`] if the log file cannot be read.
    pub async fn upload_log(
        &self,
        log_path: &Path,
        category: EncounterCategory,
        options: &DpsReportUploadOptions,
        cancel: CancellationToken,
    ) -> Result<DpsReportUploadResult> {
        if cancel.is_cancelled() {
            return Err(MistLogError::Cancelled);
        }

        let meta = tokio::fs::metadata(log_path)
            .await
            .map_err(|err| MistLogError::io_path(log_path, err))?;
        let size_bytes = meta.len();
        if size_bytes == 0 {
            return Err(MistLogError::UploadFailed("log file is empty".to_owned()));
        }
        if size_bytes > DPS_REPORT_MAX_FILE_BYTES {
            return Err(MistLogError::UploadFailed(
                "log file exceeds dps.report 100 MB limit".to_owned(),
            ));
        }

        let bytes = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            read = tokio::fs::read(log_path) => read.map_err(|err| MistLogError::io_path(log_path, err))?,
        };
        if bytes.is_empty() {
            return Err(MistLogError::UploadFailed("log file is empty".to_owned()));
        }

        let file_name = log_path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("log.zevtc")
            .to_owned();

        let token = options
            .user_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let send_detailed_wvw = options.detailed_wvw
            && category == EncounterCategory::WvW
            && size_bytes <= DPS_REPORT_DETAILED_WVW_MAX_BYTES;

        let mut query: Vec<(&str, &str)> = Vec::with_capacity(5);
        query.push(("json", "1"));
        query.push(("generator", "ei"));
        if let Some(tok) = token {
            query.push(("userToken", tok));
        }
        if options.anonymous {
            query.push(("anonymous", "1"));
        }
        if send_detailed_wvw {
            query.push(("detailedwvw", "1"));
        }

        let primary_outcome = self
            .send_upload_attempt(
                &self.primary_base_url,
                &query,
                &file_name,
                bytes,
                token,
                &cancel,
            )
            .await;

        match primary_outcome {
            AttemptOutcome::Done(result) => result,
            AttemptOutcome::Retryable(primary_err) => {
                let Some(fallback_base) = &self.fallback_base_url else {
                    return Err(primary_err);
                };
                if cancel.is_cancelled() {
                    return Err(MistLogError::Cancelled);
                }
                tracing::warn!(
                    error = %primary_err,
                    "primary dps.report upload failed; retrying against fallback mirror"
                );
                let retry_bytes = tokio::select! {
                    () = cancel.cancelled() => return Err(MistLogError::Cancelled),
                    read = tokio::fs::read(log_path) => read.map_err(|err| MistLogError::io_path(log_path, err))?,
                };
                match self
                    .send_upload_attempt(
                        fallback_base,
                        &query,
                        &file_name,
                        retry_bytes,
                        token,
                        &cancel,
                    )
                    .await
                {
                    AttemptOutcome::Done(result) => result,
                    AttemptOutcome::Retryable(err) => Err(err),
                }
            }
        }
    }

    /// Requests a new `dps.report` user token via `GET /getUserToken`.
    ///
    /// Fails over once to the backup mirror only on transport/timeout errors or HTTP `5xx`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if `cancel` is triggered,
    /// [`MistLogError::RateLimited`] on HTTP `429`, or [`MistLogError::UploadFailed`] on HTTP or
    /// malformed JSON errors.
    pub async fn get_user_token(&self, cancel: CancellationToken) -> Result<String> {
        if cancel.is_cancelled() {
            return Err(MistLogError::Cancelled);
        }

        match self
            .send_token_attempt(&self.primary_base_url, &cancel)
            .await
        {
            AttemptOutcome::Done(result) => result,
            AttemptOutcome::Retryable(primary_err) => {
                let Some(fallback_base) = &self.fallback_base_url else {
                    return Err(primary_err);
                };
                if cancel.is_cancelled() {
                    return Err(MistLogError::Cancelled);
                }
                tracing::warn!(
                    error = %primary_err,
                    "primary dps.report token request failed; retrying against fallback mirror"
                );
                match self.send_token_attempt(fallback_base, &cancel).await {
                    AttemptOutcome::Done(result) => result,
                    AttemptOutcome::Retryable(err) => Err(err),
                }
            }
        }
    }

    async fn send_upload_attempt(
        &self,
        base_url: &str,
        query: &[(&str, &str)],
        file_name: &str,
        bytes: Vec<u8>,
        token: Option<&str>,
        cancel: &CancellationToken,
    ) -> AttemptOutcome<DpsReportUploadResult> {
        let raw_url = format!("{base_url}/uploadContent");
        let url = match Url::parse_with_params(&raw_url, query) {
            Ok(url) => url,
            Err(err) => {
                return AttemptOutcome::Done(Err(MistLogError::UploadFailed(sanitize_token(
                    &format!("invalid upload URL: {err}"),
                    token,
                ))));
            }
        };

        let form = Form::new().part("file", Part::bytes(bytes).file_name(file_name.to_owned()));
        let req = self.client.post(url).multipart(form);

        let response = tokio::select! {
            () = cancel.cancelled() => return AttemptOutcome::Done(Err(MistLogError::Cancelled)),
            resp = req.send() => match resp {
                Ok(resp) => resp,
                Err(err) => {
                    let msg = sanitize_token(&err.without_url().to_string(), token);
                    return AttemptOutcome::Retryable(MistLogError::UploadFailed(msg));
                }
            },
        };

        let status = response.status();
        let body = tokio::select! {
            () = cancel.cancelled() => return AttemptOutcome::Done(Err(MistLogError::Cancelled)),
            text = response.text() => match text {
                Ok(text) => text,
                Err(err) => {
                    let msg = sanitize_token(&err.without_url().to_string(), token);
                    return if status.is_server_error() {
                        AttemptOutcome::Retryable(MistLogError::UploadFailed(msg))
                    } else {
                        AttemptOutcome::Done(Err(MistLogError::UploadFailed(msg)))
                    };
                }
            },
        };

        parse_upload_response(status, &body, token)
    }

    async fn send_token_attempt(
        &self,
        base_url: &str,
        cancel: &CancellationToken,
    ) -> AttemptOutcome<String> {
        let url = format!("{base_url}/getUserToken");
        let req = self.client.get(&url).timeout(TOKEN_REQUEST_TIMEOUT);

        let response = tokio::select! {
            () = cancel.cancelled() => return AttemptOutcome::Done(Err(MistLogError::Cancelled)),
            resp = req.send() => match resp {
                Ok(resp) => resp,
                Err(err) => {
                    return AttemptOutcome::Retryable(MistLogError::UploadFailed(
                        err.without_url().to_string(),
                    ));
                }
            },
        };

        let status = response.status();
        let body = tokio::select! {
            () = cancel.cancelled() => return AttemptOutcome::Done(Err(MistLogError::Cancelled)),
            text = response.text() => match text {
                Ok(text) => text,
                Err(err) => {
                    let msg = err.without_url().to_string();
                    return if status.is_server_error() {
                        AttemptOutcome::Retryable(MistLogError::UploadFailed(msg))
                    } else {
                        AttemptOutcome::Done(Err(MistLogError::UploadFailed(msg)))
                    };
                }
            },
        };

        parse_token_response(status, &body)
    }
}

fn sanitize_token(message: &str, token: Option<&str>) -> String {
    match token.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tok) => message.replace(tok, "<redacted>"),
        None => message.to_owned(),
    }
}

fn extract_json_error(body: &str, token: Option<&str>) -> Option<String> {
    let parsed: UploadResponseBody = serde_json::from_str(body).ok()?;
    let err = parsed.error?;
    let trimmed = err.trim();
    (!trimmed.is_empty()).then(|| sanitize_token(trimmed, token))
}

fn parse_upload_response(
    status: StatusCode,
    body: &str,
    token: Option<&str>,
) -> AttemptOutcome<DpsReportUploadResult> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return AttemptOutcome::Done(Err(MistLogError::RateLimited));
    }

    if status.is_server_error() {
        let msg = extract_json_error(body, token).unwrap_or_else(|| format!("HTTP {status}"));
        return AttemptOutcome::Retryable(MistLogError::UploadFailed(msg));
    }

    let parsed: UploadResponseBody = match serde_json::from_str(body) {
        Ok(parsed) => parsed,
        Err(err) => {
            let msg = if status.is_success() {
                sanitize_token(&format!("invalid JSON response: {err}"), token)
            } else {
                format!("HTTP {status}")
            };
            return AttemptOutcome::Done(Err(MistLogError::UploadFailed(msg)));
        }
    };

    if let Some(err) = parsed
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return AttemptOutcome::Done(Err(MistLogError::UploadFailed(sanitize_token(err, token))));
    }

    if !status.is_success() {
        return AttemptOutcome::Done(Err(MistLogError::UploadFailed(format!("HTTP {status}"))));
    }

    let permalink = parsed.permalink.as_deref().map_or_default(str::trim);
    if !crate::shell::is_trusted_dps_report_url(permalink) {
        return AttemptOutcome::Done(Err(MistLogError::UploadFailed(
            "response did not include a trusted https dps.report permalink".to_owned(),
        )));
    }

    let (boss_name, success) = match parsed.encounter {
        Some(enc) => (enc.boss.filter(|s| !s.trim().is_empty()), enc.success),
        None => (None, None),
    };

    AttemptOutcome::Done(Ok(DpsReportUploadResult {
        permalink: permalink.to_owned(),
        id: parsed.id.filter(|s| !s.trim().is_empty()),
        boss_name,
        success,
    }))
}

fn parse_token_response(status: StatusCode, body: &str) -> AttemptOutcome<String> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return AttemptOutcome::Done(Err(MistLogError::RateLimited));
    }
    if status.is_server_error() {
        let msg = extract_json_error(body, None).unwrap_or_else(|| format!("HTTP {status}"));
        return AttemptOutcome::Retryable(MistLogError::UploadFailed(msg));
    }

    let parsed: TokenResponseBody = match serde_json::from_str(body) {
        Ok(parsed) => parsed,
        Err(err) => {
            let msg = if status.is_success() {
                format!("invalid JSON response: {err}")
            } else {
                format!("HTTP {status}")
            };
            return AttemptOutcome::Done(Err(MistLogError::UploadFailed(msg)));
        }
    };

    if let Some(err) = parsed
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return AttemptOutcome::Done(Err(MistLogError::UploadFailed(err.to_owned())));
    }

    if !status.is_success() {
        return AttemptOutcome::Done(Err(MistLogError::UploadFailed(format!("HTTP {status}"))));
    }

    let Some(token) = parsed
        .user_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return AttemptOutcome::Done(Err(MistLogError::UploadFailed(
            "response did not include a userToken".to_owned(),
        )));
    };

    AttemptOutcome::Done(Ok(token.to_owned()))
}
