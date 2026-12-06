//! Remote peer storage provider bridging shards over Tailscale / LAN HTTP to
//! a paired `aether-desktop` instance.

use std::ops::Range;
use std::time::{Duration, Instant};

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, RANGE};
use reqwest::StatusCode;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::{ByteStream, HealthReport, ProviderError, StorageProvider, UploadReceipt};

/// Header indicating the HTTP blob payload is AES-256-GCM transport-encrypted under `auth_token`.
pub const PEER_BLOB_ENC_HEADER: &str = "x-aether-peer-enc";
/// Client capability header advertising support for transport-encrypted blob responses.
pub const PEER_BLOB_ACCEPT_ENC_HEADER: &str = "x-aether-accept-peer-enc";
const PEER_BLOB_NONCE_LEN: usize = 12;

fn derive_peer_blob_wire_key(auth_token: &str) -> Result<Zeroizing<[u8; 32]>, ProviderError> {
    let hk = Hkdf::<Sha256>::new(None, auth_token.as_bytes());
    let mut key = Zeroizing::new([0u8; 32]);
    hk.expand(b"aether:peer:blob-wire:v1", key.as_mut())
        .map_err(|_| ProviderError::Auth("failed to derive peer transport key".into()))?;
    Ok(key)
}

/// Encrypt a shard payload for HTTP LAN/Tailscale transport (`[12B nonce || CT || 16B tag]`).
pub fn seal_peer_transport_blob(
    auth_token: &str,
    shard_name: &str,
    plain: &[u8],
) -> Result<Vec<u8>, ProviderError> {
    let key = derive_peer_blob_wire_key(auth_token)?;
    let mut nonce = [0u8; PEER_BLOB_NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new(key.as_ref().into());
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plain,
                aad: shard_name.as_bytes(),
            },
        )
        .map_err(|_| ProviderError::Network("failed to encrypt peer transport blob".into()))?;
    let mut out = Vec::with_capacity(PEER_BLOB_NONCE_LEN + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Decrypt an HTTP peer transport blob sealed by [`seal_peer_transport_blob`].
pub fn open_peer_transport_blob(
    auth_token: &str,
    shard_name: &str,
    sealed: &[u8],
) -> Result<Vec<u8>, ProviderError> {
    if sealed.len() < PEER_BLOB_NONCE_LEN + 16 {
        return Err(ProviderError::Network(
            "peer transport blob truncated".into(),
        ));
    }
    let key = derive_peer_blob_wire_key(auth_token)?;
    let (nonce, ct) = sealed.split_at(PEER_BLOB_NONCE_LEN);
    let cipher = Aes256Gcm::new(key.as_ref().into());
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ct,
                aad: shard_name.as_bytes(),
            },
        )
        .map_err(|_| ProviderError::Auth("peer transport blob authentication failed".into()))
}

/// Authenticated HTTPS/Range storage provider backed by a paired Desktop or Android peer.
#[derive(Debug, Clone)]
pub struct RemotePeerProvider {
    client: reqwest::Client,
    base_url: String,
    remote_provider_id: i64,
    auth_token: String,
    wire_key: Option<String>,
}

impl RemotePeerProvider {
    /// Construct a remote peer storage provider without optional pin/wire key overrides.
    pub fn new(
        base_url: String,
        remote_provider_id: i64,
        auth_token: String,
    ) -> Result<Self, ProviderError> {
        Self::new_with_security(base_url, remote_provider_id, auth_token, None, None)
    }

