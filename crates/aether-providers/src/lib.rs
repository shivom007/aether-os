//! # aether-providers
//!
//! Async streaming cloud storage provider abstraction, concrete adapters
//! (`S3`/`R2`/`B2`, `Google Drive v3`, `Dropbox v2`, `Local/NAS`), OAuth2 PKCE
//! loopback flow, and EWMA latency + concurrency resilience (architecture §7).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod dropbox;
pub mod gdrive;
pub mod iroh_transport;
pub mod local;
pub mod oauth;
pub mod remote_peer;
pub mod resilience;
pub mod s3;
pub mod tls;

use std::ops::Range;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub use dropbox::DropboxProvider;
pub use gdrive::GoogleDriveProvider;
pub use iroh_transport::{
    clear_global_iroh_endpoint, clear_https_unreachable, global_iroh_endpoint, iroh_http_request,
    mark_https_unreachable_prefer_iroh, parse_iroh_url, set_global_iroh_endpoint,
    should_prefer_iroh_over_https, IrohBiStream, IrohPeerEndpoint, AETHER_IROH_ALPN,
};
pub use local::{validate_shard_name, LocalFsProvider};
pub use oauth::{
    builtin_oauth_credentials, exchange_oauth_code, has_builtin_oauth_credentials,
    resolve_oauth_client_credentials, start_pkce_loopback, OAuthFlowHandle, OAuthProviderKind,
    PkceChallenge,
};
pub use remote_peer::{
    open_peer_transport_blob, seal_peer_transport_blob, RemotePeerProvider,
    PEER_BLOB_ACCEPT_ENC_HEADER, PEER_BLOB_ENC_HEADER,
};
pub use resilience::ManagedProvider;
pub use s3::S3Provider;
pub use tls::{
    build_peer_http_client, build_pinned_tls_client_config, is_loopback_endpoint_url,
    validate_endpoint_url, PeerTlsIdentity,
};

/// Streaming payload of shard byte chunks.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, ProviderError>> + Send>>;

/// Default frame size when chunking in-memory shards into a [`ByteStream`].
pub const DEFAULT_STREAM_FRAME_BYTES: usize = 256 * 1024;

/// Errors returned by storage providers.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// Missing or invalid provider credentials/configuration.
    #[error("invalid provider config: {0}")]
    InvalidConfig(String),
    /// Authentication or token refresh failed.
    #[error("authentication failed: {0}")]
    Auth(String),
    /// Provider rate-limited the request (`429` / `503 SlowDown`).
    #[error("rate limited (retry after {retry_after_ms:?} ms): {message}")]
    RateLimited {
        /// Optional server-supplied retry delay.
        retry_after_ms: Option<u64>,
        /// Details.
        message: String,
    },
    /// Remote shard object does not exist.
    #[error("object not found: {0}")]
    NotFound(String),
    /// Operation cancelled via [`CancellationToken`].
    #[error("cancelled")]
    Cancelled,
    /// Circuit breaker is open due to recent provider failures.
    #[error("provider circuit breaker open")]
    CircuitOpen,
    /// Network or HTTP transport failure.
    #[error("network error: {0}")]
    Network(String),
    /// Local filesystem I/O failure.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl ProviderError {
    /// Whether this error is transient and eligible for exponential backoff retry.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::RateLimited { .. } | Self::Network(_))
    }
}

/// Per-provider chunking and concurrency strategy (mirrors `provider-strategy.ts`).
#[derive(Debug, Clone, Copy)]
pub struct ProviderStrategy {
    /// Preferred enterprise chunk size in bytes.
    pub enterprise_chunk_size: u64,
    /// Maximum concurrent shard streams allowed to this provider.
    pub max_concurrency: usize,
    /// Whether the provider uses resumable/chunked upload sessions.
    pub use_resumable: bool,
    /// Whether retries use aggressive exponential backoff (`true`) vs minimal jitter (`false`).
    pub exponential_backoff: bool,
}

