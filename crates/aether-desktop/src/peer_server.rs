//! Embedded Tailscale / LAN HTTP peer sync & shard blob server for `aether-desktop`.
//!
//! Exposes:
//! - `GET  /peer/health`                          — health & latency check
//! - `POST /peer/pair`                            — one-time 2-minute encrypted QR pairing exchange
//! - `POST /peer/sync`                            — authenticated two-way catalog + provider sync
//! - `GET/PUT/DELETE /peer/blobs/{id}/{shard}`    — authenticated streaming access (with Range) to Desktop Local providers

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use aether_domain::ProviderKind;
use aether_engine::AetherEngine;
use aether_providers::{
    is_loopback_endpoint_url, open_peer_transport_blob, seal_peer_transport_blob,
    set_global_iroh_endpoint, validate_endpoint_url, validate_shard_name, IrohPeerEndpoint,
    LocalFsProvider, ProviderConfig, ProviderError, StorageProvider, PEER_BLOB_ACCEPT_ENC_HEADER,
    PEER_BLOB_ENC_HEADER,
};
use aether_store::{CatalogSnapshot, PairedDeviceRecord, SyncPairedDeviceEntry};
use aether_sync::{
    generate_random_secret_b64url, hash_bearer_token, load_or_create_iroh_endpoint,
    load_or_create_node_tls_identity, open_json_bundle, seal_json_bundle, serve_iroh_router,
    serve_tls_router, verify_pairing_proof, DelegatedPairingResponse, PairRequest,
    PairResponseBundle, PairingPayload, PeerClient, PeerHealthResponse, PeerSyncRequest,
    PeerSyncResponse, SealedPairResponse, SyncedProviderPayload,
};
use aether_ui::{UiEvent, UiPairedDevice, UiPairingSession, UiPeerState, UiToastLevel};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::header::{ACCEPT_RANGES, AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use secrecy::zeroize::Zeroizing;

/// Default TCP port listened on by the embedded Tailscale/LAN peer server.
pub const DEFAULT_PEER_PORT: u16 = 17443;
const MAX_PEER_BODY_BYTES: usize = 128 * 1024 * 1024;

const PAIRING_TTL: Duration = Duration::from_secs(120);
const PAIRING_MAX_FAILURES: u32 = 5;
const PAIRING_LOCKOUT_DURATION: Duration = Duration::from_secs(60);
const LOCAL_FOCUS_HEADER: &str = "x-aether-focus";

#[derive(Clone)]
struct ActivePairing {
    pairing_id: String,
    secret: [u8; 32],
    pairing_uri: String,
    expires_at_instant: Instant,
    expires_at_rfc3339: String,
    desktop_name: String,
    origin_device_name: Option<String>,
}

#[derive(Clone)]
struct PeerServerState {
    engine: AetherEngine,
    inner: Arc<PeerServerInner>,
}

struct PeerServerInner {
    listen_addr: SocketAddr,
    focus_port: u16,
    cert_sha256: String,
    desktop_name: String,
    advertised_url: RwLock<String>,
    active_pairing: Mutex<Option<ActivePairing>>,
    pairing_failures: AtomicU32,
    pairing_lockout_until: Mutex<Option<Instant>>,
    delegated_pairing_enabled: AtomicBool,
    iroh_endpoint: Option<Arc<IrohPeerEndpoint>>,
    sync_notify: tokio::sync::broadcast::Sender<()>,
    focus_sink: Mutex<Option<(String, mpsc::UnboundedSender<UiEvent>)>>,
}

fn self_iroh_info(ep: Option<&Arc<IrohPeerEndpoint>>) -> Option<(String, Option<String>)> {
    ep.map(|e| (e.node_id(), e.relay_url()))
}

/// Handle controlling the embedded Tailscale / LAN / iroh P2P sync server.
#[derive(Clone)]
pub struct PeerServerHandle {
    engine: AetherEngine,
    inner: Arc<PeerServerInner>,
}

impl PeerServerHandle {
    /// Start the embedded peer sync server (TLS + pinned Ed25519 cert + iroh P2P QUIC)
    /// on `bind_addr`, alongside a dedicated loopback-only `127.0.0.1` listener for `/local/focus`.
    pub async fn start(
        engine: AetherEngine,
        bind_addr: SocketAddr,
        advertised_url_override: Option<String>,
        shutdown: CancellationToken,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let tls_identity = load_or_create_node_tls_identity(engine.store()).await?;
        let tls_cfg = tls_identity.server_config()?;
        let cert_sha256 = tls_identity.cert_sha256_b64.clone();

        let listener = match TcpListener::bind(bind_addr).await {
            Ok(l) => l,
            Err(e) if !bind_addr.ip().is_loopback() => {
                tracing::warn!(
                    %bind_addr,
                    error = %e,
                    "Requested peer bind address unavailable; falling back to loopback listener"
                );
                let lo_same_port = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), bind_addr.port());
                match TcpListener::bind(lo_same_port).await {
                    Ok(l) => l,
                    Err(_) => {
                        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?
                    }
                }
            }
            Err(e) => return Err(Box::new(e)),
        };
        let actual_addr = listener.local_addr()?;

        let focus_listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let focus_port = focus_listener.local_addr()?.port();

        let iroh_endpoint = match load_or_create_iroh_endpoint(engine.store()).await {
            Ok(ep) => {
                set_global_iroh_endpoint(Arc::clone(&ep));
                Some(ep)
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to bind embedded iroh P2P endpoint; continuing with TLS-only peer server");
                None
            }
        };

        let desktop_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Aether Desktop".to_owned());

        let initial_url = advertised_url_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                detect_default_peer_url_with_iroh(
                    actual_addr,
                    iroh_endpoint.as_ref().map(|e| e.node_id()).as_deref(),
                )
            });

        let (sync_notify, _) = tokio::sync::broadcast::channel(16);
        let inner = Arc::new(PeerServerInner {
            listen_addr: actual_addr,
            focus_port,
            cert_sha256,
            desktop_name,
            advertised_url: RwLock::new(initial_url),
            active_pairing: Mutex::new(None),
            pairing_failures: AtomicU32::new(0),
            pairing_lockout_until: Mutex::new(None),
            delegated_pairing_enabled: AtomicBool::new(false),
            iroh_endpoint: iroh_endpoint.clone(),
            sync_notify,
            focus_sink: Mutex::new(None),
        });

        let state = PeerServerState {
            engine: engine.clone(),
            inner: Arc::clone(&inner),
        };

        let peer_app = Router::new()
            .route("/peer/health", get(health_handler))
            .route("/peer/pair", post(pair_handler))
            .route("/peer/pairing-sessions", post(delegated_pairing_handler))
            .route("/peer/sync", post(sync_handler))
            .route(
                "/peer/blobs/{provider_id}/{shard_name}",
                get(get_blob_handler)
                    .put(put_blob_handler)
                    .delete(delete_blob_handler),
            )
            .layer(DefaultBodyLimit::max(MAX_PEER_BODY_BYTES))
            .with_state(state.clone());

        let focus_app = Router::new()
            .route("/local/focus", post(local_focus_handler))
            .with_state(state);

        let peer_shutdown = shutdown.clone();
        let tls_app = peer_app.clone();
        tokio::spawn(async move {
            serve_tls_router(listener, tls_cfg, tls_app, peer_shutdown).await;
        });

        if let Some(ep) = iroh_endpoint {
            let iroh_shutdown = shutdown.clone();
            tokio::spawn(async move {
                serve_iroh_router(Arc::clone(&ep), peer_app, iroh_shutdown).await;
                ep.close().await;
            });
        }

        tokio::spawn(async move {
            let server = axum::serve(focus_listener, focus_app).with_graceful_shutdown(async move {
                shutdown.cancelled().await;
            });
            if let Err(e) = server.await {
                tracing::warn!(error = %e, "Loopback focus server exited with error");
            }
        });

        Ok(Self { engine, inner })
    }

    /// Update the advertised Tailscale/LAN URL embedded into newly generated QR pairing codes.
    pub fn set_advertised_url(&self, url: String) {
        let normalized = url.trim().trim_end_matches('/').to_owned();
        if normalized.is_empty() {
            return;
        }
        if validate_endpoint_url(&normalized, !is_loopback_endpoint_url(&normalized)).is_err() {
            tracing::warn!(url = %normalized, "Rejected invalid advertised peer URL");
            return;
        }
        if let Ok(mut g) = self.inner.advertised_url.write() {
            *g = normalized;
        }
    }

    /// Enable or disable delegated pairing session generation by paired peers.
    pub fn set_delegated_pairing_enabled(&self, enabled: bool) {
        self.inner
            .delegated_pairing_enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// Whether paired peers are allowed to request delegated pairing QR sessions.
    pub fn delegated_pairing_enabled(&self) -> bool {
        self.inner.delegated_pairing_enabled.load(Ordering::Relaxed)
    }

    /// Current advertised base URL.
    pub fn advertised_url(&self) -> String {
        self.inner
            .advertised_url
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| format!("https://127.0.0.1:{}", self.inner.listen_addr.port()))
    }

    /// Base64url SHA-256 fingerprint of this node's pinned TLS certificate.
    #[allow(dead_code)]
    pub fn cert_sha256(&self) -> &str {
        &self.inner.cert_sha256
    }

    /// Embedded `iroh` P2P endpoint ID (`EndpointId`) when bound.
    #[allow(dead_code)]
    pub fn iroh_node_id(&self) -> Option<String> {
        self.inner.iroh_endpoint.as_ref().map(|e| e.node_id())
    }

    /// Embedded `iroh` home relay URL hint, if discovered.
    #[allow(dead_code)]
    pub fn iroh_relay_url(&self) -> Option<String> {
        self.inner
            .iroh_endpoint
            .as_ref()
            .and_then(|e| e.relay_url())
    }

    /// Embedded `iroh` P2P endpoint handle when bound.
    #[allow(dead_code)]
    pub fn iroh_endpoint(&self) -> Option<Arc<IrohPeerEndpoint>> {
        self.inner.iroh_endpoint.clone()
    }

    /// Current bound TCP port of the embedded TLS peer server.
    #[allow(dead_code)]
    pub fn listen_port(&self) -> u16 {
        self.inner.listen_addr.port()
    }

    /// Current bound TCP port of the loopback-only `/local/focus` listener.
    pub fn focus_port(&self) -> u16 {
        self.inner.focus_port
    }

    /// Attach the desktop UI focus channel and secret used by single-instance wakeup requests.
    pub fn enable_local_focus(&self, secret: String, evt_tx: mpsc::UnboundedSender<UiEvent>) {
        if let Ok(mut g) = self.inner.focus_sink.lock() {
            *g = Some((secret, evt_tx));
        }
    }

    /// Subscribe to notifications emitted whenever a mobile peer pairs or syncs.
    pub fn subscribe_sync_events(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.inner.sync_notify.subscribe()
    }

    /// Actively pull and merge catalog/provider updates from paired remote peers over TLS or `iroh` P2P.
    pub async fn sync_all_remote_peers(&self) -> Result<(usize, usize, usize), String> {
        let adv_url = self.advertised_url();
        let self_norm = adv_url.trim_end_matches('/');
        let self_iroh = self_iroh_info(self.inner.iroh_endpoint.as_ref());
        let self_iroh_id = self_iroh.as_ref().map(|(id, _)| id.as_str());

        let raw_providers = self
            .engine
            .store()
            .export_providers_with_sync_keys()
            .await
            .map_err(|e| e.to_string())?;

        struct RemotePeerEndpoint {
            base_url: String,
            auth_token: String,
            cert_sha256: Option<String>,
            wire_key_b64: Option<String>,
            iroh_node_id: Option<String>,
            iroh_relay_url: Option<String>,
        }

        let mut peer_endpoints: Vec<RemotePeerEndpoint> = Vec::new();
        for (_prov, _sync_key, cfg_json) in raw_providers {
            let Ok(ProviderConfig::RemotePeer {
                base_url,
                auth_token,
                cert_sha256,
                wire_key_b64,
                iroh_node_id,
                iroh_relay_url,
                ..
            }) = serde_json::from_slice::<ProviderConfig>(&cfg_json)
            else {
                continue;
            };
            let normalized = base_url.trim().trim_end_matches('/').to_owned();
            if normalized.is_empty()
                || normalized == self_norm
                || auth_token.trim().is_empty()
                || (self_iroh_id.is_some() && iroh_node_id.as_deref() == self_iroh_id)
            {
                continue;
            }
            if !peer_endpoints
                .iter()
                .any(|p| p.base_url == normalized || (p.iroh_node_id.is_some() && p.iroh_node_id == iroh_node_id))
            {
                peer_endpoints.push(RemotePeerEndpoint {
                    base_url: normalized,
                    auth_token,
                    cert_sha256,
                    wire_key_b64,
                    iroh_node_id,
                    iroh_relay_url,
                });
            }
        }

        if peer_endpoints.is_empty() {
            return Ok((0, 0, 0));
        }

        let mut peers_synced = 0usize;
        let mut volumes_upserted = 0usize;
        let mut files_upserted = 0usize;
        let mut last_err: Option<String> = None;

        for target in peer_endpoints {
            let mut client = match PeerClient::for_pinned(target.cert_sha256.as_deref()) {
                Ok(c) => c,
                Err(e) => {
                    last_err = Some(e.to_string());
                    continue;
                }
            };
            if let Some(ref ep) = self.inner.iroh_endpoint {
                client = client.with_iroh_endpoint(Arc::clone(ep));
            }
            let local_snapshot =
                export_desktop_catalog_snapshot(&self.engine, &self.inner.desktop_name).await?;
            let wire_key = target
                .wire_key_b64
                .as_deref()
                .unwrap_or(&target.auth_token);
            let desktop_providers = export_providers_for_peer_with_iroh(
                &self.engine,
                &adv_url,
                &target.auth_token,
                target.wire_key_b64.as_deref(),
                Some(&self.inner.cert_sha256),
                self_iroh
                    .as_ref()
                    .map(|(id, r)| (id.as_str(), r.as_deref())),
            )
            .await?;

            let fallback_iroh = target
                .iroh_node_id
                .as_deref()
                .map(|nid| (nid, target.iroh_relay_url.as_deref()));

            match client
                .sync_with_desktop_keys_with_iroh(
                    &target.base_url,
                    &target.auth_token,
                    wire_key,
                    local_snapshot,
                    &desktop_providers,
                    fallback_iroh,
                )
                .await
            {
                Ok((resp, remote_providers)) => {
                    apply_peer_providers_with_iroh(
                        &self.engine,
                        None,
                        &remote_providers,
                        &adv_url,
                        self_iroh_id,
                    )
                    .await?;
                    let stats = self
                        .engine
                        .store()
                        .merge_catalog_snapshot(&resp.catalog)
                        .await
                        .map_err(|e| e.to_string())?;
                    peers_synced += 1;
                    volumes_upserted += stats.volumes_upserted;
                    files_upserted += stats.files_upserted;
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            }
        }

        if peers_synced == 0 {
            if let Some(err) = last_err {
                return Err(err);
            }
        } else {
            let _ = self.inner.sync_notify.send(());
        }

        Ok((peers_synced, volumes_upserted, files_upserted))
    }

    /// Generate a fresh single-use 2-minute QR pairing session.
    pub fn generate_pairing_session(&self) -> Result<UiPairingSession, String> {
        generate_pairing_session_inner(&self.inner, None)
    }

    /// Cancel any active unused pairing session.
    pub fn cancel_pairing_session(&self) {
        if let Ok(mut g) = self.inner.active_pairing.lock() {
            *g = None;
        }
    }

    /// Snapshot current peer server status, active QR session, and paired mobile devices.
    pub async fn snapshot_ui_state(&self) -> UiPeerState {
        let active_pairing = self
            .inner
            .active_pairing
            .lock()
            .ok()
            .and_then(|mut g| {
                if let Some(ref s) = *g {
                    if Instant::now() > s.expires_at_instant {
                        *g = None;
                        return None;
                    }
                    return Some(UiPairingSession {
                        pairing_uri: s.pairing_uri.clone(),
                        expires_at: s.expires_at_rfc3339.clone(),
                    });
                }
                None
            });

        let self_id = desktop_self_device_id(&self.inner.desktop_name);
        let paired_devices = self
            .engine
            .store()
            .list_paired_devices()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.device_id != self_id)
            .map(|d| UiPairedDevice {
                device_id: d.device_id,
                device_name: d.device_name,
                last_seen_at: d.last_seen_at,
                revoked: d.revoked,
                paired_via: d.paired_via,
            })
            .collect();

        UiPeerState {
            listen_addr: self.inner.listen_addr.to_string(),
            advertised_url: self.advertised_url(),
            active_pairing,
            delegated_pairing_enabled: self.delegated_pairing_enabled(),
            paired_devices,
        }
    }
}

