//! Embedded `iroh` QUIC P2P transport (hole punching + encrypted relay fallback)
//! tunneling standard HTTP/1.1 peer requests over authenticated QUIC bi-streams.

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::HOST;
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{presets, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::ProviderError;

/// ALPN identifier negotiated for Aether-OS HTTP-over-QUIC peer streams.
pub const AETHER_IROH_ALPN: &[u8] = b"aether-os/peer/1";
const IROH_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const IROH_HTTP_TIMEOUT: Duration = Duration::from_secs(120);
const HTTPS_UNREACHABLE_COOLDOWN: Duration = Duration::from_secs(60);
const HTTPS_COOLDOWN_MAX_ENTRIES: usize = 64;

static GLOBAL_IROH_ENDPOINT: OnceLock<RwLock<Option<Arc<IrohPeerEndpoint>>>> = OnceLock::new();
static HTTPS_PREFER_IROH_CACHE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

fn https_cooldown_cache() -> &'static Mutex<HashMap<String, Instant>> {
    HTTPS_PREFER_IROH_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_peer_cache_key(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_owned()
}

/// Returns `true` if `base_url` recently failed HTTPS and should dial `iroh` first for 60s.
pub fn should_prefer_iroh_over_https(base_url: &str) -> bool {
    let key = normalize_peer_cache_key(base_url);
    if key.is_empty() || key.starts_with("iroh://") {
        return false;
    }
    let Ok(mut guard) = https_cooldown_cache().lock() else {
        return false;
    };
    let now = Instant::now();
    match guard.get(&key).copied() {
        Some(expires_at) if expires_at > now => true,
        Some(_) => {
            guard.remove(&key);
            false
        }
        None => false,
    }
}

/// Record that `base_url` failed HTTPS transport so subsequent requests try `iroh` first for 60s.
pub fn mark_https_unreachable_prefer_iroh(base_url: &str) {
    let key = normalize_peer_cache_key(base_url);
    if key.is_empty() || key.starts_with("iroh://") {
        return;
    }
    let Ok(mut guard) = https_cooldown_cache().lock() else {
        return;
    };
    let now = Instant::now();
    if guard.len() >= HTTPS_COOLDOWN_MAX_ENTRIES && !guard.contains_key(&key) {
        guard.retain(|_, exp| *exp > now);
        if guard.len() >= HTTPS_COOLDOWN_MAX_ENTRIES {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, exp)| *exp)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }
    }
    guard.insert(key, now + HTTPS_UNREACHABLE_COOLDOWN);
}

/// Clear any HTTPS-unreachable cooldown entry after a successful HTTPS response from `base_url`.
pub fn clear_https_unreachable(base_url: &str) {
    let key = normalize_peer_cache_key(base_url);
    if key.is_empty() {
        return;
    }
    if let Ok(mut guard) = https_cooldown_cache().lock() {
        guard.remove(&key);
    }
}

fn global_slot() -> &'static RwLock<Option<Arc<IrohPeerEndpoint>>> {
    GLOBAL_IROH_ENDPOINT.get_or_init(|| RwLock::new(None))
}

/// Register the active node's [`IrohPeerEndpoint`] for reuse by outbound `RemotePeerProvider`s.
pub fn set_global_iroh_endpoint(endpoint: Arc<IrohPeerEndpoint>) {
    if let Ok(mut guard) = global_slot().write() {
        *guard = Some(endpoint);
    }
}

/// Clear the process-wide [`IrohPeerEndpoint`] reference (typically on shutdown).
pub fn clear_global_iroh_endpoint() {
    if let Ok(mut guard) = global_slot().write() {
        *guard = None;
    }
}

/// Snapshot the process-wide active [`IrohPeerEndpoint`], if initialized.
pub fn global_iroh_endpoint() -> Option<Arc<IrohPeerEndpoint>> {
    global_slot().read().ok().and_then(|g| g.clone())
}

/// Managed `iroh::Endpoint` bound to this device's persistent 32-byte Ed25519 identity.
#[derive(Clone, Debug)]
pub struct IrohPeerEndpoint {
    endpoint: Endpoint,
    memory_lookup: MemoryLookup,
}

impl IrohPeerEndpoint {
    /// Bind an internet-routable P2P `iroh::Endpoint` using n0 relay + DNS address lookup + hole punching.
    pub async fn bind(secret_key_bytes: [u8; 32]) -> Result<Self, ProviderError> {
        let key = SecretKey::from_bytes(&secret_key_bytes);
        let memory_lookup = MemoryLookup::new();
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(key)
            .address_lookup(memory_lookup.clone())
            .alpns(vec![AETHER_IROH_ALPN.to_vec()])
            .bind()
            .await
            .map_err(|e| ProviderError::Network(format!("iroh endpoint bind failed: {e}")))?;
        Ok(Self {
            endpoint,
            memory_lookup,
        })
    }

