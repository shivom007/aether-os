//! Google Drive v3 streaming provider with resumable upload sessions and
//! single-flight OAuth2 token refresh (architecture §7.2–7.3).

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::{
    ByteStream, HealthReport, ProviderConfig, ProviderError, StorageProvider, TokenPersistHook,
    UploadReceipt,
};

/// Google Drive resumable upload slice size (8 MiB, multiple of 256 KiB required by Drive API).
const DRIVE_SLICE_BYTES: usize = 8 * 1024 * 1024;
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

#[derive(Debug, Clone)]
struct OAuthTokenState {
    client_id: String,
    client_secret: Option<String>,
    access_token: String,
    refresh_token: String,
    expiry: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct TokenRefreshResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    refresh_token: Option<String>,
}

#[derive(Serialize)]
struct DriveCreateMeta<'a> {
    name: &'a str,
}

#[derive(Deserialize)]
struct DriveFileResponse {
    id: String,
}

/// Format a `reqwest::Error` including its full `source()` cause chain.
fn format_reqwest_err(err: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut msg = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        msg.push_str(": ");
        msg.push_str(&src.to_string());
        cur = src.source();
    }
    msg
}

/// Google Drive v3 streaming storage adapter.
pub struct GoogleDriveProvider {
    client: reqwest::Client,
    token_state: Arc<Mutex<OAuthTokenState>>,
    persist_hook: Option<Arc<dyn TokenPersistHook>>,
}

impl GoogleDriveProvider {
    /// Construct a Google Drive v3 provider.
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
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            token_state: Arc::new(Mutex::new(OAuthTokenState {
                client_id,
                client_secret,
                access_token,
                refresh_token,
                expiry: parsed_expiry,
            })),
            persist_hook,
        }
    }

    /// Single-flight access token check + refresh protected by an async mutex.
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
            return Err(ProviderError::Auth(
                "missing Google Drive refresh token".into(),
            ));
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
            .post(GOOGLE_TOKEN_URL)
            .form(&form)
            .send()
            .await
            .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            return Err(ProviderError::Auth(format!(
                "Google token refresh failed (HTTP {status}): {txt}"
            )));
        }

        let refreshed: TokenRefreshResponse = resp
            .json()
            .await
            .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;
        state.access_token = refreshed.access_token;
        if let Some(rt) = refreshed.refresh_token {
            if !rt.is_empty() {
                state.refresh_token = rt;
            }
        }
        let expiry_str = refreshed.expires_in.map(|secs| {
            let exp = Utc::now() + chrono::Duration::seconds(secs);
            state.expiry = Some(exp);
            exp.to_rfc3339()
        });

        if let Some(hook) = &self.persist_hook {
            let cfg = ProviderConfig::GoogleDrive {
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
}

#[async_trait]
impl StorageProvider for GoogleDriveProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gdrive
    }

    async fn upload_shard(
        &self,
        shard_name: &str,
        content_len: u64,
        mut stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError> {
        let token = self.valid_access_token(false).await?;
        let file_name = format!("aether_{shard_name}.shard");

        let init_resp = self
            .client
            .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(CONTENT_TYPE, "application/json; charset=UTF-8")
            .header("X-Upload-Content-Type", "application/octet-stream")
            .header("X-Upload-Content-Length", content_len.to_string())
            .json(&DriveCreateMeta { name: &file_name })
            .send()
            .await
            .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;

        if init_resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ProviderError::Auth("Google Drive returned 401".into()));
        }
        if !init_resp.status().is_success() {
            let txt = init_resp.text().await.unwrap_or_default();
            return Err(ProviderError::Network(format!(
                "Google Drive resumable init failed: {txt}"
            )));
        }

        let session_uri = init_resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                ProviderError::Network("Google Drive missing Location header".into())
            })?;

        let mut offset = 0u64;
        let mut buf = Vec::with_capacity(DRIVE_SLICE_BYTES);
        let mut final_id: Option<String> = None;

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                item = stream.next() => {
                    match item {
                        Some(Ok(chunk)) => {
                            buf.extend_from_slice(&chunk);
                            while buf.len() >= DRIVE_SLICE_BYTES {
                                let slice: Vec<u8> = buf.drain(..DRIVE_SLICE_BYTES).collect();
                                let end = offset + slice.len() as u64 - 1;
                                let resp = self.put_slice(&session_uri, slice, offset, end, content_len).await?;
                                offset = end + 1;
                                if let Some(id) = resp {
                                    final_id = Some(id);
                                }
                            }
                        }
                        Some(Err(e)) => return Err(e),
                        None => break,
                    }
                }
            }
        }

        if !buf.is_empty() || content_len == 0 {
            let len = buf.len() as u64;
            let resp = if len == 0 {
                self.client
                    .put(&session_uri)
                    .header(CONTENT_LENGTH, "0")
                    .send()
                    .await
                    .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?
            } else {
                let end = offset + len - 1;
                if let Some(id) = self
                    .put_slice(&session_uri, buf, offset, end, content_len)
                    .await?
                {
                    return Ok(UploadReceipt {
                        provider_file_id: id,
                        bytes_written: offset + len,
                    });
                }
                return Err(ProviderError::Network(
                    "Google Drive resumable upload ended without file id".into(),
                ));
            };
            if !resp.status().is_success() {
                let txt = resp.text().await.unwrap_or_default();
                return Err(ProviderError::Network(format!(
                    "Google Drive empty upload failed: {txt}"
                )));
            }
            let parsed: DriveFileResponse = resp
                .json()
                .await
                .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;
            final_id = Some(parsed.id);
            offset += len;
        }

        let provider_file_id = final_id.ok_or_else(|| {
            ProviderError::Network("Google Drive upload completed without file id".into())
        })?;
        Ok(UploadReceipt {
            provider_file_id,
            bytes_written: offset,
        })
    }

    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError> {
        let url = format!("https://www.googleapis.com/drive/v3/files/{provider_file_id}?alt=media");
        let mut force_refresh = false;
        let resp = loop {
            let token = self.valid_access_token(force_refresh).await?;
            let mut req = self
                .client
                .get(&url)
                .header(AUTHORIZATION, format!("Bearer {token}"));
            if let Some(r) = range.clone() {
                req = req.header(RANGE, format!("bytes={}-{}", r.start, r.end.saturating_sub(1)));
            }
            let resp = req
                .send()
                .await
                .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;
            if resp.status() == StatusCode::UNAUTHORIZED && !force_refresh {
                force_refresh = true;
                continue;
            }
            break resp;
        };
        if resp.status() == StatusCode::NOT_FOUND {
            return Err(ProviderError::NotFound(provider_file_id.to_owned()));
        }
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ProviderError::Auth("Google Drive returned 401".into()));
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            return Err(ProviderError::Network(format!(
                "Google Drive download failed (HTTP {status}): {txt}"
            )));
        }
        let stream = resp.bytes_stream().map(move |item| {
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            item.map_err(|e| ProviderError::Network(format_reqwest_err(&e)))
        });
        Ok(Box::pin(stream))
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        let url = format!("https://www.googleapis.com/drive/v3/files/{provider_file_id}");
        let mut force_refresh = false;
        let resp = loop {
            let token = self.valid_access_token(force_refresh).await?;
            let resp = self
                .client
                .delete(&url)
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .send()
                .await
                .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;
            if resp.status() == StatusCode::UNAUTHORIZED && !force_refresh {
                force_refresh = true;
                continue;
            }
            break resp;
        };
        if resp.status() == StatusCode::NOT_FOUND || resp.status().is_success() {
            return Ok(());
        }
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ProviderError::Auth("Google Drive returned 401".into()));
        }
        let txt = resp.text().await.unwrap_or_default();
        Err(ProviderError::Network(format!(
            "Google Drive delete failed: {txt}"
        )))
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        let start = Instant::now();
        let mut force_refresh = false;
        let resp = loop {
            let token = self.valid_access_token(force_refresh).await?;
            let resp = self
                .client
                .get("https://www.googleapis.com/drive/v3/about?fields=user")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;
            if resp.status() == StatusCode::UNAUTHORIZED && !force_refresh {
                force_refresh = true;
                continue;
            }
            break resp;
        };
        let latency_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ProviderError::Auth("Google Drive token unauthorized".into()));
        }
        let healthy = resp.status().is_success();
        Ok(HealthReport {
            healthy,
            latency_ms,
            detail: Some(format!("HTTP {}", resp.status())),
        })
    }
}

