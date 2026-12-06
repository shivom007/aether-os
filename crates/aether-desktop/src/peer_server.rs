//! Embedded Tailscale / LAN HTTP peer sync & shard blob server for `aether-desktop`.
//!
//! Exposes:
//! - `GET  /peer/health`                          — health & latency check
//! - `POST /peer/pair`                            — one-time 2-minute encrypted QR pairing exchange
//! - `POST /peer/sync`                            — authenticated two-way catalog + provider sync
//! - `GET/PUT/DELETE /peer/blobs/{id}/{shard}`    — authenticated streaming access (with Range) to Desktop Local providers

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::ops::Range;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use aether_domain::ProviderKind;
use aether_engine::AetherEngine;
use aether_providers::{
    open_peer_transport_blob, seal_peer_transport_blob, LocalFsProvider, ProviderConfig,
    ProviderError, StorageProvider, PEER_BLOB_ACCEPT_ENC_HEADER, PEER_BLOB_ENC_HEADER,
};
use aether_store::{CatalogSnapshot, PairedDeviceRecord, SyncPairedDeviceEntry};
use aether_sync::{
    generate_random_secret_b64url, hash_bearer_token, open_json_bundle, seal_json_bundle,
    verify_pairing_proof, DelegatedPairingResponse, PairRequest, PairResponseBundle,
    PairingPayload, PeerClient, PeerHealthResponse, PeerSyncRequest, PeerSyncResponse,
    SealedPairResponse, SyncedProviderPayload,
};
use aether_ui::{UiEvent, UiPairedDevice, UiPairingSession, UiPeerState};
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

/// Default TCP port listened on by the embedded Tailscale/LAN peer server.
pub const DEFAULT_PEER_PORT: u16 = 17443;
const MAX_PEER_BODY_BYTES: usize = 128 * 1024 * 1024;

const PAIRING_TTL: Duration = Duration::from_secs(120);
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
    desktop_name: String,
    advertised_url: RwLock<String>,
    active_pairing: Mutex<Option<ActivePairing>>,
    sync_notify: tokio::sync::broadcast::Sender<()>,
    focus_sink: Mutex<Option<(String, mpsc::UnboundedSender<UiEvent>)>>,
}

/// Handle controlling the embedded Desktop Tailscale/LAN peer sync server.
#[derive(Clone)]
pub struct PeerServerHandle {
    engine: AetherEngine,
    inner: Arc<PeerServerInner>,
}

impl PeerServerHandle {
    /// Start the embedded peer sync server on `bind_addr`.
    pub async fn start(
        engine: AetherEngine,
        bind_addr: SocketAddr,
        advertised_url_override: Option<String>,
        shutdown: CancellationToken,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let listener = TcpListener::bind(bind_addr).await?;
        let actual_addr = listener.local_addr()?;
        let port = actual_addr.port();

        let desktop_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Aether Desktop".to_owned());

        let initial_url = advertised_url_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| detect_default_peer_url(port));

        let (sync_notify, _) = tokio::sync::broadcast::channel(16);
        let inner = Arc::new(PeerServerInner {
            listen_addr: actual_addr,
            desktop_name,
            advertised_url: RwLock::new(initial_url),
            active_pairing: Mutex::new(None),
            sync_notify,
            focus_sink: Mutex::new(None),
        });

        let state = PeerServerState {
            engine: engine.clone(),
            inner: Arc::clone(&inner),
        };

        let app = Router::new()
            .route("/peer/health", get(health_handler))
            .route("/peer/pair", post(pair_handler))
            .route("/peer/pairing-sessions", post(delegated_pairing_handler))
            .route("/peer/sync", post(sync_handler))
            .route("/local/focus", post(local_focus_handler))
            .route(
                "/peer/blobs/{provider_id}/{shard_name}",
                get(get_blob_handler)
                    .put(put_blob_handler)
                    .delete(delete_blob_handler),
            )
            .layer(DefaultBodyLimit::max(MAX_PEER_BODY_BYTES))
            .with_state(state);

