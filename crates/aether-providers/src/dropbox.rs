//! Dropbox v2 streaming provider using chunked upload sessions (eliminates
//! the legacy `io.ReadAll` full-shard buffering bug) and single-flight OAuth refresh.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::{
    ByteStream, HealthReport, ProviderConfig, ProviderError, StorageProvider, TokenPersistHook,
    UploadReceipt,
};

const DROPBOX_SLICE_BYTES: usize = 8 * 1024 * 1024;
const DROPBOX_TOKEN_URL: &str = "https://api.dropboxapi.com/oauth2/token";

#[derive(Debug, Clone)]
struct DropboxTokenState {
    client_id: String,
    client_secret: Option<String>,
    access_token: String,
    refresh_token: String,
    expiry: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct DropboxRefreshResp {
    access_token: String,
    #[serde(default)]
    expires_in: Option<i64>,
}

#[derive(Deserialize)]
struct UploadSessionStartResp {
    session_id: String,
}

#[derive(Deserialize)]
struct DropboxMetadataResp {
    id: String,
}

#[derive(Serialize)]
struct UploadSessionCursor<'a> {
    session_id: &'a str,
    offset: u64,
}

#[derive(Serialize)]
struct UploadSessionAppendArg<'a> {
    cursor: UploadSessionCursor<'a>,
    close: bool,
}

#[derive(Serialize)]
struct UploadSessionFinishArg<'a> {
    cursor: UploadSessionCursor<'a>,
    commit: CommitInfo<'a>,
}

#[derive(Serialize)]
struct CommitInfo<'a> {
    path: &'a str,
    mode: &'a str,
    autorename: bool,
    mute: bool,
    strict_conflict: bool,
}

/// Dropbox v2 streaming storage adapter.
pub struct DropboxProvider {
    client: reqwest::Client,
    token_state: Arc<Mutex<DropboxTokenState>>,
    persist_hook: Option<Arc<dyn TokenPersistHook>>,
}

impl DropboxProvider {
    /// Construct a Dropbox v2 provider.
    pub fn new(
        client_id: String,
        client_secret: Option<String>,
        access_token: String,
        refresh_token: String,
        expiry: Option<String>,
        persist_hook: Option<Arc<dyn TokenPersistHook>>,
    ) -> Self {
        let parsed_expiry = expiry
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        Self {
            client: reqwest::Client::new(),
            token_state: Arc::new(Mutex::new(DropboxTokenState {
                client_id,
                client_secret,
                access_token,
                refresh_token,
                expiry: parsed_expiry,
            })),
            persist_hook,
        }
    }

    async fn valid_access_token(&self, force_refresh: bool) -> Result<String, ProviderError> {
        let mut state = self.token_state.lock().await;
        let needs_refresh = force_refresh
            || state.access_token.is_empty()
            || state
                .expiry
                .map(|exp| exp <= Utc::now() + chrono::Duration::minutes(5))
                .unwrap_or(false);

        if !needs_refresh {
            return Ok(state.access_token.clone());
        }
        if state.refresh_token.is_empty() {
            return Err(ProviderError::Auth("missing Dropbox refresh token".into()));
        }

        let mut form = vec![
            ("client_id", state.client_id.as_str()),
            ("refresh_token", state.refresh_token.as_str()),
            ("grant_type", "refresh_token"),
        ];
        if let Some(sec) = &state.client_secret {
            form.push(("client_secret", sec.as_str()));
        }

        let resp = self
            .client
            .post(DROPBOX_TOKEN_URL)
            .form(&form)
            .send()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;

        if !resp.status().is_success() {
            let txt = resp.text().await.unwrap_or_default();
            return Err(ProviderError::Auth(format!(
                "Dropbox token refresh failed: {txt}"
            )));
        }

        let refreshed: DropboxRefreshResp = resp
            .json()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;
        state.access_token = refreshed.access_token;
        let expiry_str = refreshed.expires_in.map(|secs| {
            let exp = Utc::now() + chrono::Duration::seconds(secs);
            state.expiry = Some(exp);
            exp.to_rfc3339()
        });

        if let Some(hook) = &self.persist_hook {
            let cfg = ProviderConfig::Dropbox {
                client_id: state.client_id.clone(),
                client_secret: state.client_secret.clone(),
                access_token: state.access_token.clone(),
                refresh_token: state.refresh_token.clone(),
                expiry: expiry_str,
            };
            if let Ok(json) = serde_json::to_vec(&cfg) {
                let _ = hook.persist_config_json(json).await;
            }
        }

        Ok(state.access_token.clone())
    }

    async fn post_content_with_retry(
        &self,
        url: &str,
        token: &str,
        api_arg_json: String,
        body: Bytes,
    ) -> Result<reqwest::Response, ProviderError> {
        let mut backoff = Duration::from_millis(1000);
        for attempt in 0..4 {
            let resp = self
                .client
                .post(url)
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header("Dropbox-API-Arg", &api_arg_json)
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(body.clone())
                .send()
                .await
                .map_err(|e| ProviderError::Network(e.to_string()))?;

            if resp.status().is_success() {
                return Ok(resp);
            }
            if resp.status() == StatusCode::UNAUTHORIZED {
                return Err(ProviderError::Auth("Dropbox returned 401".into()));
            }
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            let status = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            let rate_limited = status == StatusCode::TOO_MANY_REQUESTS
                || txt.contains("too_many_write_operations")
                || txt.contains("rate_limiting");
            if (rate_limited || status.is_server_error()) && attempt < 3 {
                let wait = retry_after.map(Duration::from_secs).unwrap_or(backoff);
                tokio::time::sleep(wait).await;
                backoff *= 2;
                continue;
            }
            return Err(ProviderError::Network(format!("Dropbox API error: {txt}")));
        }
        Err(ProviderError::Network(
            "Dropbox request exhausted retries".into(),
        ))
    }
}

