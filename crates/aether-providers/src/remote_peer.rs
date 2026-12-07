//! Remote peer storage provider bridging shards over Tailscale / LAN HTTP or
//! embedded `iroh` QUIC P2P to a paired `aether-desktop` or Android peer.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use hkdf::Hkdf;
use http::header::{AUTHORIZATION, CONTENT_LENGTH, RANGE};
use http::{HeaderValue, Method, StatusCode};
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::iroh_transport::{
    clear_https_unreachable, global_iroh_endpoint, iroh_http_request,
    mark_https_unreachable_prefer_iroh, parse_iroh_url, should_prefer_iroh_over_https,
    IrohPeerEndpoint,
};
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

/// Encrypt a shard payload for peer transport (`[12B nonce || CT || 16B tag]`).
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

/// Decrypt a peer transport blob sealed by [`seal_peer_transport_blob`].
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

/// Authenticated HTTPS/`iroh` storage provider backed by a paired Desktop or Android peer.
#[derive(Debug, Clone)]
pub struct RemotePeerProvider {
    client: reqwest::Client,
    base_url: String,
    remote_provider_id: i64,
    auth_token: String,
    wire_key: Option<String>,
    iroh_node_id: Option<String>,
    iroh_relay_url: Option<String>,
    iroh_endpoint: Option<Arc<IrohPeerEndpoint>>,
}

impl RemotePeerProvider {
    /// Construct a remote peer storage provider without optional pin/wire key overrides.
    pub fn new(
        base_url: String,
        remote_provider_id: i64,
        auth_token: String,
    ) -> Result<Self, ProviderError> {
        Self::new_with_iroh(base_url, remote_provider_id, auth_token, None, None, None, None)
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
        Self::new_with_iroh(
            base_url,
            remote_provider_id,
            auth_token,
            cert_sha256,
            wire_key_b64,
            None,
            None,
        )
    }