    /// Bind an offline/local-only `iroh::Endpoint` (relays disabled; intended for deterministic tests).
    pub async fn bind_local(secret_key_bytes: [u8; 32]) -> Result<Self, ProviderError> {
        let key = SecretKey::from_bytes(&secret_key_bytes);
        let memory_lookup = MemoryLookup::new();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key)
            .relay_mode(RelayMode::Disabled)
            .address_lookup(memory_lookup.clone())
            .alpns(vec![AETHER_IROH_ALPN.to_vec()])
            .bind()
            .await
            .map_err(|e| ProviderError::Network(format!("iroh local endpoint bind failed: {e}")))?;
        Ok(Self {
            endpoint,
            memory_lookup,
        })
    }

    /// Cache direct/relay addressing information for a peer node ID in memory.
    pub fn add_peer_addr(&self, addr: EndpointAddr) {
        self.memory_lookup.add_endpoint_info(addr);
    }

    /// Canonical string representation of this device's [`EndpointId`] (Ed25519 public key).
    pub fn node_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    /// Current home relay URL if connected/selected by `iroh`.
    pub fn relay_url(&self) -> Option<String> {
        self.endpoint
            .addr()
            .relay_urls()
            .next()
            .map(ToString::to_string)
    }

    /// Current snapshot of this endpoint's [`EndpointAddr`].
    pub fn addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Underlying `iroh::Endpoint`.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Gracefully close the underlying QUIC endpoint.
    pub async fn close(&self) {
        self.endpoint.close().await;
    }
}

/// Bidirectional Tokio `AsyncRead + AsyncWrite` stream backed by an `iroh` QUIC `(SendStream, RecvStream)`.
pub struct IrohBiStream {
    send: SendStream,
    recv: RecvStream,
}

impl IrohBiStream {
    /// Wrap an `iroh` bi-stream pair for Hyper / Tokio stream adapters.
    pub fn new(send: SendStream, recv: RecvStream) -> Self {
        Self { send, recv }
    }
}

impl AsyncRead for IrohBiStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}

impl AsyncWrite for IrohBiStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.send)
            .poll_write(cx, buf)
            .map_err(io::Error::other)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_shutdown(cx)
    }
}

/// Extract an `EndpointId` string if `raw_url` uses the `iroh://<node_id>` scheme.
pub fn parse_iroh_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let rest = trimmed.strip_prefix("iroh://")?;
    let candidate = rest.split(['/', '?', '#']).next()?.trim();
    if candidate.is_empty() || EndpointId::from_str(candidate).is_err() {
        return None;
    }
    Some(candidate.to_owned())
}

/// Parse an `iroh` node id string and optional relay URL into an [`EndpointAddr`].
pub fn build_endpoint_addr(
    target_node_id: &str,
    relay_url: Option<&str>,
) -> Result<EndpointAddr, ProviderError> {
    let id = EndpointId::from_str(target_node_id.trim())
        .map_err(|e| ProviderError::InvalidConfig(format!("invalid iroh node_id: {e}")))?;
    let mut addr = EndpointAddr::new(id);
    if let Some(raw_relay) = relay_url.map(str::trim).filter(|s| !s.is_empty()) {
        let relay = RelayUrl::from_str(raw_relay)
            .map_err(|e| ProviderError::InvalidConfig(format!("invalid iroh relay URL: {e}")))?;
        addr = addr.with_relay_url(relay);
    }
    Ok(addr)
}

/// Execute a single HTTP/1.1 request over an `iroh` QUIC connection to `(target_node_id, relay_url)`.
pub async fn iroh_http_request(
    endpoint: &Endpoint,
    target_node_id: &str,
    relay_url: Option<&str>,
    req: http::Request<Bytes>,
) -> Result<http::Response<Bytes>, ProviderError> {
    let addr = build_endpoint_addr(target_node_id, relay_url)?;
    iroh_http_request_addr(endpoint, addr, req).await
}

/// Execute a single HTTP/1.1 request over an `iroh` QUIC connection using a resolved [`EndpointAddr`].
pub async fn iroh_http_request_addr(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    req: http::Request<Bytes>,
) -> Result<http::Response<Bytes>, ProviderError> {
    let target_label = addr.id.to_string();
    let conn = tokio::time::timeout(IROH_CONNECT_TIMEOUT, endpoint.connect(addr, AETHER_IROH_ALPN))
        .await
        .map_err(|_| ProviderError::Network(format!("iroh connect to {target_label} timed out")))?
        .map_err(|e| ProviderError::Network(format!("iroh connect to {target_label} failed: {e}")))?;

    let (send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| ProviderError::Network(format!("iroh open_bi failed: {e}")))?;
    let io = TokioIo::new(IrohBiStream::new(send, recv));

    let (mut sender, conn_driver) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| ProviderError::Network(format!("iroh http1 handshake failed: {e}")))?;

    tokio::spawn(async move {
        let _ = conn_driver.await;
    });

    let (mut parts, body_bytes) = req.into_parts();
    if !parts.headers.contains_key(HOST) {
        if let Ok(val) = http::HeaderValue::from_str(&target_label) {
            parts.headers.insert(HOST, val);
        }
    }
    let hyper_req = http::Request::from_parts(parts, Full::new(body_bytes));

    let resp = tokio::time::timeout(IROH_HTTP_TIMEOUT, sender.send_request(hyper_req))
        .await
        .map_err(|_| ProviderError::Network(format!("iroh HTTP request to {target_label} timed out")))?
        .map_err(|e| ProviderError::Network(format!("iroh HTTP request failed: {e}")))?;

    let (resp_parts, resp_body) = resp.into_parts();
    let collected = resp_body
        .collect()
        .await
        .map_err(|e| ProviderError::Network(format!("iroh response body failed: {e}")))?;
    Ok(http::Response::from_parts(resp_parts, collected.to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_unreachable_cooldown_marks_and_clears() {
        let url = "https://100.64.99.42:17444/";
        clear_https_unreachable(url);
        assert!(!should_prefer_iroh_over_https(url));
        mark_https_unreachable_prefer_iroh("https://100.64.99.42:17444");
        assert!(should_prefer_iroh_over_https(url));
        clear_https_unreachable("https://100.64.99.42:17444");
        assert!(!should_prefer_iroh_over_https(url));
    }
}