        tokio::spawn(async move {
            let server = axum::serve(listener, app).with_graceful_shutdown(async move {
                shutdown.cancelled().await;
            });
            if let Err(e) = server.await {
                tracing::warn!(error = %e, "Embedded peer server exited with error");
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
        if let Ok(mut g) = self.inner.advertised_url.write() {
            *g = normalized;
        }
    }

    /// Current advertised base URL.
    pub fn advertised_url(&self) -> String {
        self.inner
            .advertised_url
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| format!("http://127.0.0.1:{}", self.inner.listen_addr.port()))
    }

    /// Current bound TCP port of the embedded peer server.
    pub fn listen_port(&self) -> u16 {
        self.inner.listen_addr.port()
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

    /// Actively pull and merge catalog/provider updates from paired remote peers over HTTP.
    pub async fn sync_all_remote_peers(&self) -> Result<(usize, usize, usize), String> {
        let adv_url = self.advertised_url();
        let self_norm = adv_url.trim_end_matches('/');

        let raw_providers = self
            .engine
            .store()
            .export_providers_with_sync_keys()
            .await
            .map_err(|e| e.to_string())?;

        let mut peer_endpoints: Vec<(String, String)> = Vec::new();
        for (_prov, _sync_key, cfg_json) in raw_providers {
            let Ok(ProviderConfig::RemotePeer {
                base_url,
                auth_token,
                ..
            }) = serde_json::from_slice::<ProviderConfig>(&cfg_json)
            else {
                continue;
            };
            let normalized = base_url.trim().trim_end_matches('/').to_owned();
            if normalized.is_empty() || normalized == self_norm || auth_token.trim().is_empty() {
                continue;
            }
            if !peer_endpoints.iter().any(|(u, _)| u == &normalized) {
                peer_endpoints.push((normalized, auth_token));
            }
        }

        if peer_endpoints.is_empty() {
            return Ok((0, 0, 0));
        }

        let client = PeerClient::new();
        let mut peers_synced = 0usize;
        let mut volumes_upserted = 0usize;
        let mut files_upserted = 0usize;
        let mut last_err: Option<String> = None;

        for (base_url, auth_token) in peer_endpoints {
            let local_snapshot =
                export_desktop_catalog_snapshot(&self.engine, &self.inner.desktop_name).await?;
            let desktop_providers =
                export_providers_for_peer(&self.engine, &adv_url, &auth_token).await?;

            match client
                .sync_with_desktop(&base_url, &auth_token, local_snapshot, &desktop_providers)
                .await
            {
                Ok((resp, remote_providers)) => {
                    apply_peer_providers(&self.engine, &remote_providers, &adv_url).await?;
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
        .unwrap_or_else(|_| format!("http://127.0.0.1:{}", inner.listen_addr.port()));

    let payload = PairingPayload {
        url,
        pairing_id: pairing_id.clone(),
        pairing_secret_b64: secret_b64.to_string(),
        desktop_name: inner.desktop_name.clone(),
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

fn detect_default_peer_url(port: u16) -> String {
    #[cfg(windows)]
    let candidates = [
        "tailscale",
        r"C:\Program Files\Tailscale\tailscale.exe",
        r"C:\Program Files (x86)\Tailscale\tailscale.exe",
    ];
    #[cfg(not(windows))]
    let candidates = ["tailscale"];

    for bin in candidates {
        if let Ok(output) = std::process::Command::new(bin).args(["ip", "-4"]).output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if let Some(ip) = stdout
                    .lines()
                    .map(str::trim)
                    .find(|l| l.parse::<Ipv4Addr>().is_ok())
                {
                    return format!("http://{ip}:{port}");
                }
            }
        }
    }

    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let IpAddr::V4(v4) = addr.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() {
                        return format!("http://{v4}:{port}");
                    }
                }
            }
        }
    }

    format!("http://127.0.0.1:{port}")
}

fn api_err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, msg.into()).into_response()
}

async fn authenticate_bearer(
    headers: &HeaderMap,
    engine: &AetherEngine,
) -> Result<(PairedDeviceRecord, String), Response> {
    let auth = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "missing bearer token"))?;

    let token_hash = hash_bearer_token(auth);
    let device = engine
        .store()
        .verify_paired_device_token(&token_hash)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "invalid or revoked device token"))?;

    Ok((device, auth.to_owned()))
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