/// Default strategy profile per [`ProviderKind`].
pub fn default_strategy_for(kind: ProviderKind) -> ProviderStrategy {
    match kind {
        ProviderKind::Gdrive => ProviderStrategy {
            enterprise_chunk_size: 64 * 1024 * 1024,
            max_concurrency: 2,
            use_resumable: true,
            exponential_backoff: true,
        },
        ProviderKind::Dropbox => ProviderStrategy {
            enterprise_chunk_size: 32 * 1024 * 1024,
            max_concurrency: 4,
            use_resumable: true,
            exponential_backoff: true,
        },
        ProviderKind::S3 | ProviderKind::R2 | ProviderKind::B2 | ProviderKind::Azure => {
            ProviderStrategy {
                enterprise_chunk_size: 16 * 1024 * 1024,
                max_concurrency: 10,
                use_resumable: false,
                exponential_backoff: false,
            }
        }
        ProviderKind::Local => ProviderStrategy {
            enterprise_chunk_size: 16 * 1024 * 1024,
            max_concurrency: 16,
            use_resumable: false,
            exponential_backoff: false,
        },
        ProviderKind::Peer => ProviderStrategy {
            enterprise_chunk_size: 16 * 1024 * 1024,
            max_concurrency: 8,
            use_resumable: false,
            exponential_backoff: false,
        },
    }
}

/// Metadata returned upon successful shard upload.
#[derive(Debug, Clone)]
pub struct UploadReceipt {
    /// Provider-assigned object key or file ID.
    pub provider_file_id: String,
    /// Total bytes streamed.
    pub bytes_written: u64,
}

/// Authenticated health probe result.
#[derive(Debug, Clone)]
pub struct HealthReport {
    /// Whether the provider responded cleanly to an authenticated probe.
    pub healthy: bool,
    /// Measured probe latency in milliseconds.
    pub latency_ms: u32,
    /// Optional diagnostic note.
    pub detail: Option<String>,
}

/// Hook invoked when an OAuth provider refreshes its token pair so `aether-store`
/// can persist the updated encrypted credentials immediately.
#[async_trait]
pub trait TokenPersistHook: Send + Sync {
    /// Persist the updated serialized [`ProviderConfig`] JSON.
    async fn persist_config_json(&self, config_json: Vec<u8>) -> Result<(), ProviderError>;
}

/// Core streaming storage provider trait (architecture §7.1).
#[async_trait]
pub trait StorageProvider: Send + Sync {
    /// Provider family.
    fn kind(&self) -> ProviderKind;

    /// Concurrency and chunking strategy.
    fn strategy(&self) -> ProviderStrategy {
        default_strategy_for(self.kind())
    }

    /// Stream shard bytes directly to the provider without buffering the full shard.
    async fn upload_shard(
        &self,
        shard_name: &str,
        content_len: u64,
        stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError>;

    /// Stream shard bytes from the provider, optionally restricted to `range`.
    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError>;

    /// Delete a shard object from the provider.
    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError>;

    /// Authenticated API health & latency probe.
    async fn check_health(&self) -> Result<HealthReport, ProviderError>;
}

/// Serializable configuration union stored encrypted in `user_providers.encrypted_config`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderConfig {
    /// Local / NAS filesystem directory adapter.
    Local {
        /// Root directory where shards are stored.
        root_dir: PathBuf,
    },
    /// S3-compatible object storage (AWS S3, Cloudflare R2, Backblaze B2, MinIO).
    S3 {
        /// Optional custom endpoint URL (required for R2/B2/MinIO).
        endpoint_url: Option<String>,
        /// AWS region (e.g. `us-east-1` or `auto`).
        region: String,
        /// Target bucket name.
        bucket: String,
        /// Access key ID.
        access_key: String,
        /// Secret access key.
        secret_key: String,
        /// Allow plain HTTP endpoints (local MinIO development).
        #[serde(default)]
        allow_http: bool,
        /// Optional provider flavor (`s3`, `r2`, `b2`).
        #[serde(default = "default_s3_kind")]
        kind: ProviderKind,
    },
    /// Google Drive v3 OAuth2 configuration.
    GoogleDrive {
        /// OAuth client id.
        client_id: String,
        /// Optional OAuth client secret.
        client_secret: Option<String>,
        /// Current access token.
        access_token: String,
        /// Refresh token.
        refresh_token: String,
        /// RFC 3339 token expiry timestamp.
        expiry: Option<String>,
    },
    /// Dropbox v2 OAuth2 configuration.
    Dropbox {
        /// OAuth app key / client id.
        client_id: String,
        /// Optional OAuth app secret.
        client_secret: Option<String>,
        /// Current access token.
        access_token: String,
        /// Refresh token.
        refresh_token: String,
        /// RFC 3339 token expiry timestamp.
        expiry: Option<String>,
    },
    /// Paired desktop/Tailscale/iroh peer storage adapter.
    RemotePeer {
        /// Base URL of the paired peer (e.g. `https://100.x.y.z:17443` or `iroh://<node_id>`).
        base_url: String,
        /// Local provider row id on the paired peer.
        remote_provider_id: i64,
        /// Paired device bearer token.
        auth_token: String,
        /// Pinned SHA-256 fingerprint (base64url) of the peer TLS certificate.
        #[serde(default)]
        cert_sha256: Option<String>,
        /// Dedicated transport encryption key separate from `auth_token`.
        #[serde(default)]
        wire_key_b64: Option<String>,
        /// Persistent `iroh` node id (`EndpointId`) for QUIC P2P traversal without Tailscale.
        #[serde(default)]
        iroh_node_id: Option<String>,
        /// Optional home relay URL hint for faster `iroh` NAT traversal.
        #[serde(default)]
        iroh_relay_url: Option<String>,
    },
}

