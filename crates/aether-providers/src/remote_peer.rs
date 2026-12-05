//! Remote peer storage provider bridging shards over Tailscale / LAN HTTP to
//! a paired `aether-desktop` instance.

use std::ops::Range;
use std::time::{Duration, Instant};

use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, RANGE};
use reqwest::StatusCode;
use tokio_util::sync::CancellationToken;

use crate::{ByteStream, HealthReport, ProviderError, StorageProvider, UploadReceipt};

/// Authenticated HTTP/Range storage provider backed by a paired Desktop peer.
#[derive(Debug, Clone)]
pub struct RemotePeerProvider {
    client: reqwest::Client,
    base_url: String,
    remote_provider_id: i64,
    auth_token: String,
}

impl RemotePeerProvider {
    /// Construct a remote peer storage provider.
    pub fn new(
        base_url: String,
        remote_provider_id: i64,
        auth_token: String,
    ) -> Result<Self, ProviderError> {
        let trimmed = base_url.trim_end_matches('/').to_owned();
        if trimmed.is_empty() || auth_token.is_empty() || remote_provider_id <= 0 {
            return Err(ProviderError::InvalidConfig(
                "RemotePeer requires base_url, positive remote_provider_id, and auth_token"
                    .into(),
            ));
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| ProviderError::Network(e.to_string()))?;
        Ok(Self {
            client,
            base_url: trimmed,
            remote_provider_id,
            auth_token,
        })
    }

    fn blob_url(&self, shard_name: &str) -> String {
        let encoded = urlencoding::encode(shard_name);
        format!(
            "{}/peer/blobs/{}/{}",
            self.base_url, self.remote_provider_id, encoded
        )
    }

    fn health_url(&self) -> String {
        format!("{}/peer/health", self.base_url)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.auth_token)
    }
}

fn map_status(status: StatusCode, context: &str) -> ProviderError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            ProviderError::Auth(format!("desktop peer rejected token ({status})"))
        }
        StatusCode::NOT_FOUND => ProviderError::NotFound(context.to_owned()),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
            ProviderError::RateLimited {
                retry_after_ms: Some(1_000),
                message: format!("desktop peer busy ({status})"),
            }
        }
        other => ProviderError::Network(format!("desktop peer error {other} on {context}")),
    }
}

#[async_trait]
impl StorageProvider for RemotePeerProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Peer
    }

    async fn upload_shard(
        &self,
        shard_name: &str,
        content_len: u64,
        mut stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError> {
        let mut buf = Vec::with_capacity(usize::try_from(content_len).unwrap_or(0));
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                item = stream.next() => {
                    match item {
                        Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                        Some(Err(e)) => return Err(e),
                        None => break,
                    }
                }
            }
        }

        let written = buf.len() as u64;
        let url = self.blob_url(shard_name);
        let req = self
            .client
            .put(&url)
            .header(AUTHORIZATION, self.bearer())
            .header(CONTENT_LENGTH, written)
            .body(Bytes::from(buf))
            .send();

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = req => res.map_err(|e| ProviderError::Network(format!("desktop peer unreachable: {e}")))?,
        };

        if !resp.status().is_success() {
            return Err(map_status(resp.status(), shard_name));
        }

        Ok(UploadReceipt {
            provider_file_id: shard_name.to_owned(),
            bytes_written: written,
        })
    }

    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError> {
        let url = self.blob_url(provider_file_id);
        let mut builder = self.client.get(&url).header(AUTHORIZATION, self.bearer());
        if let Some(r) = range {
            if r.end > r.start {
                builder = builder.header(RANGE, format!("bytes={}-{}", r.start, r.end - 1));
            }
        }

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = builder.send() => res.map_err(|e| ProviderError::Network(format!("desktop peer unreachable: {e}")))?,
        };

        if !resp.status().is_success() {
            return Err(map_status(resp.status(), provider_file_id));
        }

        let byte_stream = resp
            .bytes_stream()
            .map_err(|e| ProviderError::Network(e.to_string()));
        Ok(Box::pin(byte_stream))
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        let url = self.blob_url(provider_file_id);
        let resp = self
            .client
            .delete(&url)
            .header(AUTHORIZATION, self.bearer())
            .send()
            .await
            .map_err(|e| ProviderError::Network(format!("desktop peer unreachable: {e}")))?;
        if resp.status().is_success() || resp.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(map_status(resp.status(), provider_file_id))
        }
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        let start = Instant::now();
        let resp = self
            .client
            .get(self.health_url())
            .header(AUTHORIZATION, self.bearer())
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|e| ProviderError::Network(format!("desktop peer offline: {e}")))?;
        let latency_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
        if resp.status().is_success() {
            Ok(HealthReport {
                healthy: true,
                latency_ms,
                detail: Some(format!(
                    "desktop peer #{} at {}",
                    self.remote_provider_id, self.base_url
                )),
            })
        } else {
            Ok(HealthReport {
                healthy: false,
                latency_ms,
                detail: Some(format!("HTTP {}", resp.status())),
            })
        }
    }
}