#[async_trait]
impl StorageProvider for DropboxProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Dropbox
    }

    async fn upload_shard(
        &self,
        shard_name: &str,
        _content_len: u64,
        mut stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError> {
        let token = self.valid_access_token(false).await?;
        let path = format!("/aether_{shard_name}.shard");

        // Start a chunked upload session with empty body so we never buffer the whole shard.
        let start_resp = self
            .post_content_with_retry(
                "https://content.dropboxapi.com/2/files/upload_session/start",
                &token,
                r#"{"close":false}"#.to_owned(),
                Bytes::new(),
            )
            .await?;
        let session: UploadSessionStartResp = start_resp
            .json()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;

        let mut offset = 0u64;
        let mut buf = Vec::with_capacity(DROPBOX_SLICE_BYTES);

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                item = stream.next() => {
                    match item {
                        Some(Ok(chunk)) => {
                            buf.extend_from_slice(&chunk);
                            while buf.len() >= DROPBOX_SLICE_BYTES {
                                let slice = Bytes::from(buf.drain(..DROPBOX_SLICE_BYTES).collect::<Vec<u8>>());
                                let len = slice.len() as u64;
                                let arg = serde_json::to_string(&UploadSessionAppendArg {
                                    cursor: UploadSessionCursor {
                                        session_id: &session.session_id,
                                        offset,
                                    },
                                    close: false,
                                })
                                .map_err(|e| ProviderError::Network(e.to_string()))?;
                                self.post_content_with_retry(
                                    "https://content.dropboxapi.com/2/files/upload_session/append_v2",
                                    &token,
                                    arg,
                                    slice,
                                )
                                .await?;
                                offset += len;
                            }
                        }
                        Some(Err(e)) => return Err(e),
                        None => break,
                    }
                }
            }
        }

        let tail = Bytes::from(buf);
        let tail_len = tail.len() as u64;
        let finish_arg = serde_json::to_string(&UploadSessionFinishArg {
            cursor: UploadSessionCursor {
                session_id: &session.session_id,
                offset,
            },
            commit: CommitInfo {
                path: &path,
                mode: "add",
                autorename: true,
                mute: true,
                strict_conflict: false,
            },
        })
        .map_err(|e| ProviderError::Network(e.to_string()))?;

        let finish_resp = self
            .post_content_with_retry(
                "https://content.dropboxapi.com/2/files/upload_session/finish",
                &token,
                finish_arg,
                tail,
            )
            .await?;
        let meta: DropboxMetadataResp = finish_resp
            .json()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;

        Ok(UploadReceipt {
            provider_file_id: meta.id,
            bytes_written: offset + tail_len,
        })
    }

    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError> {
        let token = self.valid_access_token(false).await?;
        let api_arg = serde_json::to_string(&serde_json::json!({ "path": provider_file_id }))
            .map_err(|e| ProviderError::Network(e.to_string()))?;
        let mut req = self
            .client
            .post("https://content.dropboxapi.com/2/files/download")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header("Dropbox-API-Arg", api_arg);
        if let Some(r) = range {
            req = req.header(RANGE, format!("bytes={}-{}", r.start, r.end.saturating_sub(1)));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ProviderError::Auth("Dropbox returned 401".into()));
        }
        if resp.status() == StatusCode::NOT_FOUND || resp.status() == StatusCode::CONFLICT {
            return Err(ProviderError::NotFound(provider_file_id.to_owned()));
        }
        if !resp.status().is_success() {
            let txt = resp.text().await.unwrap_or_default();
            return Err(ProviderError::Network(format!(
                "Dropbox download failed: {txt}"
            )));
        }
        let stream = resp.bytes_stream().map(move |item| {
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            item.map_err(|e| ProviderError::Network(e.to_string()))
        });
        Ok(Box::pin(stream))
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        let token = self.valid_access_token(false).await?;
        let resp = self
            .client
            .post("https://api.dropboxapi.com/2/files/delete_v2")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .json(&serde_json::json!({ "path": provider_file_id }))
            .send()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;
        if resp.status().is_success() {
            return Ok(());
        }
        let txt = resp.text().await.unwrap_or_default();
        if txt.contains("not_found") {
            return Ok(());
        }
        Err(ProviderError::Network(format!("Dropbox delete failed: {txt}")))
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        let token = self.valid_access_token(false).await?;
        let start = Instant::now();
        let resp = self
            .client
            .post("https://api.dropboxapi.com/2/users/get_current_account")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;
        let latency_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ProviderError::Auth("Dropbox token unauthorized".into()));
        }
        let healthy = resp.status().is_success();
        Ok(HealthReport {
            healthy,
            latency_ms,
            detail: Some(format!("HTTP {}", resp.status())),
        })
    }
}