fn default_s3_kind() -> ProviderKind {
    ProviderKind::S3
}

/// Build a concrete [`StorageProvider`] from a decrypted [`ProviderConfig`].
pub fn build_provider(
    config: ProviderConfig,
    persist_hook: Option<Arc<dyn TokenPersistHook>>,
) -> Result<Arc<dyn StorageProvider>, ProviderError> {
    match config {
        ProviderConfig::Local { root_dir } => Ok(Arc::new(LocalFsProvider::new(root_dir))),
        ProviderConfig::S3 {
            endpoint_url,
            region,
            bucket,
            access_key,
            secret_key,
            allow_http,
            kind,
        } => Ok(Arc::new(S3Provider::new(
            kind,
            endpoint_url,
            region,
            bucket,
            access_key,
            secret_key,
            allow_http,
        )?)),
        ProviderConfig::GoogleDrive {
            client_id,
            client_secret,
            access_token,
            refresh_token,
            expiry,
        } => Ok(Arc::new(GoogleDriveProvider::new(
            client_id,
            client_secret,
            access_token,
            refresh_token,
            expiry,
            persist_hook,
        ))),
        ProviderConfig::Dropbox {
            client_id,
            client_secret,
            access_token,
            refresh_token,
            expiry,
        } => Ok(Arc::new(DropboxProvider::new(
            client_id,
            client_secret,
            access_token,
            refresh_token,
            expiry,
            persist_hook,
        ))),
        ProviderConfig::RemotePeer {
            base_url,
            remote_provider_id,
            auth_token,
            cert_sha256,
            wire_key_b64,
            iroh_node_id,
            iroh_relay_url,
        } => Ok(Arc::new(RemotePeerProvider::new_with_iroh(
            base_url,
            remote_provider_id,
            auth_token,
            cert_sha256,
            wire_key_b64,
            iroh_node_id,
            iroh_relay_url,
        )?)),
    }
}

/// Convert an owned [`Bytes`] buffer into a framed [`ByteStream`].
pub fn bytes_to_stream(data: Bytes, frame_size: usize) -> ByteStream {
    let step = frame_size.max(1);
    let mut offset = 0usize;
    let stream = futures::stream::poll_fn(move |_| {
        if offset >= data.len() {
            return std::task::Poll::Ready(None);
        }
        let end = (offset + step).min(data.len());
        let slice = data.slice(offset..end);
        offset = end;
        std::task::Poll::Ready(Some(Ok(slice)))
    });
    Box::pin(stream)
}

/// Collect a [`ByteStream`] into [`Bytes`] while honoring cancellation.
pub async fn collect_stream(
    mut stream: ByteStream,
    cancel: &CancellationToken,
) -> Result<Bytes, ProviderError> {
    let mut buf = Vec::new();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            next = stream.next() => {
                match next {
                    Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                    Some(Err(e)) => return Err(e),
                    None => return Ok(Bytes::from(buf)),
                }
            }
        }
    }
}