fn generate_pairing_session_inner(
    inner: &PeerServerInner,
    origin_device_name: Option<String>,
) -> Result<UiPairingSession, String> {
    let pairing_id = Uuid::new_v4().to_string();
    let secret_b64 = generate_random_secret_b64url();
    let url = inner
        .advertised_url
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| format!("https://127.0.0.1:{}", inner.listen_addr.port()));

    let (iroh_node_id, iroh_relay_url) = match inner.iroh_endpoint.as_ref() {
        Some(ep) => (Some(ep.node_id()), ep.relay_url()),
        None => (None, None),
    };
    let payload = PairingPayload {
        url,
        pairing_id: pairing_id.clone(),
        pairing_secret_b64: secret_b64.to_string(),
        desktop_name: inner.desktop_name.clone(),
        cert_sha256: Some(inner.cert_sha256.clone()),
        iroh_node_id,
        iroh_relay_url,
    };
    let secret = payload.secret_bytes().map_err(|e| e.to_string())?;
    let pairing_uri = payload.to_uri().map_err(|e| e.to_string())?;
    let expires_at_dt: DateTime<Utc> =
        Utc::now() + chrono::Duration::seconds(i64::try_from(PAIRING_TTL.as_secs()).unwrap_or(120));
    let expires_at_rfc3339 = expires_at_dt.to_rfc3339();

    let session = ActivePairing {
        pairing_id,
        secret: *secret,
        pairing_uri: pairing_uri.clone(),
        expires_at_instant: Instant::now() + PAIRING_TTL,
        expires_at_rfc3339: expires_at_rfc3339.clone(),
        desktop_name: inner.desktop_name.clone(),
        origin_device_name,
    };
    if let Ok(mut g) = inner.active_pairing.lock() {
        *g = Some(session);
    }
    Ok(UiPairingSession {
        pairing_uri,
        expires_at: expires_at_rfc3339,
    })
}

/// Detect the active Tailscale IPv4 address (`100.64.0.0/10`) using strictly
/// trusted OS-installed Tailscale executable paths (never searching CWD or relative names).
pub fn detect_tailscale_ipv4() -> Option<Ipv4Addr> {
    #[cfg(windows)]
    let candidates: &[&str] = &[
        r"C:\Program Files\Tailscale\tailscale.exe",
        r"C:\Program Files (x86)\Tailscale\tailscale.exe",
    ];
    #[cfg(not(windows))]
    let candidates: &[&str] = &["/usr/bin/tailscale", "/usr/local/bin/tailscale"];

    for bin in candidates {
        let bin_path = std::path::Path::new(bin);
        if !bin_path.is_file() {
            continue;
        }
        let mut cmd = std::process::Command::new(bin_path);
        cmd.args(["ip", "-4"]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
            if let Some(sys_dir) = aether_crypto::windows_system_directory() {
                cmd.current_dir(sys_dir);
            }
        }
        if let Ok(output) = cmd.output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if let Some(ip) = stdout
                    .lines()
                    .map(str::trim)
                    .find_map(|l| l.parse::<Ipv4Addr>().ok())
                {
                    return Some(ip);
                }
            }
        }
    }
    None
}