    /// Construct a remote peer storage provider with pinned TLS cert SHA-256 and a
    /// transport encryption key separate from `auth_token`.
    pub fn new_with_security(
        base_url: String,
        remote_provider_id: i64,
        auth_token: String,
        cert_sha256: Option<String>,
        wire_key_b64: Option<String>,
    ) -> Result<Self, ProviderError> {
        let trimmed = base_url.trim_end_matches('/').to_owned();
        if trimmed.is_empty() || auth_token.is_empty() || remote_provider_id <= 0 {
            return Err(ProviderError::InvalidConfig(
                "RemotePeer requires base_url, positive remote_provider_id, and auth_token"
                    .into(),
            ));
        }
        crate::tls::validate_endpoint_url(&trimmed, false)?;
        let pin = cert_sha256.filter(|s| !s.trim().is_empty());
        let wire_key = wire_key_b64.filter(|s| !s.trim().is_empty());
        let client = crate::tls::build_peer_http_client(
            pin.as_deref(),
            Duration::from_secs(120),
        )?;
        Ok(Self {
            client,
            base_url: trimmed,
            remote_provider_id,
            auth_token,
            wire_key,
        })
    }

    fn effective_wire_key(&self) -> &str {
        self.wire_key.as_deref().unwrap_or(&self.auth_token)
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

fn map_status(status: StatusCode, base_url: &str, context: &str) -> ProviderError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            ProviderError::Auth(format!("remote peer ({base_url}) rejected token ({status})"))
        }
        StatusCode::NOT_FOUND => ProviderError::NotFound(context.to_owned()),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
            ProviderError::RateLimited {
                retry_after_ms: Some(1_000),
                message: format!("remote peer ({base_url}) busy ({status})"),
            }
        }
        other => ProviderError::Network(format!("remote peer ({base_url}) error {other} on {context}")),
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
        let wire_body = seal_peer_transport_blob(self.effective_wire_key(), shard_name, &buf)?;
        let url = self.blob_url(shard_name);
        let req = self
            .client
            .put(&url)
            .header(AUTHORIZATION, self.bearer())
            .header(PEER_BLOB_ENC_HEADER, "1")
            .header(CONTENT_LENGTH, wire_body.len() as u64)
            .body(Bytes::from(wire_body))
            .send();

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = req => res.map_err(|e| ProviderError::Network(format!("remote peer ({}) unreachable: {e}", self.base_url)))?,
        };

        if !resp.status().is_success() {
            return Err(map_status(resp.status(), &self.base_url, shard_name));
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
        let allow_enc = range.is_none();
        if range.is_some()
            && !self.base_url.starts_with("https://")
            && !crate::tls::is_loopback_endpoint_url(&self.base_url)
        {
            return Err(ProviderError::InvalidConfig(
                "remote peer Range reads require https:// transport encryption".into(),
            ));
        }
        if let Some(r) = range {
            if r.end > r.start {
                builder = builder.header(RANGE, format!("bytes={}-{}", r.start, r.end - 1));
            }
        } else {
            builder = builder.header(PEER_BLOB_ACCEPT_ENC_HEADER, "1");
        }

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = builder.send() => res.map_err(|e| ProviderError::Network(format!("remote peer ({}) unreachable: {e}", self.base_url)))?,
        };

        if !resp.status().is_success() {
            return Err(map_status(resp.status(), &self.base_url, provider_file_id));
        }

        let is_encrypted = allow_enc
            && resp
                .headers()
                .get(PEER_BLOB_ENC_HEADER)
                .and_then(|v| v.to_str().ok())
                == Some("1");

        if is_encrypted {
            let sealed = resp
                .bytes()
                .await
                .map_err(|e| ProviderError::Network(e.to_string()))?;
            let plain = open_peer_transport_blob(self.effective_wire_key(), provider_file_id, &sealed)?;
            return Ok(crate::bytes_to_stream(
                Bytes::from(plain),
                crate::DEFAULT_STREAM_FRAME_BYTES,
            ));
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
            .map_err(|e| ProviderError::Network(format!("remote peer ({}) unreachable: {e}", self.base_url)))?;
        if resp.status().is_success() || resp.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(map_status(resp.status(), &self.base_url, provider_file_id))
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
            .map_err(|e| ProviderError::Network(format!("remote peer ({}) offline: {e}", self.base_url)))?;
        let latency_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
        if resp.status().is_success() {
            Ok(HealthReport {
                healthy: true,
                latency_ms,
                detail: Some(format!(
                    "remote peer #{} at {}",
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