impl GoogleDriveProvider {
    async fn put_slice(
        &self,
        session_uri: &str,
        slice: Vec<u8>,
        start: u64,
        end: u64,
        total: u64,
    ) -> Result<Option<String>, ProviderError> {
        let payload = Bytes::from(slice);
        let mut backoff = Duration::from_millis(500);
        for attempt in 0..4 {
            let resp = self
                .client
                .put(session_uri)
                .header(CONTENT_LENGTH, payload.len().to_string())
                .header(CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
                .body(payload.clone())
                .send()
                .await
                .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;

            if resp.status() == StatusCode::from_u16(308).unwrap_or(StatusCode::PERMANENT_REDIRECT)
            {
                return Ok(None);
            }
            if resp.status().is_success() {
                let parsed: DriveFileResponse = resp
                    .json()
                    .await
                    .map_err(|e| ProviderError::Network(format_reqwest_err(&e)))?;
                return Ok(Some(parsed.id));
            }
            if (resp.status() == StatusCode::TOO_MANY_REQUESTS || resp.status().is_server_error())
                && attempt < 3
            {
                tokio::time::sleep(backoff).await;
                backoff *= 2;
                continue;
            }
            let txt = resp.text().await.unwrap_or_default();
            return Err(ProviderError::Network(format!(
                "Google Drive slice upload failed: {txt}"
            )));
        }
        Err(ProviderError::Network(
            "Google Drive slice upload exhausted retries".into(),
        ))
    }
}