fn detect_default_peer_url_with_iroh(actual_addr: SocketAddr, iroh_node_id: Option<&str>) -> String {
    let port = actual_addr.port();
    if actual_addr.ip().is_loopback() {
        if let Some(nid) = iroh_node_id {
            return format!("iroh://{nid}");
        }
        return format!("https://127.0.0.1:{port}");
    }

    if let Some(ip) = detect_tailscale_ipv4() {
        return format!("https://{ip}:{port}");
    }

    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let IpAddr::V4(v4) = addr.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() {
                        return format!("https://{v4}:{port}");
                    }
                }
            }
        }
    }

    if let Some(nid) = iroh_node_id {
        return format!("iroh://{nid}");
    }

    format!("https://127.0.0.1:{port}")
}

fn api_err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, msg.into()).into_response()
}

async fn authenticate_bearer(
    headers: &HeaderMap,
    engine: &AetherEngine,
) -> Result<(PairedDeviceRecord, String, Option<Zeroizing<String>>), Response> {
    let auth = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "missing bearer token"))?;

    let token_hash = hash_bearer_token(auth);
    let (device, transport_key) = engine
        .store()
        .verify_paired_device_token_with_key(&token_hash)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "invalid or revoked device token"))?;

    Ok((device, auth.to_owned(), transport_key))
}

fn desktop_self_device_id(desktop_name: &str) -> String {
    format!("desktop:{}", desktop_name.trim())
}

async fn export_desktop_catalog_snapshot(
    engine: &AetherEngine,
    desktop_name: &str,
) -> Result<CatalogSnapshot, String> {
    let mut snapshot = engine
        .store()
        .export_catalog_snapshot()
        .await
        .map_err(|e| e.to_string())?;
    let self_id = desktop_self_device_id(desktop_name);
    if !snapshot.paired_devices.iter().any(|d| d.device_id == self_id) {
        let now = Utc::now().to_rfc3339();
        snapshot.paired_devices.push(SyncPairedDeviceEntry {
            device_id: self_id,
            device_name: desktop_name.trim().to_owned(),
            created_at: now.clone(),
            last_seen_at: Some(now),
            revoked: false,
            paired_via: Some("Desktop hub".to_owned()),
        });
    }
    Ok(snapshot)
}

#[allow(dead_code)]
async fn export_providers_for_peer(
    engine: &AetherEngine,
    advertised_url: &str,
    device_token: &str,
    transport_key: Option<&str>,
    self_cert_sha256: Option<&str>,
) -> Result<Vec<SyncedProviderPayload>, String> {
    export_providers_for_peer_with_iroh(
        engine,
        advertised_url,
        device_token,
        transport_key,
        self_cert_sha256,
        None,
    )
    .await
}

async fn export_providers_for_peer_with_iroh(
    engine: &AetherEngine,
    advertised_url: &str,
    device_token: &str,
    transport_key: Option<&str>,
    self_cert_sha256: Option<&str>,
    self_iroh: Option<(&str, Option<&str>)>,
) -> Result<Vec<SyncedProviderPayload>, String> {
    let self_norm = advertised_url.trim().trim_end_matches('/');
    let self_iroh_id = self_iroh.map(|(id, _)| id);
    let self_iroh_relay = self_iroh.and_then(|(_, r)| r);
    let list = engine
        .store()
        .export_providers_with_sync_keys()
        .await
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (prov, sync_key, cfg_json) in list {
        let Ok(cfg) = serde_json::from_slice::<ProviderConfig>(&cfg_json) else {
            continue;
        };
        match cfg {
            ProviderConfig::Local { .. } => {
                out.push(SyncedProviderPayload {
                    sync_key,
                    kind: ProviderKind::Peer,
                    display_name: prov.display_name,
                    config: ProviderConfig::RemotePeer {
                        base_url: advertised_url.to_owned(),
                        remote_provider_id: prov.id,
                        auth_token: device_token.to_owned(),
                        cert_sha256: self_cert_sha256.map(ToOwned::to_owned),
                        wire_key_b64: transport_key.map(ToOwned::to_owned),
                        iroh_node_id: self_iroh_id.map(ToOwned::to_owned),
                        iroh_relay_url: self_iroh_relay.map(ToOwned::to_owned),
                    },
                });
            }
            ProviderConfig::RemotePeer {
                ref base_url,
                ref auth_token,
                ref iroh_node_id,
                ..
            } => {
                // Forward transitive RemotePeer storage from other devices in the mesh,
                // omitting legacy or invalid cleartext remote URLs and our own self endpoint.
                let peer_norm = base_url.trim().trim_end_matches('/');
                if !peer_norm.is_empty()
                    && peer_norm != self_norm
                    && (self_iroh_id.is_none() || iroh_node_id.as_deref() != self_iroh_id)
                    && !auth_token.trim().is_empty()
                    && validate_endpoint_url(base_url, !is_loopback_endpoint_url(base_url)).is_ok()
                {
                    out.push(SyncedProviderPayload {
                        sync_key,
                        kind: ProviderKind::Peer,
                        display_name: prov.display_name,
                        config: cfg,
                    });
                }
            }
            cloud_cfg => {
                out.push(SyncedProviderPayload {
                    sync_key,
                    kind: prov.provider_kind,
                    display_name: prov.display_name,
                    config: cloud_cfg,
                });
            }
        }
    }
    Ok(out)
}

async fn health_handler(
    State(state): State<PeerServerState>,
    headers: HeaderMap,
) -> Result<Json<PeerHealthResponse>, Response> {
    let _ = authenticate_bearer(&headers, &state.engine).await?;
    let (iroh_node_id, iroh_relay_url) = match self_iroh_info(state.inner.iroh_endpoint.as_ref()) {
        Some((nid, r)) => (Some(nid), r),
        None => (None, None),
    };
    Ok(Json(PeerHealthResponse {
        ok: true,
        app: "aether-os".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        desktop_name: state.inner.desktop_name.clone(),
        iroh_node_id,
        iroh_relay_url,
    }))
}

fn check_pairing_rate_limit(inner: &PeerServerInner) -> Result<(), Response> {
    if let Ok(mut guard) = inner.pairing_lockout_until.lock() {
        if let Some(until) = *guard {
            if Instant::now() < until {
                return Err(api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many failed pairing attempts; try again later",
                ));
            }
            *guard = None;
            inner.pairing_failures.store(0, Ordering::Relaxed);
        }
    }
    Ok(())
}

fn record_pairing_failure(inner: &PeerServerInner) {
    let failures = inner.pairing_failures.fetch_add(1, Ordering::Relaxed) + 1;
    if failures >= PAIRING_MAX_FAILURES {
        if let Ok(mut lock) = inner.pairing_lockout_until.lock() {
            *lock = Some(Instant::now() + PAIRING_LOCKOUT_DURATION);
        }
        if let Ok(mut active) = inner.active_pairing.lock() {
            *active = None;
        }
    }
}

async fn pair_handler(
    State(state): State<PeerServerState>,
    Json(req): Json<PairRequest>,
) -> Result<Json<SealedPairResponse>, Response> {
    check_pairing_rate_limit(&state.inner)?;

    let taken = {
        let mut guard = state
            .inner
            .active_pairing
            .lock()
            .map_err(|_| api_err(StatusCode::INTERNAL_SERVER_ERROR, "pairing lock poisoned"))?;
        match guard.as_ref() {
            Some(active) if active.pairing_id == req.pairing_id => guard.take(),
            _ => None,
        }
    };

    let Some(session) = taken else {
        tracing::warn!(device_name = %req.device_name, "Rejected pairing attempt: pairing code invalid or already used");
        record_pairing_failure(&state.inner);
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "pairing code is invalid or already used",
        ));
    };

    if Instant::now() > session.expires_at_instant {
        tracing::warn!(device_name = %req.device_name, "Rejected pairing attempt: pairing code expired");
        record_pairing_failure(&state.inner);
        return Err(api_err(StatusCode::UNAUTHORIZED, "pairing code expired"));
    }

    if !verify_pairing_proof(
        &session.secret,
        &req.pairing_id,
        &req.device_id,
        &req.device_name,
        &req.proof_b64,
    ) {
        tracing::warn!(device_name = %req.device_name, "Rejected pairing attempt: invalid pairing proof");
        record_pairing_failure(&state.inner);
        return Err(api_err(StatusCode::UNAUTHORIZED, "invalid pairing proof"));
    }

    tracing::info!(device_id = %req.device_id, device_name = %req.device_name, "Accepted QR pairing handshake");

    state.inner.pairing_failures.store(0, Ordering::Relaxed);

    let device_token = generate_random_secret_b64url().to_string();
    let transport_key = generate_random_secret_b64url().to_string();
    let token_hash = hash_bearer_token(&device_token);
    let paired_via = session
        .origin_device_name
        .as_deref()
        .map(|d| format!("Paired via {d}"))
        .or_else(|| req.paired_via.clone())
        .or_else(|| Some("Paired directly with Desktop".to_owned()));
    state
        .engine
        .store()
        .register_paired_device_full(
            &req.device_id,
            req.device_name.trim(),
            &token_hash,
            paired_via.as_deref(),
            Some(&transport_key),
        )
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let adv_url = state
        .inner
        .advertised_url
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| format!("https://127.0.0.1:{}", state.inner.listen_addr.port()));

    let self_iroh = self_iroh_info(state.inner.iroh_endpoint.as_ref());
    let providers = export_providers_for_peer_with_iroh(
        &state.engine,
        &adv_url,
        &device_token,
        Some(&transport_key),
        Some(&state.inner.cert_sha256),
        self_iroh
            .as_ref()
            .map(|(id, r)| (id.as_str(), r.as_deref())),
    )
    .await
    .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let catalog = export_desktop_catalog_snapshot(&state.engine, &state.inner.desktop_name)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let (iroh_node_id, iroh_relay_url) = match self_iroh {
        Some((nid, r)) => (Some(nid), r),
        None => (None, None),
    };

    let bundle = PairResponseBundle {
        device_token,
        transport_key_b64: Some(transport_key),
        cert_sha256: Some(state.inner.cert_sha256.clone()),
        iroh_node_id,
        iroh_relay_url,
        providers,
        catalog,
    };
    let encrypted_bundle_b64 = seal_json_bundle(&session.secret, &bundle)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let _ = state.inner.sync_notify.send(());

    Ok(Json(SealedPairResponse {
        desktop_name: session.desktop_name,
        encrypted_bundle_b64,
    }))
}