    /// Construct a remote peer storage provider supporting both pinned HTTPS and `iroh` QUIC P2P.
    pub fn new_with_iroh(
        base_url: String,
        remote_provider_id: i64,
        auth_token: String,
        cert_sha256: Option<String>,
        wire_key_b64: Option<String>,
        iroh_node_id: Option<String>,
        iroh_relay_url: Option<String>,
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
        let parsed_iroh = parse_iroh_url(&trimmed);
        let node_id = iroh_node_id
            .filter(|s| !s.trim().is_empty())
            .or(parsed_iroh);
        let relay = iroh_relay_url.filter(|s| !s.trim().is_empty());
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
            iroh_node_id: node_id,
            iroh_relay_url: relay,
            iroh_endpoint: None,
        })
    }

    /// Override the `iroh` endpoint used for outbound P2P calls (useful in tests).
    pub fn with_iroh_endpoint(mut self, endpoint: Arc<IrohPeerEndpoint>) -> Self {
        self.iroh_endpoint = Some(endpoint);
        self
    }

    fn effective_wire_key(&self) -> &str {
        self.wire_key.as_deref().unwrap_or(&self.auth_token)
    }

    fn blob_path(&self, shard_name: &str) -> String {
        let encoded = urlencoding::encode(shard_name);
        format!("/peer/blobs/{}/{}", self.remote_provider_id, encoded)
    }

    fn full_url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.auth_token)
    }

    fn effective_iroh_endpoint(&self) -> Option<Arc<IrohPeerEndpoint>> {
        self.iroh_endpoint.clone().or_else(global_iroh_endpoint)
    }

    async fn send_via_iroh(
        &self,
        method: Method,
        path: &str,
        range_header: Option<&str>,
        accept_enc: bool,
        put_enc_body: Option<Bytes>,
    ) -> Result<http::Response<Bytes>, ProviderError> {
        let target = self.iroh_node_id.as_deref().ok_or_else(|| {
            ProviderError::Network(format!("peer {} has no iroh node_id", self.base_url))
        })?;
        let ep = self.effective_iroh_endpoint().ok_or_else(|| {
            ProviderError::Network("embedded iroh endpoint is not initialized".into())
        })?;
        let mut builder = http::Request::builder()
            .method(method)
            .uri(path)
            .header(AUTHORIZATION, self.bearer());
        if let Some(r) = range_header {
            builder = builder.header(RANGE, r);
        }
        if accept_enc {
            builder = builder.header(PEER_BLOB_ACCEPT_ENC_HEADER, "1");
        }
        let body = if let Some(bytes) = put_enc_body {
            builder = builder
                .header(PEER_BLOB_ENC_HEADER, "1")
                .header(CONTENT_LENGTH, bytes.len());
            bytes
        } else {
            Bytes::new()
        };
        let req = builder
            .body(body)
            .map_err(|e| ProviderError::InvalidConfig(format!("invalid peer request: {e}")))?;
        iroh_http_request(ep.endpoint(), target, self.iroh_relay_url.as_deref(), req).await
    }

    async fn send_peer_http(
        &self,
        method: Method,
        path: &str,
        range_header: Option<&str>,
        accept_enc: bool,
        put_enc_body: Option<Bytes>,
        http_timeout: Option<Duration>,
    ) -> Result<http::Response<Bytes>, ProviderError> {
        if self.base_url.starts_with("iroh://") {
            return self
                .send_via_iroh(method, path, range_header, accept_enc, put_enc_body)
                .await;
        }

        if self.iroh_node_id.is_some()
            && self.effective_iroh_endpoint().is_some()
            && should_prefer_iroh_over_https(&self.base_url)
        {
            if let Ok(iroh_resp) = self
                .send_via_iroh(
                    method.clone(),
                    path,
                    range_header,
                    accept_enc,
                    put_enc_body.clone(),
                )
                .await
            {
                return Ok(iroh_resp);
            }
        }

        let url = self.full_url(path);
        let reqwest_method = match method {
            Method::GET => reqwest::Method::GET,
            Method::PUT => reqwest::Method::PUT,
            Method::DELETE => reqwest::Method::DELETE,
            Method::POST => reqwest::Method::POST,
            _ => reqwest::Method::GET,
        };
        let mut rb = self
            .client
            .request(reqwest_method, &url)
            .header(AUTHORIZATION, self.bearer());
        if let Some(t) = http_timeout {
            rb = rb.timeout(t);
        }
        if let Some(r) = range_header {
            rb = rb.header(RANGE, r);
        }
        if accept_enc {
            rb = rb.header(PEER_BLOB_ACCEPT_ENC_HEADER, "1");
        }
        if let Some(ref bytes) = put_enc_body {
            rb = rb
                .header(PEER_BLOB_ENC_HEADER, "1")
                .header(CONTENT_LENGTH, bytes.len() as u64)
                .body(bytes.clone());
        }

        match rb.send().await {
            Ok(resp) => {
                clear_https_unreachable(&self.base_url);
                let status = resp.status();
                let mut out_builder = http::Response::builder().status(status);
                if let Some(val) = resp.headers().get(PEER_BLOB_ENC_HEADER) {
                    if let Ok(s) = val.to_str() {
                        if let Ok(hv) = HeaderValue::from_str(s) {
                            out_builder = out_builder.header(PEER_BLOB_ENC_HEADER, hv);
                        }
                    }
                }
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| ProviderError::Network(e.to_string()))?;
                out_builder
                    .body(bytes)
                    .map_err(|e| ProviderError::Network(e.to_string()))
            }
            Err(http_err) => {
                if self.iroh_node_id.is_some() && self.effective_iroh_endpoint().is_some() {
                    match self
                        .send_via_iroh(method, path, range_header, accept_enc, put_enc_body)
                        .await
                    {
                        Ok(iroh_resp) => {
                            mark_https_unreachable_prefer_iroh(&self.base_url);
                            return Ok(iroh_resp);
                        }
                        Err(iroh_err) => {
                            return Err(ProviderError::Network(format!(
                                "remote peer ({}) unreachable: {http_err}; iroh P2P fallback failed: {iroh_err}",
                                self.base_url
                            )));
                        }
                    }
                }
                Err(ProviderError::Network(format!(
                    "remote peer ({}) unreachable: {http_err}",
                    self.base_url
                )))
            }
        }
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
        let path = self.blob_path(shard_name);

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = self.send_peer_http(Method::PUT, &path, None, false, Some(Bytes::from(wire_body)), None) => res?,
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
        let is_iroh = self.base_url.starts_with("iroh://") || self.iroh_node_id.is_some();
        if range.is_some()
            && !self.base_url.starts_with("https://")
            && !is_iroh
            && !crate::tls::is_loopback_endpoint_url(&self.base_url)
        {
            return Err(ProviderError::InvalidConfig(
                "remote peer Range reads require https:// or iroh:// transport encryption".into(),
            ));
        }
        let allow_enc = range.is_none();
        let range_hdr = range
            .filter(|r| r.end > r.start)
            .map(|r| format!("bytes={}-{}", r.start, r.end - 1));
        let path = self.blob_path(provider_file_id);

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = self.send_peer_http(Method::GET, &path, range_hdr.as_deref(), allow_enc, None, None) => res?,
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

        let body = resp.into_body();
        if is_encrypted {
            let plain = open_peer_transport_blob(self.effective_wire_key(), provider_file_id, &body)?;
            return Ok(crate::bytes_to_stream(
                Bytes::from(plain),
                crate::DEFAULT_STREAM_FRAME_BYTES,
            ));
        }

        Ok(crate::bytes_to_stream(body, crate::DEFAULT_STREAM_FRAME_BYTES))
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        let path = self.blob_path(provider_file_id);
        let resp = self
            .send_peer_http(Method::DELETE, &path, None, false, None, None)
            .await?;
        if resp.status().is_success() || resp.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(map_status(resp.status(), &self.base_url, provider_file_id))
        }
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        let start = Instant::now();
        let resp = self
            .send_peer_http(
                Method::GET,
                "/peer/health",
                None,
                false,
                None,
                Some(Duration::from_secs(3)),
            )
            .await?;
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