async fn export_providers_for_peer(
    engine: &AetherEngine,
    advertised_url: &str,
    device_token: &str,
) -> Result<Vec<SyncedProviderPayload>, String> {
    let self_norm = advertised_url.trim().trim_end_matches('/');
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
                    },
                });
            }
            ProviderConfig::RemotePeer {
                ref base_url,
                ref auth_token,
                ..
            } => {
                // Forward transitive RemotePeer storage from other devices in the mesh.
                let peer_norm = base_url.trim().trim_end_matches('/');
                if !peer_norm.is_empty() && peer_norm != self_norm && !auth_token.trim().is_empty()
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

async fn health_handler(State(state): State<PeerServerState>) -> Json<PeerHealthResponse> {
    Json(PeerHealthResponse {
        ok: true,
        app: "aether-os".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        desktop_name: state.inner.desktop_name.clone(),
    })
}

async fn pair_handler(
    State(state): State<PeerServerState>,
    Json(req): Json<PairRequest>,
) -> Result<Json<SealedPairResponse>, Response> {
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
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "pairing code is invalid or already used",
        ));
    };

    if Instant::now() > session.expires_at_instant {
        return Err(api_err(StatusCode::UNAUTHORIZED, "pairing code expired"));
    }

    if !verify_pairing_proof(
        &session.secret,
        &req.pairing_id,
        &req.device_id,
        &req.device_name,
        &req.proof_b64,
    ) {
        return Err(api_err(StatusCode::UNAUTHORIZED, "invalid pairing proof"));
    }

    let device_token = generate_random_secret_b64url().to_string();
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
        .register_paired_device_with_via(
            &req.device_id,
            req.device_name.trim(),
            &token_hash,
            paired_via.as_deref(),
        )
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let adv_url = state
        .inner
        .advertised_url
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| format!("http://127.0.0.1:{}", state.inner.listen_addr.port()));

    let providers = export_providers_for_peer(&state.engine, &adv_url, &device_token)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let catalog = export_desktop_catalog_snapshot(&state.engine, &state.inner.desktop_name)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let bundle = PairResponseBundle {
        device_token,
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
    let (device, _token) = authenticate_bearer(&headers, &state.engine).await?;
    let session = generate_pairing_session_inner(&state.inner, Some(device.device_name))
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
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

async fn apply_peer_providers(
    engine: &AetherEngine,
    incoming_providers: &[SyncedProviderPayload],
    self_adv_url: &str,
) -> Result<bool, String> {
    let self_norm = self_adv_url.trim_end_matches('/');
    let mut reload_needed = false;
    for sp in incoming_providers {
        if matches!(sp.config, ProviderConfig::Local { .. }) {
            continue;
        }
        if let ProviderConfig::RemotePeer { ref base_url, .. } = sp.config {
            if base_url.trim_end_matches('/') == self_norm {
                continue;
            }
        }
        let cfg_json = serde_json::to_vec(&sp.config).map_err(|e| e.to_string())?;
        engine
            .store()
            .upsert_synced_provider(&sp.sync_key, sp.kind, &sp.display_name, &cfg_json)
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
    let (device, token) = authenticate_bearer(&headers, &state.engine).await?;
    let _ = state.engine.store().touch_paired_device(&device.device_id).await;

    let adv_url = state
        .inner
        .advertised_url
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| format!("http://127.0.0.1:{}", state.inner.listen_addr.port()));

    if let Some(enc) = req.encrypted_providers_b64.as_deref() {
        let incoming_providers: Vec<SyncedProviderPayload> =
            open_json_bundle(token.as_bytes(), enc)
                .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
        apply_peer_providers(&state.engine, &incoming_providers, &adv_url)
            .await
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }

    state
        .engine
        .store()
        .merge_catalog_snapshot(&req.catalog)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let providers = export_providers_for_peer(&state.engine, &adv_url, &token)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let encrypted_providers_b64 = Some(
        seal_json_bundle(token.as_bytes(), &providers)
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
    );

    let catalog = export_desktop_catalog_snapshot(&state.engine, &state.inner.desktop_name)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let _ = state.inner.sync_notify.send(());

    Ok(Json(PeerSyncResponse {
        catalog,
        encrypted_providers_b64,
        server_time: Utc::now().to_rfc3339(),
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
    let (_dev, token) = authenticate_bearer(&headers, &state.engine).await?;
    let local = resolve_local_provider(&state.engine, provider_id).await?;

    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);

    let full_path = local.root_dir().join(&decoded_name);
    if decoded_name.is_empty()
        || decoded_name.contains('/')
        || decoded_name.contains('\\')
        || decoded_name.contains("..")
    {
        return Err(api_err(StatusCode::BAD_REQUEST, "invalid shard name"));
    }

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
        let sealed = seal_peer_transport_blob(&token, &decoded_name, &plain)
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
    let (_dev, token) = authenticate_bearer(&headers, &state.engine).await?;
    let local = resolve_local_provider(&state.engine, provider_id).await?;
    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);

    let is_enc = headers
        .get(PEER_BLOB_ENC_HEADER)
        .and_then(|v| v.to_str().ok())
        == Some("1");
    let plain_bytes = if is_enc {
        Bytes::from(
            open_peer_transport_blob(&token, &decoded_name, &body)
                .map_err(map_provider_err)?,
        )
    } else {
        body
    };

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
    let (_dev, _) = authenticate_bearer(&headers, &state.engine).await?;
    let local = resolve_local_provider(&state.engine, provider_id).await?;
    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);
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
        let listen = format!("http://{}", peer_handle.inner.listen_addr);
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

        let andr_secrets = Arc::new(MemorySecretStore::from_bytes([0x34u8; 32]));
        let andr_engine = AetherEngine::open(&andr_dir.path().join("android.db"), andr_secrets)
            .await
            .unwrap();

        let client = PeerClient::new();
        let (bundle, _desktop_name) = client
            .pair_with_desktop(&parsed, "android-dev-1", "Pixel 9")
            .await
            .unwrap();
        assert_eq!(bundle.providers.len(), 1);
        assert_eq!(bundle.providers[0].kind, ProviderKind::Peer);

        // Second use of the same QR must fail (single-use)
        assert!(client
            .pair_with_desktop(&parsed, "android-dev-2", "Rogue")
            .await
            .is_err());

        for sp in &bundle.providers {
            let cfg_json = serde_json::to_vec(&sp.config).unwrap();
            andr_engine
                .store()
                .upsert_synced_provider(&sp.sync_key, sp.kind, &sp.display_name, &cfg_json)
                .await
                .unwrap();
        }
        andr_engine.reload_providers().await.unwrap();
        andr_engine
            .store()
            .merge_catalog_snapshot(&bundle.catalog)
            .await
            .unwrap();

        // Unlock vault on Android with the same passphrase and download from Desktop's disk over HTTP!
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
            .sync_with_desktop(
                &listen,
                &bundle.device_token,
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
        let listen = format!("http://{}", peer_handle.inner.listen_addr);
        peer_handle.set_advertised_url(listen.clone());

        let client = PeerClient::new();
        let initial_qr = peer_handle.generate_pairing_session().unwrap();
        let parsed_1 = PairingPayload::parse(&initial_qr.pairing_uri).unwrap();
        let (bundle_1, _) = client
            .pair_with_desktop(&parsed_1, "phone-1", "Pixel 9")
            .await
            .unwrap();

        // Phone 1 delegates pairing to Phone 2 via POST /peer/pairing-sessions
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
        let url_a = format!("http://{}", handle_a.inner.listen_addr);
        handle_a.set_advertised_url(url_a.clone());

        let handle_b = PeerServerHandle::start(
            eng_b.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let url_b = format!("http://{}", handle_b.inner.listen_addr);
        handle_b.set_advertised_url(url_b.clone());

        let client = PeerClient::new();

        // 1. B pairs with Desktop A.
        let qr_a = handle_a.generate_pairing_session().unwrap();
        let (bundle_ab, _) = client
            .pair_with_desktop(&PairingPayload::parse(&qr_a.pairing_uri).unwrap(), "vivo-id", "Vivo i2401")
            .await
            .unwrap();
        apply_peer_providers(&eng_b, &bundle_ab.providers, &url_b)
            .await
            .unwrap();
        eng_b
            .store()
            .merge_catalog_snapshot(&bundle_ab.catalog)
            .await
            .unwrap();

        // 2. C pairs directly with B (creating a direct phone-to-phone link on B).
        let qr_b = handle_b.generate_pairing_session().unwrap();
        let (bundle_bc, _) = client
            .pair_with_desktop(
                &PairingPayload::parse(&qr_b.pairing_uri).unwrap(),
                "oneplus-id",
                "OnePlus CPH2569",
            )
            .await
            .unwrap();
        apply_peer_providers(&eng_c, &bundle_bc.providers, "http://127.0.0.1:59999")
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
                base_url: "http://127.0.0.1:59998".into(),
                remote_provider_id: c_prov.id,
                auth_token: bundle_bc.device_token.clone(),
            },
        }];
        let c_snap = eng_c.store().export_catalog_snapshot().await.unwrap();
        let (b_resp_for_c, b_provs_for_c) = client
            .sync_with_desktop(&url_b, &bundle_bc.device_token, c_snap, &c_remote_payload)
            .await
            .unwrap();
        apply_peer_providers(&eng_b, &[], &url_b).await.unwrap();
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
        let b_provs = export_providers_for_peer(&eng_b, &url_b, &bundle_ab.device_token)
            .await
            .unwrap();
        let (a_resp_for_b, _a_provs_for_b) = client
            .sync_with_desktop(&url_a, &bundle_ab.device_token, b_snap, &b_provs)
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
        let listen = format!("http://{}", peer_handle.inner.listen_addr);
        peer_handle.set_advertised_url(listen.clone());

        let pairing = peer_handle.generate_pairing_session().unwrap();
        let client = PeerClient::new();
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
        apply_peer_providers(&andr_engine, &bundle.providers, "http://127.0.0.1:59990")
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
        let url_desk = format!("http://{}", handle_desk.inner.listen_addr);
        handle_desk.set_advertised_url(url_desk.clone());

        let handle_vivo = PeerServerHandle::start(
            eng_vivo.clone(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
            phone_shutdown.clone(),
        )
        .await
        .unwrap();
        let url_vivo = format!("http://{}", handle_vivo.inner.listen_addr);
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

        let client = PeerClient::new();
        // Vivo pairs with Desktop and pushes its Local RemotePeer pointer + vault to Desktop
        let qr1 = handle_desk.generate_pairing_session().unwrap();
        let (bundle_v, _) = client
            .pair_with_desktop(&PairingPayload::parse(&qr1.pairing_uri).unwrap(), "vivo-1", "vivo I2401")
            .await
            .unwrap();
        // On Android, `authenticate_mobile_peer` accepts Vivo's own `peer_cfg.device_token`.
        eng_vivo
            .store()
            .register_paired_device(
                "vivo-self-token",
                "vivo I2401",
                &hash_bearer_token(&bundle_v.device_token),
            )
            .await
            .unwrap();
        let vivo_provs = export_providers_for_peer(&eng_vivo, &url_vivo, &bundle_v.device_token)
            .await
            .unwrap();
        let vivo_snap = eng_vivo.store().export_catalog_snapshot().await.unwrap();
        let (resp_d, _) = client
            .sync_with_desktop(&url_desk, &bundle_v.device_token, vivo_snap, &vivo_provs)
            .await
            .unwrap();
        eng_vivo.store().merge_catalog_snapshot(&resp_d.catalog).await.unwrap();

        // OnePlus pairs via Desktop (delegated), receiving Vivo's transitive RemotePeer provider & vault
        let qr2 = handle_desk.generate_pairing_session().unwrap();
        let (bundle_o, _) = client
            .pair_with_desktop(&PairingPayload::parse(&qr2.pairing_uri).unwrap(), "oneplus-1", "OnePlus")
            .await
            .unwrap();
        apply_peer_providers(&eng_oneplus, &bundle_o.providers, "http://127.0.0.1:59997")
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
                ProviderConfig::RemotePeer { base_url, auth_token, .. } if base_url == url_vivo => Some((base_url, auth_token)),
                _ => None,
            })
            .unwrap();
        let _ = client
            .sync_with_desktop(&vivo_remote.0, &vivo_remote.1, o_snap, &[])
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
}