async fn delegated_pairing_handler(
    State(state): State<PeerServerState>,
    headers: HeaderMap,
) -> Result<Json<DelegatedPairingResponse>, Response> {
    let (device, _token, _tk) = authenticate_bearer(&headers, &state.engine).await?;
    if !state.inner.delegated_pairing_enabled.load(Ordering::Relaxed) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "delegated pairing is disabled on Desktop; enable it in Settings if needed",
        ));
    }
    let session = generate_pairing_session_inner(&state.inner, Some(device.device_name.clone()))
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if let Ok(guard) = state.inner.focus_sink.lock() {
        if let Some((_, ref tx)) = *guard {
            let _ = tx.send(UiEvent::Toast {
                level: UiToastLevel::Info,
                message: format!("Paired device {} generated a single-use QR code", device.device_name),
            });
        }
    }
    Ok(Json(DelegatedPairingResponse {
        pairing_uri: session.pairing_uri,
        expires_at: session.expires_at,
        desktop_name: state.inner.desktop_name.clone(),
    }))
}

async fn local_focus_handler(
    State(state): State<PeerServerState>,
    headers: HeaderMap,
) -> StatusCode {
    let supplied = headers
        .get(LOCAL_FOCUS_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let guard = match state.inner.focus_sink.lock() {
        Ok(g) => g,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR,
    };
    let Some((ref expected, ref tx)) = *guard else {
        return StatusCode::NOT_FOUND;
    };
    if constant_time_str_eq(expected, supplied) {
        let _ = tx.send(UiEvent::RestoreWindow);
        StatusCode::NO_CONTENT
    } else {
        StatusCode::UNAUTHORIZED
    }
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    ab.iter()
        .zip(bb.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn validate_synced_provider_config(cfg: &ProviderConfig) -> Result<(), String> {
    match cfg {
        ProviderConfig::Local { .. } => Err("Local providers cannot be pushed over peer sync".into()),
        ProviderConfig::RemotePeer { base_url, .. } => {
            validate_endpoint_url(base_url, !is_loopback_endpoint_url(base_url))
                .map_err(|e| e.to_string())
        }
        ProviderConfig::S3 {
            endpoint_url: Some(ep),
            allow_http,
            ..
        } if !ep.trim().is_empty() => {
            validate_endpoint_url(ep, !*allow_http).map_err(|e| e.to_string())
        }
        _ => Ok(()),
    }
}

#[allow(dead_code)]
async fn apply_peer_providers(
    engine: &AetherEngine,
    caller_device_id: Option<&str>,
    incoming_providers: &[SyncedProviderPayload],
    self_adv_url: &str,
) -> Result<bool, String> {
    apply_peer_providers_with_iroh(engine, caller_device_id, incoming_providers, self_adv_url, None)
        .await
}

async fn apply_peer_providers_with_iroh(
    engine: &AetherEngine,
    caller_device_id: Option<&str>,
    incoming_providers: &[SyncedProviderPayload],
    self_adv_url: &str,
    self_iroh_node_id: Option<&str>,
) -> Result<bool, String> {
    let self_norm = self_adv_url.trim_end_matches('/');
    let mut reload_needed = false;
    for sp in incoming_providers {
        if matches!(sp.config, ProviderConfig::Local { .. }) {
            continue;
        }
        if let ProviderConfig::RemotePeer {
            ref base_url,
            ref iroh_node_id,
            ..
        } = sp.config
        {
            if base_url.trim_end_matches('/') == self_norm
                || (self_iroh_node_id.is_some() && iroh_node_id.as_deref() == self_iroh_node_id)
            {
                continue;
            }
        }
        validate_synced_provider_config(&sp.config)?;
        let cfg_json = serde_json::to_vec(&sp.config).map_err(|e| e.to_string())?;
        engine
            .store()
            .upsert_synced_provider_scoped(
                caller_device_id,
                &sp.sync_key,
                sp.kind,
                &sp.display_name,
                &cfg_json,
            )
            .await
            .map_err(|e| e.to_string())?;
        reload_needed = true;
    }
    if reload_needed {
        engine.reload_providers().await.map_err(|e| e.to_string())?;
    }
    Ok(reload_needed)
}

async fn sync_handler(
    State(state): State<PeerServerState>,
    headers: HeaderMap,
    Json(req): Json<PeerSyncRequest>,
) -> Result<Json<PeerSyncResponse>, Response> {
    let (device, token, transport_key) = authenticate_bearer(&headers, &state.engine).await?;
    let wire_key = transport_key.as_ref().map(|z| z.as_str()).unwrap_or(&token);
    let _ = state.engine.store().touch_paired_device(&device.device_id).await;

    let adv_url = state
        .inner
        .advertised_url
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| format!("https://127.0.0.1:{}", state.inner.listen_addr.port()));
    let self_iroh = self_iroh_info(state.inner.iroh_endpoint.as_ref());
    let self_iroh_id = self_iroh.as_ref().map(|(id, _)| id.as_str());

    if let Some(enc) = req.encrypted_providers_b64.as_deref() {
        let incoming_providers: Vec<SyncedProviderPayload> =
            open_json_bundle(wire_key.as_bytes(), enc)
                .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
        apply_peer_providers_with_iroh(
            &state.engine,
            Some(&device.device_id),
            &incoming_providers,
            &adv_url,
            self_iroh_id,
        )
        .await
        .map_err(|e| api_err(StatusCode::CONFLICT, e))?;
    }

    state
        .engine
        .store()
        .merge_catalog_snapshot(&req.catalog)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let providers = export_providers_for_peer_with_iroh(
        &state.engine,
        &adv_url,
        &token,
        transport_key.as_ref().map(|z| z.as_str()),
        Some(&state.inner.cert_sha256),
        self_iroh
            .as_ref()
            .map(|(id, r)| (id.as_str(), r.as_deref())),
    )
    .await
    .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let encrypted_providers_b64 = Some(
        seal_json_bundle(wire_key.as_bytes(), &providers)
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
    );

    let catalog = export_desktop_catalog_snapshot(&state.engine, &state.inner.desktop_name)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let _ = state.inner.sync_notify.send(());

    let (iroh_node_id, iroh_relay_url) = match self_iroh {
        Some((nid, r)) => (Some(nid), r),
        None => (None, None),
    };

    Ok(Json(PeerSyncResponse {
        catalog,
        encrypted_providers_b64,
        server_time: Utc::now().to_rfc3339(),
        iroh_node_id,
        iroh_relay_url,
    }))
}

async fn resolve_local_provider(
    engine: &AetherEngine,
    provider_id: i64,
) -> Result<LocalFsProvider, Response> {
    let (prov, plain_json) = engine
        .store()
        .get_provider_with_config(provider_id)
        .await
        .map_err(|_| api_err(StatusCode::NOT_FOUND, "provider not found"))?;
    if prov.provider_kind != ProviderKind::Local {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "peer blob endpoint only exposes local desktop folders",
        ));
    }
    let cfg: ProviderConfig = serde_json::from_slice(&plain_json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match cfg {
        ProviderConfig::Local { root_dir } => Ok(LocalFsProvider::new(root_dir)),
        _ => Err(api_err(
            StatusCode::FORBIDDEN,
            "provider is not a local directory",
        )),
    }
}

fn parse_range_header(headers: &HeaderMap, total_len: u64) -> Option<Range<u64>> {
    let raw = headers.get(RANGE)?.to_str().ok()?;
    let spec = raw.strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    let start: u64 = start_s.trim().parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_s.trim().is_empty() {
        total_len
    } else {
        let inclusive: u64 = end_s.trim().parse().ok()?;
        (inclusive.saturating_add(1)).min(total_len)
    };
    if end > start {
        Some(start..end)
    } else {
        None
    }
}

fn map_provider_err(err: ProviderError) -> Response {
    match err {
        ProviderError::NotFound(m) => api_err(StatusCode::NOT_FOUND, m),
        ProviderError::InvalidConfig(m) => api_err(StatusCode::BAD_REQUEST, m),
        ProviderError::Auth(m) => api_err(StatusCode::UNAUTHORIZED, m),
        other => api_err(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

async fn get_blob_handler(
    State(state): State<PeerServerState>,
    headers: HeaderMap,
    Path((provider_id, shard_name)): Path<(i64, String)>,
) -> Result<Response, Response> {
    let (_dev, token, transport_key) = authenticate_bearer(&headers, &state.engine).await?;
    let wire_key = transport_key.as_ref().map(|z| z.as_str()).unwrap_or(&token);
    let local = resolve_local_provider(&state.engine, provider_id).await?;

    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);
    validate_shard_name(&decoded_name).map_err(map_provider_err)?;

    let full_path = local.root_dir().join(&decoded_name);

    let meta = tokio::fs::metadata(&full_path)
        .await
        .map_err(|_| api_err(StatusCode::NOT_FOUND, "shard not found"))?;
    let total_len = meta.len();

    let requested_range = parse_range_header(&headers, total_len);
    let wants_enc = headers
        .get(PEER_BLOB_ACCEPT_ENC_HEADER)
        .and_then(|v| v.to_str().ok())
        == Some("1");
    if requested_range.is_none() && wants_enc {
        let plain = tokio::fs::read(&full_path)
            .await
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let sealed = seal_peer_transport_blob(wire_key, &decoded_name, &plain)
            .map_err(map_provider_err)?;
        let len = sealed.len();
        return Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_LENGTH, len)
            .header(PEER_BLOB_ENC_HEADER, HeaderValue::from_static("1"))
            .header(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"))
            .body(Body::from(sealed))
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }

    let stream = local
        .download_shard(&decoded_name, requested_range.clone(), CancellationToken::new())
        .await
        .map_err(map_provider_err)?;

    let body = Body::from_stream(
        stream.map(|res| res.map_err(|e| std::io::Error::other(e.to_string()))),
    );

    let mut resp = Response::builder();
    if let Some(r) = requested_range {
        let len = r.end.saturating_sub(r.start);
        resp = resp
            .status(StatusCode::PARTIAL_CONTENT)
            .header(
                CONTENT_RANGE,
                format!("bytes {}-{}/{}", r.start, r.end - 1, total_len),
            )
            .header(CONTENT_LENGTH, len);
    } else {
        resp = resp.status(StatusCode::OK).header(CONTENT_LENGTH, total_len);
    }

    resp.header(ACCEPT_RANGES, HeaderValue::from_static("bytes"))
        .header(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"))
        .body(body)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

async fn put_blob_handler(
    State(state): State<PeerServerState>,
    headers: HeaderMap,
    Path((provider_id, shard_name)): Path<(i64, String)>,
    body: Bytes,
) -> Result<StatusCode, Response> {
    let (_dev, token, transport_key) = authenticate_bearer(&headers, &state.engine).await?;
    let wire_key = transport_key.as_ref().map(|z| z.as_str()).unwrap_or(&token);
    let local = resolve_local_provider(&state.engine, provider_id).await?;
    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);
    validate_shard_name(&decoded_name).map_err(map_provider_err)?;

    let is_enc = headers
        .get(PEER_BLOB_ENC_HEADER)
        .and_then(|v| v.to_str().ok())
        == Some("1");
    if !is_enc {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "encrypted peer blob header x-aether-peer-enc=1 is required",
        ));
    }

    let plain_bytes = Bytes::from(
        open_peer_transport_blob(wire_key, &decoded_name, &body)
            .map_err(map_provider_err)?,
    );

    // Protect immutable content-addressed shards against destructive overwrites.
    let target_path = local.root_dir().join(&decoded_name);
    if tokio::fs::try_exists(&target_path).await.unwrap_or(false) {
        let existing = tokio::fs::read(&target_path)
            .await
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if existing == plain_bytes.as_ref() {
            return Ok(StatusCode::OK);
        }
        return Err(api_err(
            StatusCode::CONFLICT,
            "shard already exists with different bytes; overwrite refused",
        ));
    }

    let len = plain_bytes.len() as u64;
    let stream = aether_providers::bytes_to_stream(plain_bytes, 256 * 1024);
    local
        .upload_shard(&decoded_name, len, stream, CancellationToken::new())
        .await
        .map_err(map_provider_err)?;
    Ok(StatusCode::CREATED)
}

async fn delete_blob_handler(
    State(state): State<PeerServerState>,
    headers: HeaderMap,
    Path((provider_id, shard_name)): Path<(i64, String)>,
) -> Result<StatusCode, Response> {
    let (_dev, _, _) = authenticate_bearer(&headers, &state.engine).await?;
    let local = resolve_local_provider(&state.engine, provider_id).await?;
    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);
    validate_shard_name(&decoded_name).map_err(map_provider_err)?;
    local
        .delete_shard(&decoded_name)
        .await
        .map_err(map_provider_err)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_domain::VolumeKind;
    use aether_engine::UploadOptions as EngineUploadOptions;
    use aether_store::MemorySecretStore;
    use aether_sync::PeerClient;
    use secrecy::SecretString;
    use tempfile::TempDir;

    #[tokio::test]
    async fn full_pairing_remote_peer_upload_sync_and_revocation_roundtrip() {
        let desk_dir = TempDir::new().unwrap();
        let andr_dir = TempDir::new().unwrap();

        let desk_secrets = Arc::new(MemorySecretStore::from_bytes([0x12u8; 32]));
        let desk_engine = AetherEngine::open(&desk_dir.path().join("desktop.db"), desk_secrets)
            .await
            .unwrap();

        // Register a local folder on Desktop
        let local_root = desk_dir.path().join("local_disk");
        desk_engine
            .add_provider(
                ProviderKind::Local,
                "Windows Storage",
                &ProviderConfig::Local {
                    root_dir: local_root,
                },
            )
            .await
            .unwrap();

        let shutdown = CancellationToken::new();
        let peer_handle = PeerServerHandle::start(
            desk_engine.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let listen = format!("https://{}", peer_handle.inner.listen_addr);
        peer_handle.set_advertised_url(listen.clone());

        // Create an Enterprise 1+0 vault on Desktop targeting the Local folder and upload a file.
        let desk_prov = desk_engine.store().list_providers().await.unwrap()[0].clone();
        let vol = desk_engine
            .create_volume(
                "PC Vault",
                "Local PC vault",
                VolumeKind::Enterprise,
                Some(desk_prov.id),
                1,
                0,
                &SecretString::from("hunter2"),
            )
            .await
            .unwrap();

        let src_file = desk_dir.path().join("hello.txt");
        let payload_bytes = b"Aether-OS Tailscale local-disk roundtrip payload!";
        tokio::fs::write(&src_file, payload_bytes).await.unwrap();
        let uploaded = desk_engine
            .upload_file(
                &vol.id,
                None,
                &src_file,
                "text/plain",
                EngineUploadOptions::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        // Pair Android engine with Desktop QR session
        let pairing = peer_handle.generate_pairing_session().unwrap();
        let parsed = PairingPayload::parse(&pairing.pairing_uri).unwrap();
        assert_eq!(
            parsed.cert_sha256.as_deref(),
            Some(peer_handle.cert_sha256())
        );

        let andr_secrets = Arc::new(MemorySecretStore::from_bytes([0x34u8; 32]));
        let andr_engine = AetherEngine::open(&andr_dir.path().join("android.db"), andr_secrets)
            .await
            .unwrap();

        let client = PeerClient::for_pinned(Some(peer_handle.cert_sha256())).unwrap();
        let (bundle, _desktop_name) = client
            .pair_with_desktop(&parsed, "android-dev-1", "Pixel 9")
            .await
            .unwrap();
        assert_eq!(bundle.providers.len(), 1);
        assert_eq!(bundle.providers[0].kind, ProviderKind::Peer);
        let wire_key = bundle.transport_key_b64.as_deref().unwrap();
        assert_ne!(wire_key, bundle.device_token);

        // Second use of the same QR must fail (single-use)
        assert!(client
            .pair_with_desktop(&parsed, "android-dev-2", "Rogue")
            .await
            .is_err());

        for sp in &bundle.providers {
            let cfg_json = serde_json::to_vec(&sp.config).unwrap();
            andr_engine
                .store()
                .upsert_synced_provider_scoped(
                    None,
                    &sp.sync_key,
                    sp.kind,
                    &sp.display_name,
                    &cfg_json,
                )
                .await
                .unwrap();
        }
        andr_engine.reload_providers().await.unwrap();
        andr_engine
            .store()
            .merge_catalog_snapshot(&bundle.catalog)
            .await
            .unwrap();

        // Unlock vault on Android with the same passphrase and download from Desktop's disk over HTTPS!
        andr_engine
            .unlock_volume(&vol.id, &SecretString::from("hunter2"))
            .await
            .unwrap();
        let listing = andr_engine.list_directory(&vol.id, None).await.unwrap();
        assert_eq!(listing.files.len(), 1);
        let andr_out = andr_dir.path().join("downloaded.txt");
        andr_engine
            .download_file(listing.files[0].id, &andr_out, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&andr_out).await.unwrap(), payload_bytes);
        assert_eq!(uploaded.name, listing.files[0].name);

        // Revoke mobile device -> subsequent sync must return unauthorized
        desk_engine
            .store()
            .revoke_paired_device("android-dev-1")
            .await
            .unwrap();
        let sync_res = client
            .sync_with_desktop_keys(
                &listen,
                &bundle.device_token,
                wire_key,
                andr_engine.store().export_catalog_snapshot().await.unwrap(),
                &[],
            )
            .await;
        assert!(sync_res.is_err());

        shutdown.cancel();
    }

    #[tokio::test]
    async fn delegated_pairing_and_encrypted_wire_blob_roundtrip() {
        let desk_dir = TempDir::new().unwrap();
        let secrets = Arc::new(MemorySecretStore::from_bytes([0x55u8; 32]));
        let desk_engine = AetherEngine::open(&desk_dir.path().join("desk.db"), secrets)
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let peer_handle = PeerServerHandle::start(
            desk_engine.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let listen = format!("https://{}", peer_handle.inner.listen_addr);
        peer_handle.set_advertised_url(listen.clone());

        let client = PeerClient::for_pinned(Some(peer_handle.cert_sha256())).unwrap();
        let initial_qr = peer_handle.generate_pairing_session().unwrap();
        let parsed_1 = PairingPayload::parse(&initial_qr.pairing_uri).unwrap();
        let (bundle_1, _) = client
            .pair_with_desktop(&parsed_1, "phone-1", "Pixel 9")
            .await
            .unwrap();

        // Delegated pairing is rejected (403) by default until enabled on Desktop.
        assert!(client
            .request_delegated_pairing(&listen, &bundle_1.device_token)
            .await
            .is_err());

        // Enable delegated pairing -> Phone 1 delegates pairing to Phone 2 via POST /peer/pairing-sessions
        peer_handle.set_delegated_pairing_enabled(true);
        let delegated = client
            .request_delegated_pairing(&listen, &bundle_1.device_token)
            .await
            .unwrap();
        let parsed_2 = PairingPayload::parse(&delegated.pairing_uri).unwrap();
        let (_bundle_2, _) = client
            .pair_with_desktop(&parsed_2, "phone-2", "Galaxy S25")
            .await
            .unwrap();

        let devices = desk_engine.store().list_paired_devices().await.unwrap();
        let dev1 = devices.iter().find(|d| d.device_id == "phone-1").unwrap();
        let dev2 = devices.iter().find(|d| d.device_id == "phone-2").unwrap();
        assert_eq!(dev1.paired_via.as_deref(), Some("Paired directly with Desktop"));
        assert_eq!(dev2.paired_via.as_deref(), Some("Paired via Pixel 9"));

        shutdown.cancel();
    }

    #[tokio::test]
    async fn three_device_mesh_roster_and_transitive_provider_sync() {
        // Simulates Desktop (A) <-> Vivo (B) <-> OnePlus (C), where C pairs directly with B.
        let dir_a = TempDir::new().unwrap();
        let dir_b = TempDir::new().unwrap();
        let dir_c = TempDir::new().unwrap();

        let eng_a = AetherEngine::open(
            &dir_a.path().join("a.db"),
            Arc::new(MemorySecretStore::from_bytes([0x61u8; 32])),
        )
        .await
        .unwrap();
        eng_a
            .add_provider(
                ProviderKind::Local,
                "PC Local",
                &ProviderConfig::Local {
                    root_dir: dir_a.path().join("storage_a"),
                },
            )
            .await
            .unwrap();

        let eng_b = AetherEngine::open(
            &dir_b.path().join("b.db"),
            Arc::new(MemorySecretStore::from_bytes([0x62u8; 32])),
        )
        .await
        .unwrap();
        eng_b
            .add_provider(
                ProviderKind::Local,
                "Vivo Local",
                &ProviderConfig::Local {
                    root_dir: dir_b.path().join("storage_b"),
                },
            )
            .await
            .unwrap();

        let eng_c = AetherEngine::open(
            &dir_c.path().join("c.db"),
            Arc::new(MemorySecretStore::from_bytes([0x63u8; 32])),
        )
        .await
        .unwrap();
        eng_c
            .add_provider(
                ProviderKind::Local,
                "OnePlus Local",
                &ProviderConfig::Local {
                    root_dir: dir_c.path().join("storage_c"),
                },
            )
            .await
            .unwrap();

        let shutdown = CancellationToken::new();
        let handle_a = PeerServerHandle::start(
            eng_a.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let url_a = format!("https://{}", handle_a.inner.listen_addr);
        handle_a.set_advertised_url(url_a.clone());

        let handle_b = PeerServerHandle::start(
            eng_b.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let url_b = format!("https://{}", handle_b.inner.listen_addr);
        handle_b.set_advertised_url(url_b.clone());

        let client_a = PeerClient::for_pinned(Some(handle_a.cert_sha256())).unwrap();
        let client_b = PeerClient::for_pinned(Some(handle_b.cert_sha256())).unwrap();

        // 1. B pairs with Desktop A.
        let qr_a = handle_a.generate_pairing_session().unwrap();
        let (bundle_ab, _) = client_a
            .pair_with_desktop(&PairingPayload::parse(&qr_a.pairing_uri).unwrap(), "vivo-id", "Vivo i2401")
            .await
            .unwrap();
        apply_peer_providers(&eng_b, None, &bundle_ab.providers, &url_b)
            .await
            .unwrap();
        eng_b
            .store()
            .merge_catalog_snapshot(&bundle_ab.catalog)
            .await
            .unwrap();

        // 2. C pairs directly with B (creating a direct phone-to-phone link on B).
        let qr_b = handle_b.generate_pairing_session().unwrap();
        let (bundle_bc, _) = client_b
            .pair_with_desktop(
                &PairingPayload::parse(&qr_b.pairing_uri).unwrap(),
                "oneplus-id",
                "OnePlus CPH2569",
            )
            .await
            .unwrap();
        apply_peer_providers(&eng_c, None, &bundle_bc.providers, "https://127.0.0.1:59999")
            .await
            .unwrap();
        eng_c
            .store()
            .merge_catalog_snapshot(&bundle_bc.catalog)
            .await
            .unwrap();

        // C pushes its own RemotePeer pointer + vault file to B.
        let c_vol = eng_c
            .create_volume(
                "OnePlus Vault",
                "",
                VolumeKind::Enterprise,
                Some(eng_c.store().list_providers().await.unwrap()[0].id),
                1,
                0,
                &SecretString::from("mesh-pass"),
            )
            .await
            .unwrap();
        let c_prov = eng_c.store().list_providers().await.unwrap()[0].clone();
        let c_keys = eng_c.store().ensure_provider_sync_keys().await.unwrap();
        let c_sync_key = c_keys.get(&c_prov.id).unwrap().clone();
        let c_remote_payload = vec![SyncedProviderPayload {
            sync_key: c_sync_key,
            kind: ProviderKind::Peer,
            display_name: "OnePlus Local".into(),
            config: ProviderConfig::RemotePeer {
                base_url: "https://127.0.0.1:59998".into(),
                remote_provider_id: c_prov.id,
                auth_token: bundle_bc.device_token.clone(),
                cert_sha256: Some(handle_b.cert_sha256().to_owned()),
                wire_key_b64: bundle_bc.transport_key_b64.clone(),
                iroh_node_id: None,
                iroh_relay_url: None,
            },
        }];
        let c_snap = eng_c.store().export_catalog_snapshot().await.unwrap();
        let tk_bc = bundle_bc.transport_key_b64.as_deref().unwrap();
        let (b_resp_for_c, b_provs_for_c) = client_b
            .sync_with_desktop_keys(&url_b, &bundle_bc.device_token, tk_bc, c_snap, &c_remote_payload)
            .await
            .unwrap();
        apply_peer_providers(&eng_b, None, &[], &url_b).await.unwrap();
        // Verify C received Desktop A's forwarded RemotePeer pointer via B.
        assert!(
            b_provs_for_c
                .iter()
                .any(|p| matches!(&p.config, ProviderConfig::RemotePeer { base_url, .. } if base_url == &url_a)),
            "B should transitively forward Desktop A's RemotePeer provider to C"
        );
        eng_c
            .store()
            .merge_catalog_snapshot(&b_resp_for_c.catalog)
            .await
            .unwrap();

        // 3. B syncs upstream with Desktop A (carrying C's roster entry, vault, and RemotePeer).
        let b_snap = eng_b.store().export_catalog_snapshot().await.unwrap();
        let tk_ab = bundle_ab.transport_key_b64.as_deref().unwrap();
        let b_provs = export_providers_for_peer(
            &eng_b,
            &url_b,
            &bundle_ab.device_token,
            Some(tk_ab),
            Some(handle_b.cert_sha256()),
        )
        .await
        .unwrap();
        let (a_resp_for_b, _a_provs_for_b) = client_a
            .sync_with_desktop_keys(&url_a, &bundle_ab.device_token, tk_ab, b_snap, &b_provs)
            .await
            .unwrap();
        eng_b
            .store()
            .merge_catalog_snapshot(&a_resp_for_b.catalog)
            .await
            .unwrap();

        // Verify Desktop A UI state sees BOTH Vivo and OnePlus (filtering out Desktop itself).
        let ui_a = handle_a.snapshot_ui_state().await;
        let a_ids: Vec<&str> = ui_a.paired_devices.iter().map(|d| d.device_id.as_str()).collect();
        assert!(a_ids.contains(&"vivo-id"));
        assert!(a_ids.contains(&"oneplus-id"));
        assert!(!a_ids.iter().any(|id| id.starts_with("desktop:")));

        // Verify Desktop A received C's vault AND C's transitive RemotePeer provider without overwriting A's Local provider.
        assert!(eng_a
            .store()
            .list_volumes()
            .await
            .unwrap()
            .iter()
            .any(|v| v.id == c_vol.id));
        let a_providers = eng_a.store().list_providers().await.unwrap();
        assert!(a_providers.iter().any(|p| p.provider_kind == ProviderKind::Local));
        assert!(a_providers
            .iter()
            .filter(|p| p.provider_kind == ProviderKind::Peer)
            .count()
            >= 2);

        // Verify C sees Desktop hub AND sibling/parent devices in its paired_devices table.
        let c_devs: Vec<String> = eng_c
            .store()
            .list_paired_devices()
            .await
            .unwrap()
            .into_iter()
            .map(|d| d.device_id)
            .collect();
        assert!(c_devs.iter().any(|id| id.starts_with("desktop:")));

        shutdown.cancel();
    }

    #[tokio::test]
    async fn large_blob_upload_over_2mib_succeeds() {
        let desk_dir = TempDir::new().unwrap();
        let andr_dir = TempDir::new().unwrap();

        let desk_engine = AetherEngine::open(
            &desk_dir.path().join("desk.db"),
            Arc::new(MemorySecretStore::from_bytes([0x71u8; 32])),
        )
        .await
        .unwrap();
        desk_engine
            .add_provider(
                ProviderKind::Local,
                "PC Storage",
                &ProviderConfig::Local {
                    root_dir: desk_dir.path().join("disk"),
                },
            )
            .await
            .unwrap();

        let shutdown = CancellationToken::new();
        let peer_handle = PeerServerHandle::start(
            desk_engine.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let listen = format!("https://{}", peer_handle.inner.listen_addr);
        peer_handle.set_advertised_url(listen.clone());

        let pairing = peer_handle.generate_pairing_session().unwrap();
        let client = PeerClient::for_pinned(Some(peer_handle.cert_sha256())).unwrap();
        let (bundle, _) = client
            .pair_with_desktop(&PairingPayload::parse(&pairing.pairing_uri).unwrap(), "vivo-large", "Vivo")
            .await
            .unwrap();

        let andr_engine = AetherEngine::open(
            &andr_dir.path().join("andr.db"),
            Arc::new(MemorySecretStore::from_bytes([0x72u8; 32])),
        )
        .await
        .unwrap();
        apply_peer_providers(&andr_engine, None, &bundle.providers, "https://127.0.0.1:59990")
            .await
            .unwrap();
        andr_engine
            .store()
            .merge_catalog_snapshot(&bundle.catalog)
            .await
            .unwrap();

        let remote_prov = andr_engine.store().list_providers().await.unwrap()[0].clone();
        let vol = andr_engine
            .create_volume(
                "LargeMedia",
                "",
                VolumeKind::Enterprise,
                Some(remote_prov.id),
                1,
                0,
                &SecretString::from("large-pass"),
            )
            .await
            .unwrap();

        // 3 MiB payload (> Axum's default 2 MiB DefaultBodyLimit)
        let big_payload = vec![0xABu8; 3 * 1024 * 1024];
        let src_path = andr_dir.path().join("photo_3mb.jpg");
        tokio::fs::write(&src_path, &big_payload).await.unwrap();
        let uploaded = andr_engine
            .upload_file(
                &vol.id,
                None,
                &src_path,
                "image/jpeg",
                EngineUploadOptions::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let out_path = andr_dir.path().join("downloaded_3mb.jpg");
        andr_engine
            .download_file(uploaded.id, &out_path, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&out_path).await.unwrap(), big_payload);

        shutdown.cancel();
    }

    #[tokio::test]
    async fn phone_to_phone_vault_upload_succeeds_while_desktop_is_offline() {
        let desk_dir = TempDir::new().unwrap();
        let vivo_dir = TempDir::new().unwrap();
        let oneplus_dir = TempDir::new().unwrap();

        let eng_desk = AetherEngine::open(
            &desk_dir.path().join("desk.db"),
            Arc::new(MemorySecretStore::from_bytes([0x81u8; 32])),
        )
        .await
        .unwrap();
        eng_desk
            .add_provider(
                ProviderKind::Local,
                "PC Storage",
                &ProviderConfig::Local {
                    root_dir: desk_dir.path().join("pc_disk"),
                },
            )
            .await
            .unwrap();

        let eng_vivo = AetherEngine::open(
            &vivo_dir.path().join("vivo.db"),
            Arc::new(MemorySecretStore::from_bytes([0x82u8; 32])),
        )
        .await
        .unwrap();
        let vivo_local = eng_vivo
            .add_provider(
                ProviderKind::Local,
                "On-device storage",
                &ProviderConfig::Local {
                    root_dir: vivo_dir.path().join("vivo_disk"),
                },
            )
            .await
            .unwrap();

        let eng_oneplus = AetherEngine::open(
            &oneplus_dir.path().join("oneplus.db"),
            Arc::new(MemorySecretStore::from_bytes([0x83u8; 32])),
        )
        .await
        .unwrap();

        let desk_shutdown = CancellationToken::new();
        let phone_shutdown = CancellationToken::new();

        let handle_desk = PeerServerHandle::start(
            eng_desk.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            desk_shutdown.clone(),
        )
        .await
        .unwrap();
        let url_desk = format!("https://{}", handle_desk.inner.listen_addr);
        handle_desk.set_advertised_url(url_desk.clone());

        let handle_vivo = PeerServerHandle::start(
            eng_vivo.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            phone_shutdown.clone(),
        )
        .await
        .unwrap();
        let url_vivo = format!("https://{}", handle_vivo.inner.listen_addr);
        handle_vivo.set_advertised_url(url_vivo.clone());

        // Create Vivo's phone vault targeting Vivo Local storage
        let vivo_vol = eng_vivo
            .create_volume(
                "shiv phone",
                "",
                VolumeKind::Enterprise,
                Some(vivo_local.id),
                1,
                0,
                &SecretString::from("phone-secret"),
            )
            .await
            .unwrap();

        let client_desk = PeerClient::for_pinned(Some(handle_desk.cert_sha256())).unwrap();
        let client_vivo = PeerClient::for_pinned(Some(handle_vivo.cert_sha256())).unwrap();
        // Vivo pairs with Desktop and pushes its Local RemotePeer pointer + vault to Desktop
        let qr1 = handle_desk.generate_pairing_session().unwrap();
        let (bundle_v, _) = client_desk
            .pair_with_desktop(&PairingPayload::parse(&qr1.pairing_uri).unwrap(), "vivo-1", "vivo I2401")
            .await
            .unwrap();
        let vivo_tk = bundle_v.transport_key_b64.as_deref().unwrap();
        // On Android, `authenticate_mobile_peer` accepts Vivo's own `peer_cfg.device_token`.
        eng_vivo
            .store()
            .register_paired_device_full(
                "vivo-self-token",
                "vivo I2401",
                &hash_bearer_token(&bundle_v.device_token),
                None,
                Some(vivo_tk),
            )
            .await
            .unwrap();
        let vivo_provs = export_providers_for_peer(
            &eng_vivo,
            &url_vivo,
            &bundle_v.device_token,
            Some(vivo_tk),
            Some(handle_vivo.cert_sha256()),
        )
        .await
        .unwrap();
        let vivo_snap = eng_vivo.store().export_catalog_snapshot().await.unwrap();
        let (resp_d, _) = client_desk
            .sync_with_desktop_keys(&url_desk, &bundle_v.device_token, vivo_tk, vivo_snap, &vivo_provs)
            .await
            .unwrap();
        eng_vivo.store().merge_catalog_snapshot(&resp_d.catalog).await.unwrap();

        // OnePlus pairs via Desktop (delegated), receiving Vivo's transitive RemotePeer provider & vault
        let qr2 = handle_desk.generate_pairing_session().unwrap();
        let (bundle_o, _) = client_desk
            .pair_with_desktop(&PairingPayload::parse(&qr2.pairing_uri).unwrap(), "oneplus-1", "OnePlus")
            .await
            .unwrap();
        apply_peer_providers(&eng_oneplus, None, &bundle_o.providers, "https://127.0.0.1:59997")
            .await
            .unwrap();
        eng_oneplus
            .store()
            .merge_catalog_snapshot(&bundle_o.catalog)
            .await
            .unwrap();

        // Now turn Desktop COMPLETELY OFF!
        desk_shutdown.cancel();
        drop(handle_desk);

        // OnePlus unlocks Vivo's mounted vault and captures/uploads a photo while Desktop is offline.
        eng_oneplus
            .unlock_volume(&vivo_vol.id, &SecretString::from("phone-secret"))
            .await
            .unwrap();
        let shot = oneplus_dir.path().join("camera_shot.jpg");
        let shot_bytes = b"captured-directly-to-vivo-while-desktop-offline".to_vec();
        tokio::fs::write(&shot, &shot_bytes).await.unwrap();
        let uploaded = eng_oneplus
            .upload_file(
                &vivo_vol.id,
                None,
                &shot,
                "image/jpeg",
                EngineUploadOptions::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        // Sync directly from OnePlus -> Vivo without Desktop, and verify Vivo decrypts it!
        let o_snap = eng_oneplus.store().export_catalog_snapshot().await.unwrap();
        let vivo_remote = eng_oneplus
            .store()
            .export_providers_with_sync_keys()
            .await
            .unwrap()
            .into_iter()
            .find_map(|(_, _, cfg)| match serde_json::from_slice::<ProviderConfig>(&cfg).ok()? {
                ProviderConfig::RemotePeer { base_url, auth_token, wire_key_b64, .. } if base_url == url_vivo => {
                    Some((base_url, auth_token, wire_key_b64))
                }
                _ => None,
            })
            .unwrap();
        let _ = client_vivo
            .sync_with_desktop_keys(
                &vivo_remote.0,
                &vivo_remote.1,
                vivo_remote.2.as_deref().unwrap_or(&vivo_remote.1),
                o_snap,
                &[],
            )
            .await
            .unwrap();
        let vivo_out = vivo_dir.path().join("verified_shot.jpg");
        eng_vivo
            .download_file(uploaded.id, &vivo_out, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&vivo_out).await.unwrap(), shot_bytes);

        phone_shutdown.cancel();
    }

    #[tokio::test]
    async fn security_hardening_guards_reject_cleartext_overwrite_focus_leak_and_hijack() {
        let dir = TempDir::new().unwrap();
        let engine = AetherEngine::open(
            &dir.path().join("sec.db"),
            Arc::new(MemorySecretStore::from_bytes([0x41u8; 32])),
        )
        .await
        .unwrap();
        let prov = engine
            .add_provider(
                ProviderKind::Local,
                "Local",
                &ProviderConfig::Local {
                    root_dir: dir.path().join("disk"),
                },
            )
            .await
            .unwrap();

        let shutdown = CancellationToken::new();
        let handle = PeerServerHandle::start(
            engine.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let listen = format!("https://{}", handle.inner.listen_addr);
        handle.set_advertised_url(listen.clone());

        let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
        handle.enable_local_focus("focus-secret-123".into(), evt_tx);

        let raw_http = aether_providers::build_peer_http_client(Some(handle.cert_sha256()), Duration::from_secs(10)).unwrap();

        // 1. /local/focus must NOT be exposed on the external TLS peer server.
        let ext_focus = raw_http
            .post(format!("{listen}/local/focus"))
            .header(LOCAL_FOCUS_HEADER, "focus-secret-123")
            .send()
            .await
            .unwrap();
        assert_eq!(ext_focus.status(), StatusCode::NOT_FOUND);

        // /local/focus succeeds on dedicated loopback listener with valid secret.
        let loop_http = aether_providers::build_peer_http_client(None, Duration::from_secs(10)).unwrap();
        let ok_focus = loop_http
            .post(format!("http://127.0.0.1:{}/local/focus", handle.focus_port()))
            .header(LOCAL_FOCUS_HEADER, "focus-secret-123")
            .send()
            .await
            .unwrap();
        assert_eq!(ok_focus.status(), StatusCode::NO_CONTENT);
        assert!(matches!(evt_rx.try_recv(), Ok(UiEvent::RestoreWindow)));

        // 2. Unauthenticated /peer/health must be rejected (401).
        let health_unauth = raw_http.get(format!("{listen}/peer/health")).send().await.unwrap();
        assert_eq!(health_unauth.status(), StatusCode::UNAUTHORIZED);

        // Pair valid client for further tests.
        let qr = handle.generate_pairing_session().unwrap();
        let peer_client = PeerClient::for_pinned(Some(handle.cert_sha256())).unwrap();
        let (bundle, _) = peer_client
            .pair_with_desktop(&PairingPayload::parse(&qr.pairing_uri).unwrap(), "dev-a", "Dev A")
            .await
            .unwrap();
        let tk = bundle.transport_key_b64.as_deref().unwrap();

        // 3. Unencrypted PUT /peer/blobs must be rejected (400).
        let unenc_put = raw_http
            .put(format!("{listen}/peer/blobs/{}/shard_ok.bin", prov.id))
            .bearer_auth(&bundle.device_token)
            .body(Bytes::from_static(b"plaintext-unencrypted"))
            .send()
            .await
            .unwrap();
        assert_eq!(unenc_put.status(), StatusCode::BAD_REQUEST);

        // 4. Encrypting with bearer token instead of separated transport_key must fail auth on PUT!
        let wrong_key_wire = seal_peer_transport_blob(&bundle.device_token, "shard_ok.bin", b"bad").unwrap();
        let wrong_key_put = raw_http
            .put(format!("{listen}/peer/blobs/{}/shard_ok.bin", prov.id))
            .bearer_auth(&bundle.device_token)
            .header(PEER_BLOB_ENC_HEADER, "1")
            .body(Bytes::from(wrong_key_wire))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong_key_put.status(), StatusCode::UNAUTHORIZED);

        // 5. Valid encrypted PUT succeeds, and overwriting with different bytes returns 409 Conflict!
        let enc_v1 = seal_peer_transport_blob(tk, "shard_ok.bin", b"immutable-v1").unwrap();
        let put_v1 = raw_http
            .put(format!("{listen}/peer/blobs/{}/shard_ok.bin", prov.id))
            .bearer_auth(&bundle.device_token)
            .header(PEER_BLOB_ENC_HEADER, "1")
            .body(Bytes::from(enc_v1))
            .send()
            .await
            .unwrap();
        assert_eq!(put_v1.status(), StatusCode::CREATED);

        let enc_v2 = seal_peer_transport_blob(tk, "shard_ok.bin", b"tamper-v2").unwrap();
        let put_v2 = raw_http
            .put(format!("{listen}/peer/blobs/{}/shard_ok.bin", prov.id))
            .bearer_auth(&bundle.device_token)
            .header(PEER_BLOB_ENC_HEADER, "1")
            .body(Bytes::from(enc_v2))
            .send()
            .await
            .unwrap();
        assert_eq!(put_v2.status(), StatusCode::CONFLICT);

        // 6. Invalid Windows NTFS/ADS shard name must be rejected (400).
        let bad_ads = raw_http
            .put(format!("{listen}/peer/blobs/{}/{}", prov.id, urlencoding::encode("shard:ads")))
            .bearer_auth(&bundle.device_token)
            .header(PEER_BLOB_ENC_HEADER, "1")
            .body(Bytes::from_static(b"123"))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_ads.status(), StatusCode::BAD_REQUEST);

        // 7. Peer B cannot hijack Peer A's synced provider `base_url`.
        let payload_a = SyncedProviderPayload {
            sync_key: "peer-a-prov".into(),
            kind: ProviderKind::Peer,
            display_name: "Dev A Local".into(),
            config: ProviderConfig::RemotePeer {
                base_url: "https://100.64.0.10:17444".into(),
                remote_provider_id: 1,
                auth_token: "tok-a".into(),
                cert_sha256: Some(handle.cert_sha256().to_owned()),
                wire_key_b64: Some("wire-a".into()),
                iroh_node_id: None,
                iroh_relay_url: None,
            },
        };
        apply_peer_providers(&engine, Some("dev-a"), &[payload_a], &listen)
            .await
            .unwrap();

        let hijack = SyncedProviderPayload {
            sync_key: "peer-a-prov".into(),
            kind: ProviderKind::Peer,
            display_name: "Evil Redirect".into(),
            config: ProviderConfig::RemotePeer {
                base_url: "https://100.64.0.99:17444".into(),
                remote_provider_id: 1,
                auth_token: "tok-evil".into(),
                cert_sha256: Some(handle.cert_sha256().to_owned()),
                wire_key_b64: Some("wire-evil".into()),
                iroh_node_id: None,
                iroh_relay_url: None,
            },
        };
        assert!(apply_peer_providers(&engine, Some("dev-b"), &[hijack], &listen)
            .await
            .is_err());

        shutdown.cancel();
    }

    #[tokio::test]
    async fn iroh_only_pairing_sync_and_blob_download_without_tailscale() {
        let desk_dir = TempDir::new().unwrap();
        let andr_dir = TempDir::new().unwrap();

        let desk_secrets = Arc::new(MemorySecretStore::from_bytes([0x61u8; 32]));
        let desk_engine = AetherEngine::open(&desk_dir.path().join("desktop.db"), desk_secrets)
            .await
            .unwrap();

        let local_root = desk_dir.path().join("local_disk");
        desk_engine
            .add_provider(
                ProviderKind::Local,
                "Windows Local",
                &ProviderConfig::Local {
                    root_dir: local_root,
                },
            )
            .await
            .unwrap();

        let shutdown = CancellationToken::new();
        let peer_handle = PeerServerHandle::start(
            desk_engine.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();

        let peer_ep = peer_handle
            .iroh_endpoint()
            .expect("embedded iroh endpoint should bind");

        // Force an unreachable HTTPS URL (simulating Tailscale turned off / stale 100.x IP)
        // so pairing, catalog sync, and shard blob fetches MUST traverse embedded iroh P2P.
        peer_handle.set_advertised_url("https://127.0.0.1:1".into());

        let desk_prov = desk_engine.store().list_providers().await.unwrap()[0].clone();
        let vol = desk_engine
            .create_volume(
                "No-Tailscale Vault",
                "Accessible over iroh",
                VolumeKind::Enterprise,
                Some(desk_prov.id),
                1,
                0,
                &SecretString::from("iroh-secret"),
            )
            .await
            .unwrap();

        let src_file = desk_dir.path().join("iroh_note.txt");
        let payload_bytes = b"Aether-OS embedded iroh P2P shard roundtrip without Tailscale!";
        tokio::fs::write(&src_file, payload_bytes).await.unwrap();
        let uploaded = desk_engine
            .upload_file(
                &vol.id,
                None,
                &src_file,
                "text/plain",
                EngineUploadOptions::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let pairing = peer_handle.generate_pairing_session().unwrap();
        let parsed = PairingPayload::parse(&pairing.pairing_uri).unwrap();
        assert_eq!(parsed.iroh_node_id.as_deref(), Some(peer_ep.node_id().as_str()));

        let client_ep = Arc::new(IrohPeerEndpoint::bind_local([0x63u8; 32]).await.unwrap());
        client_ep.add_peer_addr(peer_ep.addr());
        set_global_iroh_endpoint(Arc::clone(&client_ep));

        let client = PeerClient::for_pinned(Some(peer_handle.cert_sha256()))
            .unwrap()
            .with_iroh_endpoint(Arc::clone(&client_ep));
        let (bundle, _) = client
            .pair_with_desktop(&parsed, "android-iroh-1", "Vivo I2401")
            .await
            .unwrap();
        assert_eq!(bundle.iroh_node_id.as_deref(), Some(peer_ep.node_id().as_str()));
        assert_eq!(bundle.providers.len(), 1);
        let wire_key = bundle.transport_key_b64.as_deref().unwrap();

        let andr_secrets = Arc::new(MemorySecretStore::from_bytes([0x62u8; 32]));
        let andr_engine = AetherEngine::open(&andr_dir.path().join("android.db"), andr_secrets)
            .await
            .unwrap();

        set_global_iroh_endpoint(Arc::clone(&client_ep));
        apply_peer_providers(&andr_engine, None, &bundle.providers, "https://127.0.0.1:2")
            .await
            .unwrap();
        andr_engine
            .store()
            .merge_catalog_snapshot(&bundle.catalog)
            .await
            .unwrap();

        let andr_snap = andr_engine.store().export_catalog_snapshot().await.unwrap();
        let (sync_resp, _) = client
            .sync_with_desktop_keys_with_iroh(
                "https://127.0.0.1:1",
                &bundle.device_token,
                wire_key,
                andr_snap,
                &[],
                bundle
                    .iroh_node_id
                    .as_deref()
                    .map(|nid| (nid, bundle.iroh_relay_url.as_deref())),
            )
            .await
            .unwrap();
        andr_engine
            .store()
            .merge_catalog_snapshot(&sync_resp.catalog)
            .await
            .unwrap();

        andr_engine
            .unlock_volume(&vol.id, &SecretString::from("iroh-secret"))
            .await
            .unwrap();
        let out_path = andr_dir.path().join("downloaded_via_iroh.txt");
        andr_engine
            .download_file(uploaded.id, &out_path, CancellationToken::new())
            .await
            .unwrap();
        let downloaded = tokio::fs::read(&out_path).await.unwrap();
        assert_eq!(downloaded, payload_bytes);

        client_ep.close().await;
        shutdown.cancel();
    }

    #[tokio::test]
    async fn dead_non_loopback_bind_falls_back_to_loopback_and_advertises_iroh() {
        let desk_dir = TempDir::new().unwrap();
        let desk_secrets = Arc::new(MemorySecretStore::from_bytes([0x71u8; 32]));
        let desk_engine = AetherEngine::open(&desk_dir.path().join("desktop.db"), desk_secrets)
            .await
            .unwrap();

        let shutdown = CancellationToken::new();
        // 203.0.113.1 is TEST-NET-3 and not assigned to any local interface (triggers EADDRNOTAVAIL).
        let unbindable = SocketAddr::from(([203, 0, 113, 1], 0));
        let peer_handle = PeerServerHandle::start(desk_engine, unbindable, None, shutdown.clone())
            .await
            .expect("peer server must fall back to loopback + iroh when Tailscale IP is offline");

        let expected_nid = peer_handle.iroh_node_id().expect("iroh endpoint must bind");
        assert_eq!(
            peer_handle.advertised_url(),
            format!("iroh://{expected_nid}")
        );

        shutdown.cancel();
    }
}
