//! Unified pure-Rust `AetherEngine` + Tailscale Peer Sync JNI bridge for Android.
//!
//! All methods expose JSON envelopes `{"ok":true,"data":...}` or `{"ok":false,"error":"..."}`
//! so Rust never panics across the JNI boundary.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aether_domain::{JobStatus, JobType, ProviderKind, VolumeId, VolumeKind};
use aether_engine::{AetherEngine, TransferKind, TransferStage, UploadOptions};
use aether_media::{AetherSeekableStream, LocalRangeBridge};
use aether_providers::{
    bytes_to_stream, exchange_oauth_code, has_builtin_oauth_credentials, is_loopback_endpoint_url,
    open_peer_transport_blob, resolve_oauth_client_credentials, seal_peer_transport_blob,
    set_global_iroh_endpoint, start_pkce_loopback, validate_endpoint_url, validate_shard_name,
    IrohPeerEndpoint, LocalFsProvider, OAuthProviderKind, PeerTlsIdentity, ProviderConfig,
    ProviderError, StorageProvider, PEER_BLOB_ACCEPT_ENC_HEADER, PEER_BLOB_ENC_HEADER,
};
use aether_store::{CatalogSnapshot, MemorySecretStore, PeerConfigRecord, SyncPairedDeviceEntry};
use aether_sync::{
    generate_random_secret_b64url, hash_bearer_token, load_or_create_iroh_endpoint,
    load_or_create_node_tls_identity, open_json_bundle, seal_json_bundle, serve_iroh_router,
    serve_tls_router, verify_pairing_proof, PairRequest, PairResponseBundle, PairingPayload,
    PeerClient, PeerHealthResponse, PeerSyncRequest, PeerSyncResponse, SealedPairResponse,
    SyncedProviderPayload,
};
use aether_vfs::{EncryptedWriteStaging, StagingId};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, State};
use axum::http::header::{
    ACCEPT_RANGES, AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;
use secrecy::SecretString;
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

const DEFAULT_MOBILE_PEER_PORT: u16 = 17444;
const MOBILE_PAIRING_TTL: Duration = Duration::from_secs(120);
const MAX_MOBILE_PEER_BODY_BYTES: usize = 128 * 1024 * 1024;
const PAIRING_MAX_FAILURES: u32 = 5;
const PAIRING_LOCKOUT_DURATION: Duration = Duration::from_secs(60);

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static ENGINE_STATE: OnceLock<Mutex<Option<AndroidEngineState>>> = OnceLock::new();

#[derive(Debug, Clone, Serialize)]
struct OAuthStatusDto {
    state: String,
    message: String,
    authorize_url: Option<String>,
}

impl Default for OAuthStatusDto {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            message: String::new(),
            authorize_url: None,
        }
    }
}

#[derive(Clone)]
struct MobileActivePairing {
    pairing_id: String,
    secret: [u8; 32],
    expires_at_instant: std::time::Instant,
    host_name: String,
}

struct SafWriteStreamState {
    staging_id: StagingId,
    volume_id: VolumeId,
    parent_id: Option<i64>,
    file_name: String,
    mime_type: String,
    chunk_size: u64,
    written_bytes: u64,
}

struct RunningMobileServer {
    cancel: CancellationToken,
    bind_ip: IpAddr,
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

struct AndroidEngineState {
    engine: AetherEngine,
    shutdown: CancellationToken,
    active_bridge: Arc<AsyncMutex<Option<LocalRangeBridge>>>,
    oauth_status: Arc<Mutex<OAuthStatusDto>>,
    db_path: String,
    default_device_name: String,
    tls_identity: PeerTlsIdentity,
    iroh_endpoint: Option<Arc<IrohPeerEndpoint>>,
    peer_server_slot: Arc<AsyncMutex<Option<RunningMobileServer>>>,
    mobile_peer_port: Arc<AtomicU16>,
    mobile_peer_host: Arc<Mutex<Option<String>>>,
    mobile_allow_lan: Arc<std::sync::atomic::AtomicBool>,
    mobile_bound_loopback: Arc<std::sync::atomic::AtomicBool>,
    mobile_active_pairing: Arc<Mutex<Option<MobileActivePairing>>>,
    saf_read_streams: Arc<Mutex<HashMap<i64, AetherSeekableStream>>>,
    saf_write_staging: Arc<EncryptedWriteStaging>,
    saf_write_streams: Arc<Mutex<HashMap<i64, SafWriteStreamState>>>,
    next_saf_handle: Arc<AtomicI64>,
}

#[derive(Debug, Clone, Serialize)]
struct SafStreamHandleDto {
    handle: i64,
    file_name: String,
    mime_type: String,
    size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
struct SafWriteHandleDto {
    handle: i64,
    chunk_size: u64,
}

fn is_tailscale_ipv4_str(raw: &str) -> Option<Ipv4Addr> {
    let ip: Ipv4Addr = raw.trim().parse().ok()?;
    let o = ip.octets();
    if o[0] == 100 && (o[1] & 0xC0) == 64 {
        Some(ip)
    } else {
        None
    }
}

fn iroh_info_of(ep: Option<&Arc<IrohPeerEndpoint>>) -> Option<(String, Option<String>)> {
    ep.map(|e| (e.node_id(), e.relay_url()))
}

fn resolve_mobile_advertised_url(
    port: u16,
    peer_host: &Mutex<Option<String>>,
    allow_lan: bool,
    bound_loopback: bool,
    iroh_endpoint: Option<&Arc<IrohPeerEndpoint>>,
) -> Option<String> {
    if port == 0 {
        return None;
    }
    if !bound_loopback {
        if let Ok(guard) = peer_host.lock() {
            if let Some(host) = guard.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if is_tailscale_ipv4_str(host).is_some() || allow_lan {
                    return Some(format!("https://{host}:{port}"));
                }
            }
        }
    }
    iroh_endpoint
        .as_ref()
        .map(|ep| format!("iroh://{}", ep.node_id()))
}

fn get_mobile_peer_base_url() -> Option<String> {
    let guard = state_cell().lock().ok()?;
    let st = guard.as_ref()?;
    let port = st.mobile_peer_port.load(Ordering::Relaxed);
    let allow_lan = st.mobile_allow_lan.load(Ordering::Relaxed);
    let bound_loopback = st.mobile_bound_loopback.load(Ordering::Relaxed);
    resolve_mobile_advertised_url(
        port,
        &st.mobile_peer_host,
        allow_lan,
        bound_loopback,
        st.iroh_endpoint.as_ref(),
    )
}

fn set_mobile_peer_host(host: &str) {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(guard) = state_cell().lock() {
        if let Some(st) = guard.as_ref() {
            if let Ok(mut h) = st.mobile_peer_host.lock() {
                *h = Some(trimmed.to_owned());
            }
        }
    }
}

fn runtime() -> Result<&'static Runtime, String> {
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt);
    }
    let built = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build tokio runtime: {e}"))?;
    let _ = RUNTIME.set(built);
    RUNTIME
        .get()
        .ok_or_else(|| "runtime initialization race".to_owned())
}

fn state_cell() -> &'static Mutex<Option<AndroidEngineState>> {
    ENGINE_STATE.get_or_init(|| Mutex::new(None))
}

#[allow(clippy::type_complexity)]
fn get_engine_snapshot() -> Result<
    (
        AetherEngine,
        Arc<AsyncMutex<Option<LocalRangeBridge>>>,
        Arc<Mutex<OAuthStatusDto>>,
        String,
    ),
    String,
> {
    let guard = state_cell()
        .lock()
        .map_err(|_| "engine state lock poisoned".to_owned())?;
    let st = guard
        .as_ref()
        .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
    Ok((
        st.engine.clone(),
        Arc::clone(&st.active_bridge),
        Arc::clone(&st.oauth_status),
        st.db_path.clone(),
    ))
}

fn ok_json<T: Serialize>(data: &T) -> String {
    #[derive(Serialize)]
    struct Envelope<'a, T> {
        ok: bool,
        data: &'a T,
    }
    serde_json::to_string(&Envelope { ok: true, data }).unwrap_or_else(|e| err_json(&e.to_string()))
}

fn err_json(msg: &str) -> String {
    #[derive(Serialize)]
    struct ErrEnvelope<'a> {
        ok: bool,
        error: &'a str,
    }
    serde_json::to_string(&ErrEnvelope {
        ok: false,
        error: msg,
    })
    .unwrap_or_else(|_| r#"{"ok":false,"error":"serialization failed"}"#.to_owned())
}

fn to_jstring(env: &mut JNIEnv<'_>, s: String) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn read_jstring(env: &mut JNIEnv<'_>, js: &JString<'_>, field: &str) -> Result<String, String> {
    env.get_string(js)
        .map(|s| s.into())
        .map_err(|e| format!("failed to read JNI string {field}: {e}"))
}

fn finish_json_result<T: Serialize>(env: &mut JNIEnv<'_>, res: Result<T, String>) -> jstring {
    let s = match res {
        Ok(val) => ok_json(&val),
        Err(msg) => err_json(&msg),
    };
    to_jstring(env, s)
}

#[derive(Serialize)]
struct VolumeDto {
    id: String,
    name: String,
    description: String,
    kind: String,
    crypto_version: u8,
    data_shards: u16,
    parity_shards: u16,
    target_provider_id: Option<i64>,
    unlocked: bool,
    created_at: String,
    updated_at: String,
}

#[derive(Serialize)]
struct ProviderDto {
    id: i64,
    kind: String,
    display_name: String,
    status: String,
    latency_ms: Option<u32>,
}

#[derive(Serialize)]
struct FolderDto {
    id: i64,
    volume_id: String,
    parent_id: Option<i64>,
    name: String,
    created_at: String,
}

#[derive(Serialize)]
struct FileDto {
    id: i64,
    volume_id: String,
    volume_name: String,
    folder_id: Option<i64>,
    name: String,
    size_bytes: u64,
    mime_type: String,
    has_thumbnail: bool,
    is_pinned: bool,
    conflict_label: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(Serialize)]
struct DirectoryDto {
    folders: Vec<FolderDto>,
    files: Vec<FileDto>,
}

#[derive(Serialize)]
struct TransferDto {
    transfer_id: String,
    volume_id: String,
    name: String,
    kind: String,
    stage: String,
    total_bytes: u64,
    completed_bytes: u64,
    error: Option<String>,
}

#[derive(Serialize)]
struct JobCountsDto {
    queued: u64,
    running: u64,
    completed: u64,
    failed: u64,
}

#[derive(Serialize)]
struct JobDto {
    id: i64,
    job_type: String,
    status: String,
    attempts: u32,
    max_attempts: u32,
    last_error: Option<String>,
    created_at: String,
}

#[derive(Serialize)]
struct ActivityDto {
    transfers: Vec<TransferDto>,
    job_counts: JobCountsDto,
    jobs: Vec<JobDto>,
}

#[derive(Serialize)]
struct MediaStreamDto {
    url: String,
    file_name: String,
    mime_type: String,
    size_bytes: u64,
}

#[derive(Serialize)]
struct PairResultDto {
    peer_url: String,
    desktop_name: String,
    providers_synced: usize,
    volumes_synced: usize,
    files_synced: usize,
}

#[derive(Serialize)]
struct SyncResultDto {
    providers_synced: usize,
    volumes_upserted: usize,
    folders_upserted: usize,
    files_upserted: usize,
    tombstones_applied: usize,
    server_time: String,
}

#[derive(Serialize)]
struct DesktopStatusDto {
    paired: bool,
    peer_url: Option<String>,
    device_name: Option<String>,
    last_sync_at: Option<String>,
    online: bool,
    latency_ms: Option<u32>,
}

#[derive(Serialize)]
struct OAuthAvailabilityDto {
    google_drive: bool,
    dropbox: bool,
}

#[derive(Serialize)]
struct EngineInfoDto {
    db_path: String,
    crypto_version: String,
    provider_count: usize,
    volume_count: usize,
    unlocked_count: usize,
}

#[derive(Serialize)]
struct GeneratedPairingCodeDto {
    pairing_uri: String,
    expires_at: String,
    mode: String,
    host_name: String,
}

#[derive(Serialize)]
struct PairedPeerDto {
    device_id: String,
    device_name: String,
    last_seen_at: Option<String>,
    revoked: bool,
    paired_via: Option<String>,
}

#[derive(Serialize)]
struct RecoveryKitDto {
    recovery_key: String,
    volume_name: String,
}

#[derive(Serialize)]
struct VolumeProviderUsageDto {
    provider_id: i64,
    display_name: String,
    kind: Option<String>,
    status: String,
    latency_ms: Option<u32>,
    total_shards: usize,
    healthy_shards: usize,
    missing_shards: usize,
    corrupted_shards: usize,
    pending_shards: usize,
}

#[derive(Serialize)]
struct VolumeHealthDto {
    total_chunks: usize,
    at_risk_chunks: usize,
    total_shards: usize,
    healthy_shards: usize,
    missing_shards: usize,
    corrupted_shards: usize,
    pending_shards: usize,
    providers: Vec<VolumeProviderUsageDto>,
}

fn provider_kind_tag(k: ProviderKind) -> &'static str {
    match k {
        ProviderKind::S3 => "s3",
        ProviderKind::R2 => "r2",
        ProviderKind::B2 => "b2",
        ProviderKind::Gdrive => "gdrive",
        ProviderKind::Dropbox => "dropbox",
        ProviderKind::Azure => "azure",
        ProviderKind::Local => "local",
        ProviderKind::Peer => "peer",
    }
}

fn map_volume_dto(v: aether_domain::Volume, unlocked: bool) -> VolumeDto {
    VolumeDto {
        id: v.id.to_string(),
        name: v.name,
        description: v.description,
        kind: match v.volume_kind {
            VolumeKind::Standard => "multi_cloud".into(),
            VolumeKind::Enterprise => "single_cloud".into(),
        },
        crypto_version: u8::from(v.crypto_version),
        data_shards: v.default_data_shards,
        parity_shards: v.default_parity_shards,
        target_provider_id: v.target_provider_id,
        unlocked,
        created_at: v.created_at.to_rfc3339(),
        updated_at: v.updated_at.to_rfc3339(),
    }
}

fn map_provider_dto(p: aether_domain::UserProvider) -> ProviderDto {
    ProviderDto {
        id: p.id,
        kind: provider_kind_tag(p.provider_kind).into(),
        display_name: p.display_name,
        status: p.status,
        latency_ms: p.ewma_latency_ms,
    }
}

fn map_file_dto(f: aether_domain::File, volume_name: &str, pinned: bool) -> FileDto {
    FileDto {
        id: f.id,
        volume_id: f.volume_id.to_string(),
        volume_name: volume_name.to_owned(),
        folder_id: f.folder_id,
        name: f.name,
        size_bytes: f.size_bytes,
        mime_type: f.mime_type,
        has_thumbnail: f.thumbnail_ref.is_some(),
        is_pinned: pinned,
        conflict_label: f.conflict_label,
        created_at: f.created_at.to_rfc3339(),
        updated_at: f.updated_at.to_rfc3339(),
    }
}

async fn apply_synced_providers(
    engine: &AetherEngine,
    origin_device_id: Option<&str>,
    providers: &[SyncedProviderPayload],
    self_base_url: Option<&str>,
    self_iroh_node_id: Option<&str>,
) -> Result<usize, String> {
    let normalized_self = self_base_url.map(|u| u.trim_end_matches('/'));
    let mut count = 0usize;
    for sp in providers {
        if matches!(sp.config, ProviderConfig::Local { .. }) {
            continue;
        }
        if let ProviderConfig::RemotePeer {
            ref base_url,
            ref iroh_node_id,
            ..
        } = sp.config
        {
            if normalized_self == Some(base_url.trim_end_matches('/'))
                || (self_iroh_node_id.is_some() && iroh_node_id.as_deref() == self_iroh_node_id)
            {
                continue;
            }
            validate_endpoint_url(base_url, !is_loopback_endpoint_url(base_url))
                .map_err(|e| format!("rejected insecure synced peer URL: {e}"))?;
        }
        let cfg_json = serde_json::to_vec(&sp.config).map_err(|e| e.to_string())?;
        engine
            .store()
            .upsert_synced_provider_scoped(
                origin_device_id,
                &sp.sync_key,
                sp.kind,
                &sp.display_name,
                &cfg_json,
            )
            .await
            .map_err(|e| e.to_string())?;
        count += 1;
    }
    if count > 0 {
        engine.reload_providers().await.map_err(|e| e.to_string())?;
    }
    Ok(count)
}

#[allow(clippy::too_many_arguments)]
async fn build_mobile_export_providers(
    engine: &AetherEngine,
    device_name: &str,
    device_token: &str,
    wire_key_b64: Option<&str>,
    self_cert_sha256: Option<&str>,
    mobile_base_url: Option<&str>,
    self_iroh: Option<(&str, Option<&str>)>,
) -> Result<Vec<SyncedProviderPayload>, String> {
    let raw_providers = engine
        .store()
        .export_providers_with_sync_keys()
        .await
        .map_err(|e| e.to_string())?;
    let self_iroh_id = self_iroh.map(|(id, _)| id);
    let self_iroh_relay = self_iroh.and_then(|(_, r)| r);
    let mut out = Vec::new();
    for (prov, sync_key, cfg_json) in raw_providers {
        let Ok(cfg) = serde_json::from_slice::<ProviderConfig>(&cfg_json) else {
            continue;
        };
        match cfg {
            ProviderConfig::Local { .. } => {
                if let Some(base_url) = mobile_base_url {
                    let label = if device_name.trim().is_empty() {
                        prov.display_name
                    } else {
                        format!("{} — {}", device_name.trim(), prov.display_name)
                    };
                    out.push(SyncedProviderPayload {
                        sync_key,
                        kind: ProviderKind::Peer,
                        display_name: label,
                        config: ProviderConfig::RemotePeer {
                            base_url: base_url.to_owned(),
                            remote_provider_id: prov.id,
                            auth_token: device_token.to_owned(),
                            cert_sha256: self_cert_sha256.map(ToOwned::to_owned),
                            wire_key_b64: wire_key_b64.map(ToOwned::to_owned),
                            iroh_node_id: self_iroh_id.map(ToOwned::to_owned),
                            iroh_relay_url: self_iroh_relay.map(ToOwned::to_owned),
                        },
                    });
                }
            }
            ProviderConfig::RemotePeer {
                ref base_url,
                ref auth_token,
                ref iroh_node_id,
                ..
            } => {
                // Forward transitive RemotePeer endpoints from other devices in the mesh,
                // omitting legacy or invalid cleartext remote URLs and our own self endpoint.
                let peer_norm = base_url.trim().trim_end_matches('/');
                let self_norm = mobile_base_url.map(|u| u.trim().trim_end_matches('/'));
                if !peer_norm.is_empty()
                    && self_norm != Some(peer_norm)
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

async fn export_mobile_catalog_snapshot(engine: &AetherEngine) -> Result<CatalogSnapshot, String> {
    let mut snapshot = engine
        .store()
        .export_catalog_snapshot()
        .await
        .map_err(|e| e.to_string())?;
    if let Ok(Some(peer_cfg)) = engine.store().load_peer_config().await {
        let self_id = peer_cfg.device_id.trim().to_owned();
        if !self_id.is_empty()
            && !snapshot
                .paired_devices
                .iter()
                .any(|d| d.device_id == self_id)
        {
            let now = Utc::now().to_rfc3339();
            snapshot.paired_devices.push(SyncPairedDeviceEntry {
                device_id: self_id,
                device_name: peer_cfg.device_name,
                created_at: now.clone(),
                last_seen_at: Some(now),
                revoked: false,
                paired_via: Some("Paired peer".to_owned()),
            });
        }
    }
    Ok(snapshot)
}

async fn resolve_upstream_iroh(
    engine: &AetherEngine,
    peer_cfg: &PeerConfigRecord,
) -> (Option<String>, Option<String>) {
    if peer_cfg.iroh_node_id.is_some() {
        return (peer_cfg.iroh_node_id.clone(), peer_cfg.iroh_relay_url.clone());
    }
    let upstream_norm = peer_cfg.peer_url.trim().trim_end_matches('/');
    let Ok(list) = engine.store().export_providers_with_sync_keys().await else {
        return (None, None);
    };
    for (_prov, _sk, cfg_json) in list {
        if let Ok(ProviderConfig::RemotePeer {
            base_url,
            iroh_node_id: Some(nid),
            iroh_relay_url,
            ..
        }) = serde_json::from_slice::<ProviderConfig>(&cfg_json)
        {
            if base_url.trim().trim_end_matches('/') == upstream_norm && !nid.trim().is_empty() {
                let _ = engine
                    .store()
                    .update_peer_iroh(Some(&nid), iroh_relay_url.as_deref())
                    .await;
                return (Some(nid), iroh_relay_url);
            }
        }
    }
    (None, None)
}

async fn backfill_upstream_iroh(
    engine: &AetherEngine,
    peer_url: &str,
    resp_node_id: Option<&str>,
    resp_relay_url: Option<&str>,
    remote_providers: &[SyncedProviderPayload],
) {
    let mut nid = resp_node_id.map(str::trim).filter(|s| !s.is_empty());
    let mut rurl = resp_relay_url.map(str::trim).filter(|s| !s.is_empty());
    if nid.is_none() {
        let target_norm = peer_url.trim().trim_end_matches('/');
        for sp in remote_providers {
            if let ProviderConfig::RemotePeer {
                ref base_url,
                ref iroh_node_id,
                ref iroh_relay_url,
                ..
            } = sp.config
            {
                if base_url.trim().trim_end_matches('/') == target_norm {
                    if let Some(found) = iroh_node_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    {
                        nid = Some(found);
                        rurl = rurl.or_else(|| {
                            iroh_relay_url
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        });
                        break;
                    }
                }
            }
        }
    }
    if nid.is_some() || rurl.is_some() {
        let _ = engine.store().update_peer_iroh(nid, rurl).await;
    }
}

async fn sync_with_upstream_peer_once(
    engine: AetherEngine,
    self_base_url: Option<String>,
    self_cert_sha256: Option<String>,
    iroh_endpoint: Option<Arc<IrohPeerEndpoint>>,
) {
    let Ok(Some(peer_cfg)) = engine.store().load_peer_config().await else {
        return;
    };
    let Ok(local_snapshot) = export_mobile_catalog_snapshot(&engine).await else {
        return;
    };
    let wire_key = peer_cfg
        .transport_key
        .as_deref()
        .unwrap_or(&peer_cfg.device_token);
    let self_iroh = iroh_info_of(iroh_endpoint.as_ref());
    let self_iroh_id = self_iroh.as_ref().map(|(id, _)| id.as_str());
    let Ok(outgoing_providers) = build_mobile_export_providers(
        &engine,
        &peer_cfg.device_name,
        &peer_cfg.device_token,
        Some(wire_key),
        self_cert_sha256.as_deref(),
        self_base_url.as_deref(),
        self_iroh.as_ref().map(|(id, r)| (id.as_str(), r.as_deref())),
    )
    .await
    else {
        return;
    };
    let Ok(mut client) = PeerClient::for_pinned(peer_cfg.cert_sha256.as_deref()) else {
        return;
    };
    if let Some(ep) = iroh_endpoint {
        client = client.with_iroh_endpoint(ep);
    }
    let (up_nid, up_relay) = resolve_upstream_iroh(&engine, &peer_cfg).await;
    let fallback_iroh = up_nid.as_deref().map(|nid| (nid, up_relay.as_deref()));
    if let Ok((sync_resp, remote_providers)) = client
        .sync_with_desktop_keys_with_iroh(
            &peer_cfg.peer_url,
            &peer_cfg.device_token,
            wire_key,
            local_snapshot,
            &outgoing_providers,
            fallback_iroh,
        )
        .await
    {
        backfill_upstream_iroh(
            &engine,
            &peer_cfg.peer_url,
            sync_resp.iroh_node_id.as_deref(),
            sync_resp.iroh_relay_url.as_deref(),
            &remote_providers,
        )
        .await;
        let _ = apply_synced_providers(
            &engine,
            None,
            &remote_providers,
            self_base_url.as_deref(),
            self_iroh_id,
        )
        .await;
        let _ = engine
            .store()
            .merge_catalog_snapshot(&sync_resp.catalog)
            .await;
        let _ = engine
            .store()
            .update_peer_last_sync(&sync_resp.server_time)
            .await;
    }
}

#[derive(Clone)]
struct MobilePeerState {
    engine: AetherEngine,
    peer_port: Arc<AtomicU16>,
    peer_host: Arc<Mutex<Option<String>>>,
    allow_lan: Arc<std::sync::atomic::AtomicBool>,
    bound_loopback: Arc<std::sync::atomic::AtomicBool>,
    iroh_endpoint: Option<Arc<IrohPeerEndpoint>>,
    active_pairing: Arc<Mutex<Option<MobileActivePairing>>>,
    tls_cert_sha256: String,
    default_device_name: String,
    pairing_failures: Arc<AtomicU32>,
    pairing_lockout_until: Arc<Mutex<Option<std::time::Instant>>>,
}

impl MobilePeerState {
    fn base_url(&self) -> Option<String> {
        let port = self.peer_port.load(Ordering::Relaxed);
        let allow_lan = self.allow_lan.load(Ordering::Relaxed);
        let bound_loopback = self.bound_loopback.load(Ordering::Relaxed);
        resolve_mobile_advertised_url(
            port,
            &self.peer_host,
            allow_lan,
            bound_loopback,
            self.iroh_endpoint.as_ref(),
        )
    }
}

fn mobile_api_err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, msg.into()).into_response()
}

struct AuthenticatedMobilePeer {
    host_device_name: String,
    device_id: Option<String>,
    token: String,
    transport_key: Option<Zeroizing<String>>,
}

async fn authenticate_mobile_peer(
    headers: &HeaderMap,
    engine: &AetherEngine,
    default_device_name: &str,
) -> Result<AuthenticatedMobilePeer, Response> {
    let auth = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| mobile_api_err(StatusCode::UNAUTHORIZED, "missing bearer token"))?;
    let presented_hash = hash_bearer_token(auth);

    if let Some(peer_cfg) = engine
        .store()
        .load_peer_config()
        .await
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    {
        if presented_hash == hash_bearer_token(&peer_cfg.device_token) {
            return Ok(AuthenticatedMobilePeer {
                host_device_name: peer_cfg.device_name,
                device_id: None,
                token: auth.to_owned(),
                transport_key: peer_cfg.transport_key.map(Zeroizing::new),
            });
        }
    }

    if let Some((child_dev, transport_key)) = engine
        .store()
        .verify_paired_device_token_with_key(&presented_hash)
        .await
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    {
        let host_name = engine
            .store()
            .load_peer_config()
            .await
            .ok()
            .flatten()
            .map(|p| p.device_name)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_device_name.to_owned());
        return Ok(AuthenticatedMobilePeer {
            host_device_name: host_name,
            device_id: Some(child_dev.device_id),
            token: auth.to_owned(),
            transport_key,
        });
    }

    Err(mobile_api_err(
        StatusCode::UNAUTHORIZED,
        "invalid or revoked device token",
    ))
}

async fn resolve_mobile_local_provider(
    engine: &AetherEngine,
    provider_id: i64,
) -> Result<LocalFsProvider, Response> {
    let (prov, plain_json) = engine
        .store()
        .get_provider_with_config(provider_id)
        .await
        .map_err(|_| mobile_api_err(StatusCode::NOT_FOUND, "provider not found"))?;
    if prov.provider_kind != ProviderKind::Local {
        return Err(mobile_api_err(
            StatusCode::FORBIDDEN,
            "mobile blob endpoint only exposes on-device local providers",
        ));
    }
    let cfg: ProviderConfig = serde_json::from_slice(&plain_json)
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match cfg {
        ProviderConfig::Local { root_dir } => Ok(LocalFsProvider::new(root_dir)),
        _ => Err(mobile_api_err(
            StatusCode::FORBIDDEN,
            "provider is not a local directory",
        )),
    }
}

fn parse_mobile_range_header(headers: &HeaderMap, total_len: u64) -> Option<Range<u64>> {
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
        inclusive.saturating_add(1).min(total_len)
    };
    if end > start {
        Some(start..end)
    } else {
        None
    }
}

fn map_mobile_provider_err(err: ProviderError) -> Response {
    match err {
        ProviderError::NotFound(m) => mobile_api_err(StatusCode::NOT_FOUND, m),
        ProviderError::InvalidConfig(m) => mobile_api_err(StatusCode::BAD_REQUEST, m),
        ProviderError::Auth(m) => mobile_api_err(StatusCode::UNAUTHORIZED, m),
        other => mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

fn record_mobile_pairing_failure(state: &MobilePeerState) {
    let prev = state.pairing_failures.fetch_add(1, Ordering::Relaxed);
    if prev + 1 >= PAIRING_MAX_FAILURES {
        if let Ok(mut guard) = state.pairing_lockout_until.lock() {
            *guard = Some(std::time::Instant::now() + PAIRING_LOCKOUT_DURATION);
        }
        if let Ok(mut active) = state.active_pairing.lock() {
            *active = None;
        }
    }
}

async fn mobile_health_handler(
    State(state): State<MobilePeerState>,
    headers: HeaderMap,
) -> Result<Json<PeerHealthResponse>, Response> {
    let _ = authenticate_mobile_peer(&headers, &state.engine, &state.default_device_name).await?;
    let device_name = state
        .engine
        .store()
        .load_peer_config()
        .await
        .ok()
        .flatten()
        .map(|p| p.device_name)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.default_device_name.clone());
    let (iroh_node_id, iroh_relay_url) = match iroh_info_of(state.iroh_endpoint.as_ref()) {
        Some((nid, r)) => (Some(nid), r),
        None => (None, None),
    };
    Ok(Json(PeerHealthResponse {
        ok: true,
        app: "aether-os".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        desktop_name: device_name,
        iroh_node_id,
        iroh_relay_url,
    }))
}

async fn mobile_pair_handler(
    State(state): State<MobilePeerState>,
    Json(req): Json<PairRequest>,
) -> Result<Json<SealedPairResponse>, Response> {
    if let Ok(mut guard) = state.pairing_lockout_until.lock() {
        if let Some(until) = *guard {
            if std::time::Instant::now() < until {
                return Err(mobile_api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many invalid pairing attempts; try again later",
                ));
            }
            *guard = None;
            state.pairing_failures.store(0, Ordering::Relaxed);
        }
    }

    let taken = {
        let mut guard = state
            .active_pairing
            .lock()
            .map_err(|_| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, "pairing lock poisoned"))?;
        match guard.as_ref() {
            Some(active) if active.pairing_id == req.pairing_id => guard.take(),
            _ => None,
        }
    };

    let Some(session) = taken else {
        record_mobile_pairing_failure(&state);
        return Err(mobile_api_err(
            StatusCode::UNAUTHORIZED,
            "pairing code is invalid or already used",
        ));
    };

    if std::time::Instant::now() > session.expires_at_instant {
        record_mobile_pairing_failure(&state);
        return Err(mobile_api_err(StatusCode::UNAUTHORIZED, "pairing code expired"));
    }

    if !verify_pairing_proof(
        &session.secret,
        &req.pairing_id,
        &req.device_id,
        &req.device_name,
        &req.proof_b64,
    ) {
        record_mobile_pairing_failure(&state);
        return Err(mobile_api_err(StatusCode::UNAUTHORIZED, "invalid pairing proof"));
    }
    state.pairing_failures.store(0, Ordering::Relaxed);

    let device_token = generate_random_secret_b64url().to_string();
    let transport_key = generate_random_secret_b64url().to_string();
    let token_hash = hash_bearer_token(&device_token);
    let via = req
        .paired_via
        .clone()
        .unwrap_or_else(|| format!("Paired via {}", session.host_name));
    state
        .engine
        .store()
        .register_paired_device_full(
            &req.device_id,
            req.device_name.trim(),
            &token_hash,
            Some(&via),
            Some(&transport_key),
        )
        .await
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let self_url = state.base_url();
    let self_iroh = iroh_info_of(state.iroh_endpoint.as_ref());
    let providers = build_mobile_export_providers(
        &state.engine,
        &session.host_name,
        &device_token,
        Some(&transport_key),
        Some(&state.tls_cert_sha256),
        self_url.as_deref(),
        self_iroh.as_ref().map(|(id, r)| (id.as_str(), r.as_deref())),
    )
    .await
    .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let catalog = export_mobile_catalog_snapshot(&state.engine)
        .await
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let (iroh_node_id, iroh_relay_url) = match self_iroh {
        Some((nid, r)) => (Some(nid), r),
        None => (None, None),
    };

    let bundle = PairResponseBundle {
        device_token,
        transport_key_b64: Some(transport_key),
        cert_sha256: Some(state.tls_cert_sha256.clone()),
        iroh_node_id,
        iroh_relay_url,
        providers,
        catalog,
    };
    let encrypted_bundle_b64 = seal_json_bundle(&session.secret, &bundle)
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    tokio::spawn(sync_with_upstream_peer_once(
        state.engine.clone(),
        self_url,
        Some(state.tls_cert_sha256.clone()),
        state.iroh_endpoint.clone(),
    ));

    Ok(Json(SealedPairResponse {
        desktop_name: session.host_name,
        encrypted_bundle_b64,
    }))
}

async fn mobile_sync_handler(
    State(state): State<MobilePeerState>,
    headers: HeaderMap,
    Json(req): Json<PeerSyncRequest>,
) -> Result<Json<PeerSyncResponse>, Response> {
    let peer_auth =
        authenticate_mobile_peer(&headers, &state.engine, &state.default_device_name).await?;
    let wire_key = peer_auth
        .transport_key
        .as_ref()
        .map(|z| z.as_str())
        .unwrap_or(&peer_auth.token);
    let self_url = state.base_url();
    let self_iroh = iroh_info_of(state.iroh_endpoint.as_ref());
    let self_iroh_id = self_iroh.as_ref().map(|(id, _)| id.as_str());

    if let Some(enc) = req.encrypted_providers_b64.as_deref() {
        let incoming_providers: Vec<SyncedProviderPayload> =
            open_json_bundle(wire_key.as_bytes(), enc)
                .map_err(|e| mobile_api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
        apply_synced_providers(
            &state.engine,
            peer_auth.device_id.as_deref(),
            &incoming_providers,
            self_url.as_deref(),
            self_iroh_id,
        )
        .await
        .map_err(|e| mobile_api_err(StatusCode::CONFLICT, e))?;
    }

    state
        .engine
        .store()
        .merge_catalog_snapshot(&req.catalog)
        .await
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let server_time = chrono::Utc::now().to_rfc3339();
    let _ = state.engine.store().update_peer_last_sync(&server_time).await;

    let outgoing_providers = build_mobile_export_providers(
        &state.engine,
        &peer_auth.host_device_name,
        &peer_auth.token,
        Some(wire_key),
        Some(&state.tls_cert_sha256),
        self_url.as_deref(),
        self_iroh.as_ref().map(|(id, r)| (id.as_str(), r.as_deref())),
    )
    .await
    .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let encrypted_providers_b64 = Some(
        seal_json_bundle(wire_key.as_bytes(), &outgoing_providers)
            .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
    );

    let catalog = export_mobile_catalog_snapshot(&state.engine)
        .await
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    tokio::spawn(sync_with_upstream_peer_once(
        state.engine.clone(),
        self_url,
        Some(state.tls_cert_sha256.clone()),
        state.iroh_endpoint.clone(),
    ));

    let (iroh_node_id, iroh_relay_url) = match self_iroh {
        Some((nid, r)) => (Some(nid), r),
        None => (None, None),
    };

    Ok(Json(PeerSyncResponse {
        catalog,
        encrypted_providers_b64,
        server_time,
        iroh_node_id,
        iroh_relay_url,
    }))
}

async fn mobile_get_blob_handler(
    State(state): State<MobilePeerState>,
    headers: HeaderMap,
    AxumPath((provider_id, shard_name)): AxumPath<(i64, String)>,
) -> Result<Response, Response> {
    let peer_auth =
        authenticate_mobile_peer(&headers, &state.engine, &state.default_device_name).await?;
    let wire_key = peer_auth
        .transport_key
        .as_ref()
        .map(|z| z.as_str())
        .unwrap_or(&peer_auth.token);
    let local = resolve_mobile_local_provider(&state.engine, provider_id).await?;
    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);
    validate_shard_name(&decoded_name).map_err(map_mobile_provider_err)?;

    let full_path = local.root_dir().join(&decoded_name);
    let meta = tokio::fs::metadata(&full_path)
        .await
        .map_err(|_| mobile_api_err(StatusCode::NOT_FOUND, "shard not found"))?;
    let total_len = meta.len();

    let requested_range = parse_mobile_range_header(&headers, total_len);
    let wants_enc = headers
        .get(PEER_BLOB_ACCEPT_ENC_HEADER)
        .and_then(|v| v.to_str().ok())
        == Some("1");
    if requested_range.is_none() && wants_enc {
        let plain = tokio::fs::read(&full_path)
            .await
            .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let sealed = seal_peer_transport_blob(wire_key, &decoded_name, &plain)
            .map_err(map_mobile_provider_err)?;
        let len = sealed.len();
        return Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_LENGTH, len)
            .header(PEER_BLOB_ENC_HEADER, HeaderValue::from_static("1"))
            .header(
                CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            )
            .body(Body::from(sealed))
            .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }

    let stream = local
        .download_shard(&decoded_name, requested_range.clone(), CancellationToken::new())
        .await
        .map_err(map_mobile_provider_err)?;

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
        .header(
            CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        )
        .body(body)
        .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

async fn mobile_put_blob_handler(
    State(state): State<MobilePeerState>,
    headers: HeaderMap,
    AxumPath((provider_id, shard_name)): AxumPath<(i64, String)>,
    body: Bytes,
) -> Result<StatusCode, Response> {
    let peer_auth =
        authenticate_mobile_peer(&headers, &state.engine, &state.default_device_name).await?;
    let wire_key = peer_auth
        .transport_key
        .as_ref()
        .map(|z| z.as_str())
        .unwrap_or(&peer_auth.token);
    let local = resolve_mobile_local_provider(&state.engine, provider_id).await?;
    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);
    validate_shard_name(&decoded_name).map_err(map_mobile_provider_err)?;

    let is_enc = headers
        .get(PEER_BLOB_ENC_HEADER)
        .and_then(|v| v.to_str().ok())
        == Some("1");
    if !is_enc {
        return Err(mobile_api_err(
            StatusCode::BAD_REQUEST,
            "encrypted peer blob header x-aether-peer-enc=1 is required",
        ));
    }

    let plain_bytes = Bytes::from(
        open_peer_transport_blob(wire_key, &decoded_name, &body)
            .map_err(map_mobile_provider_err)?,
    );

    let target_path = local.root_dir().join(&decoded_name);
    if tokio::fs::try_exists(&target_path).await.unwrap_or(false) {
        let existing = tokio::fs::read(&target_path)
            .await
            .map_err(|e| mobile_api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if existing == plain_bytes.as_ref() {
            return Ok(StatusCode::OK);
        }
        return Err(mobile_api_err(
            StatusCode::CONFLICT,
            "shard already exists with different bytes; overwrite refused",
        ));
    }

    let len = plain_bytes.len() as u64;
    let stream = bytes_to_stream(plain_bytes, 256 * 1024);
    local
        .upload_shard(&decoded_name, len, stream, CancellationToken::new())
        .await
        .map_err(map_mobile_provider_err)?;
    Ok(StatusCode::CREATED)
}

async fn mobile_delete_blob_handler(
    State(state): State<MobilePeerState>,
    headers: HeaderMap,
    AxumPath((provider_id, shard_name)): AxumPath<(i64, String)>,
) -> Result<StatusCode, Response> {
    let _peer =
        authenticate_mobile_peer(&headers, &state.engine, &state.default_device_name).await?;
    let local = resolve_mobile_local_provider(&state.engine, provider_id).await?;
    let decoded_name = urlencoding::decode(&shard_name)
        .map(|c| c.into_owned())
        .unwrap_or(shard_name);
    validate_shard_name(&decoded_name).map_err(map_mobile_provider_err)?;

    local
        .delete_shard(&decoded_name)
        .await
        .map_err(map_mobile_provider_err)?;
    Ok(StatusCode::NO_CONTENT)
}

fn resolve_mobile_bind_ip(peer_host: &Mutex<Option<String>>, allow_lan: bool) -> IpAddr {
    let host_opt = peer_host.lock().ok().and_then(|g| g.clone());
    match host_opt.as_deref().and_then(is_tailscale_ipv4_str) {
        Some(ts_ip) => IpAddr::V4(ts_ip),
        None if allow_lan => match host_opt.as_deref().and_then(|h| h.trim().parse::<IpAddr>().ok()) {
            Some(ip) => ip,
            None => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        },
        None => IpAddr::V4(Ipv4Addr::LOCALHOST),
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_mobile_peer_server(
    engine: AetherEngine,
    tls_identity: PeerTlsIdentity,
    iroh_endpoint: Option<Arc<IrohPeerEndpoint>>,
    default_device_name: String,
    peer_port: Arc<AtomicU16>,
    peer_host: Arc<Mutex<Option<String>>>,
    allow_lan: Arc<std::sync::atomic::AtomicBool>,
    bound_loopback: Arc<std::sync::atomic::AtomicBool>,
    bind_ip: IpAddr,
    active_pairing: Arc<Mutex<Option<MobileActivePairing>>>,
    shutdown: CancellationToken,
) -> Option<(u16, tokio::task::JoinHandle<()>)> {
    let Ok(tls_cfg) = tls_identity.server_config() else {
        tracing::warn!("Failed to initialize TLS server config for mobile peer server");
        return None;
    };

    let bind_primary = SocketAddr::new(bind_ip, DEFAULT_MOBILE_PEER_PORT);
    let mut bound_primary = None;
    for attempt in 0..5 {
        match TcpListener::bind(bind_primary).await {
            Ok(l) => {
                bound_primary = Some(l);
                break;
            }
            Err(_) if attempt < 4 => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(_) => break,
        }
    }
    let listener = match bound_primary {
        Some(l) => l,
        None => match TcpListener::bind(SocketAddr::new(bind_ip, 0)).await {
            Ok(l) => l,
            Err(e) if !bind_ip.is_loopback() => {
                tracing::warn!(error = %e, %bind_ip, "Requested Android peer bind unavailable; falling back to loopback listener");
                match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], DEFAULT_MOBILE_PEER_PORT))).await {
                    Ok(l) => l,
                    Err(_) => match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await {
                        Ok(l) => l,
                        Err(err) => {
                            tracing::warn!(error = %err, "Failed to bind Android mobile fallback loopback peer server");
                            return None;
                        }
                    },
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, %bind_ip, "Failed to bind Android mobile TLS peer server");
                return None;
            }
        },
    };
    let actual_addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(_) => return None,
    };
    let port = actual_addr.port();
    if port == 0 {
        return None;
    }
    bound_loopback.store(actual_addr.ip().is_loopback(), Ordering::Relaxed);
    peer_port.store(port, Ordering::Relaxed);
    let state = MobilePeerState {
        engine,
        peer_port: Arc::clone(&peer_port),
        peer_host,
        allow_lan,
        bound_loopback,
        iroh_endpoint: iroh_endpoint.clone(),
        active_pairing,
        tls_cert_sha256: tls_identity.cert_sha256_b64.clone(),
        default_device_name,
        pairing_failures: Arc::new(AtomicU32::new(0)),
        pairing_lockout_until: Arc::new(Mutex::new(None)),
    };
    let app = Router::new()
        .route("/peer/health", get(mobile_health_handler))
        .route("/peer/pair", post(mobile_pair_handler))
        .route("/peer/sync", post(mobile_sync_handler))
        .route(
            "/peer/blobs/{provider_id}/{shard_name}",
            get(mobile_get_blob_handler)
                .put(mobile_put_blob_handler)
                .delete(mobile_delete_blob_handler),
        )
        .layer(DefaultBodyLimit::max(MAX_MOBILE_PEER_BODY_BYTES))
        .with_state(state);

    let handle = tokio::spawn(async move {
        let tls_fut = serve_tls_router(listener, tls_cfg, app.clone(), shutdown.clone());
        if let Some(ep) = iroh_endpoint {
            let iroh_fut = serve_iroh_router(ep, app, shutdown);
            let _ = tokio::join!(tls_fut, iroh_fut);
        } else {
            tls_fut.await;
        }
        let _ = peer_port.compare_exchange(port, 0, Ordering::Relaxed, Ordering::Relaxed);
    });
    Some((port, handle))
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeInit<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    db_path: JString<'local>,
    default_local_root: JString<'local>,
    wrapping_key: JByteArray<'local>,
    device_name: JString<'local>,
) -> jstring {
    let res: Result<EngineInfoDto, String> = (|| {
        let db = read_jstring(&mut env, &db_path, "dbPath")?;
        let local_root = read_jstring(&mut env, &default_local_root, "defaultLocalRoot")?;
        let raw_dev_name = read_jstring(&mut env, &device_name, "deviceName")?;
        let default_device_name = {
            let trimmed = raw_dev_name.trim();
            if trimmed.is_empty() {
                "Aether Android".to_owned()
            } else {
                trimmed.to_owned()
            }
        };
        let key_vec = env
            .convert_byte_array(&wrapping_key)
            .map_err(|e| format!("failed to read wrapping key: {e}"))?;
        let key32: [u8; 32] = key_vec
            .try_into()
            .map_err(|_| "wrapping key must be 32 bytes".to_owned())?;

        let rt = runtime()?;
        if let Some(existing_engine) = state_cell()
            .lock()
            .ok()
            .and_then(|g| g.as_ref().filter(|st| st.db_path == db).map(|st| st.engine.clone()))
        {
            let info = rt.block_on(async {
                let prov_count = existing_engine
                    .store()
                    .list_providers()
                    .await
                    .map(|v| v.len())
                    .unwrap_or(0);
                let vol_count = existing_engine
                    .store()
                    .list_volumes()
                    .await
                    .map(|v| v.len())
                    .unwrap_or(0);
                Ok::<_, String>(EngineInfoDto {
                    db_path: db,
                    crypto_version: "v3".into(),
                    provider_count: prov_count,
                    volume_count: vol_count,
                    unlocked_count: existing_engine.unlocked_volume_ids().len(),
                })
            })?;
            return Ok(info);
        }

        let mobile_peer_host = Arc::new(Mutex::new(None));
        let mobile_active_pairing = Arc::new(Mutex::new(None));
        let mobile_allow_lan = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mobile_bound_loopback = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let saf_stage_dir = Path::new(&db)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("saf_staging_enc");
        let saf_write_staging = Arc::new(
            EncryptedWriteStaging::new(saf_stage_dir.clone())
                .map_err(|e| format!("SAF staging init failed: {e}"))?,
        );
        saf_write_staging.purge();

        let (engine, tls_identity, iroh_endpoint, shutdown, info) = rt.block_on(async {
            if let Some(parent) = Path::new(&db).parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
                let _ = aether_crypto::restrict_path_owner_only(parent);
            }
            let _ = tokio::fs::create_dir_all(&local_root).await;
            let _ = aether_crypto::restrict_path_owner_only(Path::new(&local_root));
            let _ = aether_crypto::restrict_path_owner_only(&saf_stage_dir);

            let secrets = Arc::new(MemorySecretStore::from_bytes(key32));
            let engine = AetherEngine::open(Path::new(&db), secrets)
                .await
                .map_err(|e| format!("open engine failed: {e}"))?;
            let _ = aether_crypto::restrict_path_owner_only(Path::new(&db));

            let existing_providers = engine
                .store()
                .list_providers()
                .await
                .map_err(|e| e.to_string())?;
            let has_local = existing_providers
                .iter()
                .any(|p| p.provider_kind == ProviderKind::Local);

            if !has_local {
                engine
                    .add_provider(
                        ProviderKind::Local,
                        "On-device storage",
                        &ProviderConfig::Local {
                            root_dir: local_root.into(),
                        },
                    )
                    .await
                    .map_err(|e| format!("default provider init failed: {e}"))?;
            }

            let tls_identity = load_or_create_node_tls_identity(engine.store())
                .await
                .map_err(|e| format!("node TLS init failed: {e}"))?;

            let iroh_endpoint = match load_or_create_iroh_endpoint(engine.store()).await {
                Ok(ep) => {
                    set_global_iroh_endpoint(Arc::clone(&ep));
                    Some(ep)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to bind Android embedded iroh P2P endpoint; continuing with TLS-only");
                    None
                }
            };

            let shutdown = CancellationToken::new();
            let _worker = engine.spawn_worker_loop(shutdown.clone());
            let _maint = engine.spawn_maintenance_loop(
                Duration::from_secs(12 * 3600),
                Duration::from_secs(24 * 3600),
                shutdown.clone(),
            );

            let prov_count = engine
                .store()
                .list_providers()
                .await
                .map(|v| v.len())
                .unwrap_or(0);
            let vol_count = engine
                .store()
                .list_volumes()
                .await
                .map(|v| v.len())
                .unwrap_or(0);

            Ok::<_, String>((
                engine.clone(),
                tls_identity,
                iroh_endpoint,
                shutdown,
                EngineInfoDto {
                    db_path: db.clone(),
                    crypto_version: "v3".into(),
                    provider_count: prov_count,
                    volume_count: vol_count,
                    unlocked_count: engine.unlocked_volume_ids().len(),
                },
            ))
        })?;

        let mut guard = state_cell()
            .lock()
            .map_err(|_| "engine state lock poisoned".to_owned())?;
        if let Some(prev) = guard.take() {
            prev.saf_write_staging.purge();
            prev.shutdown.cancel();
        }
        *guard = Some(AndroidEngineState {
            engine,
            shutdown,
            active_bridge: Arc::new(AsyncMutex::new(None)),
            oauth_status: Arc::new(Mutex::new(OAuthStatusDto::default())),
            db_path: info.db_path.clone(),
            default_device_name,
            tls_identity,
            iroh_endpoint,
            peer_server_slot: Arc::new(AsyncMutex::new(None)),
            mobile_peer_port: Arc::new(AtomicU16::new(0)),
            mobile_peer_host,
            mobile_allow_lan,
            mobile_bound_loopback,
            mobile_active_pairing,
            saf_read_streams: Arc::new(Mutex::new(HashMap::new())),
            saf_write_staging,
            saf_write_streams: Arc::new(Mutex::new(HashMap::new())),
            next_saf_handle: Arc::new(AtomicI64::new(1)),
        });

        Ok(info)
    })();

    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeListVolumes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<Vec<VolumeDto>, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let vols = engine
                .store()
                .list_volumes()
                .await
                .map_err(|e| e.to_string())?;
            let unlocked = engine.unlocked_volume_ids();
            Ok(vols
                .into_iter()
                .map(|v| {
                    let is_open = unlocked.contains(&v.id);
                    map_volume_dto(v, is_open)
                })
                .collect())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeCreateVolume<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    name: JString<'local>,
    description: JString<'local>,
    kind: JString<'local>,
    target_provider_id: jlong,
    passphrase: JString<'local>,
) -> jstring {
    let res: Result<VolumeDto, String> = (|| {
        let name = read_jstring(&mut env, &name, "name")?;
        let description = read_jstring(&mut env, &description, "description")?;
        let kind_str = read_jstring(&mut env, &kind, "kind")?;
        let pass = read_jstring(&mut env, &passphrase, "passphrase")?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;

        rt.block_on(async {
            let providers = engine
                .store()
                .list_providers()
                .await
                .map_err(|e| e.to_string())?;
            let is_single = kind_str.eq_ignore_ascii_case("single_cloud")
                || kind_str.eq_ignore_ascii_case("enterprise");
            let vol_kind = if is_single {
                VolumeKind::Enterprise
            } else {
                VolumeKind::Standard
            };
            let target = if target_provider_id > 0 {
                Some(target_provider_id)
            } else if vol_kind == VolumeKind::Enterprise {
                providers.first().map(|p| p.id)
            } else {
                None
            };
            if vol_kind == VolumeKind::Enterprise && target.is_none() {
                return Err("Add or pair at least one storage provider first.".into());
            }
            let (k, m) = if vol_kind == VolumeKind::Enterprise {
                (1u16, 0u16)
            } else {
                (10u16, 4u16)
            };
            let vol = engine
                .create_volume(
                    name.trim(),
                    description.trim(),
                    vol_kind,
                    target,
                    k,
                    m,
                    &SecretString::from(pass),
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(map_volume_dto(vol, true))
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeUnlockVolume<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    passphrase: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let pass = read_jstring(&mut env, &passphrase, "passphrase")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .unlock_volume(&vid, &SecretString::from(pass))
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

fn cancel_all_saf_streams() {
    if let Ok(guard) = state_cell().lock() {
        if let Some(st) = guard.as_ref() {
            if let Ok(mut map) = st.saf_read_streams.lock() {
                for (_, stream) in map.drain() {
                    stream.cancel_prefetches();
                }
            }
            if let Ok(mut wmap) = st.saf_write_streams.lock() {
                wmap.clear();
            }
            st.saf_write_staging.purge();
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeLockVolume<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, bridge, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            if let Some(b) = bridge.lock().await.take() {
                b.shutdown();
            }
            cancel_all_saf_streams();
            engine.lock_volume(&vid);
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeLockAll<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let (engine, bridge, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            if let Some(b) = bridge.lock().await.take() {
                b.shutdown();
            }
            cancel_all_saf_streams();
            engine.lock_all_volumes();
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeDeleteVolume<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .delete_volume(&vid)
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeScrubVolume<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
) -> jstring {
    let res: Result<usize, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let queued = engine
                .enqueue_scrub_volume(&vid)
                .await
                .map_err(|e| e.to_string())?;
            let _ = engine.drain_jobs().await;
            Ok(queued)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeListProviders<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<Vec<ProviderDto>, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let list = engine
                .store()
                .list_providers()
                .await
                .map_err(|e| e.to_string())?;
            Ok(list.into_iter().map(map_provider_dto).collect())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeLinkLocalProvider<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    display_name: JString<'local>,
    root_path: JString<'local>,
) -> jstring {
    let res: Result<ProviderDto, String> = (|| {
        let display_name = read_jstring(&mut env, &display_name, "displayName")?;
        let root_path = read_jstring(&mut env, &root_path, "rootPath")?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let prov = engine
                .add_provider(
                    ProviderKind::Local,
                    display_name.trim(),
                    &ProviderConfig::Local {
                        root_dir: root_path.trim().into(),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(map_provider_dto(prov))
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeLinkS3Provider<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    display_name: JString<'local>,
    kind: JString<'local>,
    endpoint_url: JString<'local>,
    region: JString<'local>,
    bucket: JString<'local>,
    access_key: JString<'local>,
    secret_key: JString<'local>,
    allow_http: jboolean,
) -> jstring {
    let res: Result<ProviderDto, String> = (|| {
        let display_name = read_jstring(&mut env, &display_name, "displayName")?;
        let kind_str = read_jstring(&mut env, &kind, "kind")?;
        let endpoint = read_jstring(&mut env, &endpoint_url, "endpointUrl")?;
        let region = read_jstring(&mut env, &region, "region")?;
        let bucket = read_jstring(&mut env, &bucket, "bucket")?;
        let access_key = read_jstring(&mut env, &access_key, "accessKey")?;
        let secret_key = read_jstring(&mut env, &secret_key, "secretKey")?;
        let pkind = match kind_str.to_ascii_lowercase().as_str() {
            "r2" => ProviderKind::R2,
            "b2" => ProviderKind::B2,
            _ => ProviderKind::S3,
        };
        let ep = endpoint.trim().to_owned();
        let cfg = ProviderConfig::S3 {
            endpoint_url: if ep.is_empty() { None } else { Some(ep) },
            region: region.trim().to_owned(),
            bucket: bucket.trim().to_owned(),
            access_key: access_key.trim().to_owned(),
            secret_key: secret_key.trim().to_owned(),
            allow_http: allow_http == JNI_TRUE,
            kind: pkind,
        };

        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let prov = engine
                .add_provider(pkind, display_name.trim(), &cfg)
                .await
                .map_err(|e| e.to_string())?;
            Ok(map_provider_dto(prov))
        })
    })();
    finish_json_result(&mut env, res)
}

async fn find_existing_mobile_oauth_creds(
    engine: &AetherEngine,
    kind: ProviderKind,
) -> Option<(String, Option<String>)> {
    let list = engine.store().list_providers().await.ok()?;
    for row in list {
        if row.provider_kind != kind {
            continue;
        }
        let Ok((_, cfg_bytes)) = engine.store().get_provider_with_config(row.id).await else {
            continue;
        };
        if let Ok(cfg) = serde_json::from_slice::<ProviderConfig>(&cfg_bytes) {
            match (kind, cfg) {
                (
                    ProviderKind::Gdrive,
                    ProviderConfig::GoogleDrive {
                        client_id,
                        client_secret,
                        ..
                    },
                )
                | (
                    ProviderKind::Dropbox,
                    ProviderConfig::Dropbox {
                        client_id,
                        client_secret,
                        ..
                    },
                ) if !client_id.trim().is_empty() => {
                    return Some((client_id, client_secret));
                }
                _ => {}
            }
        }
    }
    None
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeGetOAuthAvailability<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<OAuthAvailabilityDto, String> = (|| {
        let builtin_g = has_builtin_oauth_credentials(OAuthProviderKind::GoogleDrive);
        let builtin_d = has_builtin_oauth_credentials(OAuthProviderKind::Dropbox);
        if builtin_g && builtin_d {
            return Ok(OAuthAvailabilityDto {
                google_drive: true,
                dropbox: true,
            });
        }
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let google_drive = builtin_g
                || find_existing_mobile_oauth_creds(&engine, ProviderKind::Gdrive)
                    .await
                    .is_some();
            let dropbox = builtin_d
                || find_existing_mobile_oauth_creds(&engine, ProviderKind::Dropbox)
                    .await
                    .is_some();
            Ok(OAuthAvailabilityDto {
                google_drive,
                dropbox,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeStartOAuth<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    kind: JString<'local>,
    client_id: JString<'local>,
    client_secret: JString<'local>,
) -> jstring {
    let res: Result<OAuthStatusDto, String> = (|| {
        let kind_str = read_jstring(&mut env, &kind, "kind")?;
        let client_id = read_jstring(&mut env, &client_id, "clientId")?;
        let client_secret = read_jstring(&mut env, &client_secret, "clientSecret")?;
        let (oauth_kind, provider_kind, provider_name) =
            if kind_str.eq_ignore_ascii_case("dropbox") {
                (OAuthProviderKind::Dropbox, ProviderKind::Dropbox, "Dropbox")
            } else {
                (
                    OAuthProviderKind::GoogleDrive,
                    ProviderKind::Gdrive,
                    "Google Drive",
                )
            };

        let (engine, _, oauth_status, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let (cid, secret_opt) = match resolve_oauth_client_credentials(
                oauth_kind,
                Some(client_id.as_str()),
                Some(client_secret.as_str()),
            ) {
                Ok(pair) => pair,
                Err(err) => find_existing_mobile_oauth_creds(&engine, provider_kind)
                    .await
                    .ok_or_else(|| err.to_string())?,
            };
            let handle = start_pkce_loopback(oauth_kind, &cid)
                .await
                .map_err(|e| e.to_string())?;
            let url = handle.authorize_url.clone();
            let pending = OAuthStatusDto {
                state: "pending".into(),
                message: format!("Waiting for {provider_name} authorization"),
                authorize_url: Some(url),
            };
            if let Ok(mut g) = oauth_status.lock() {
                *g = pending.clone();
            }

            let status_c = Arc::clone(&oauth_status);
            tokio::spawn(async move {
                let outcome = match handle.wait_for_code.await {
                    Ok(code) => {
                        match exchange_oauth_code(
                            oauth_kind,
                            &cid,
                            secret_opt.as_deref(),
                            &code,
                            &handle.pkce.code_verifier,
                            &handle.redirect_uri,
                        )
                        .await
                        {
                            Ok(cfg) => engine
                                .add_provider(provider_kind, provider_name, &cfg)
                                .await
                                .map(|_| format!("Linked {provider_name}"))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        }
                    }
                    Err(e) => Err(e.to_string()),
                };

                if let Ok(mut g) = status_c.lock() {
                    match outcome {
                        Ok(msg) => {
                            *g = OAuthStatusDto {
                                state: "completed".into(),
                                message: msg,
                                authorize_url: None,
                            };
                        }
                        Err(err) => {
                            *g = OAuthStatusDto {
                                state: "failed".into(),
                                message: err,
                                authorize_url: None,
                            };
                        }
                    }
                }
            });

            Ok(pending)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativePollOAuthStatus<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<OAuthStatusDto, String> = (|| {
        let (_, _, oauth_status, _) = get_engine_snapshot()?;
        let cur = oauth_status
            .lock()
            .map_err(|_| "oauth lock poisoned".to_owned())?
            .clone();
        Ok(cur)
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeProbeProviders<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<Vec<ProviderDto>, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let _ = engine
                .check_all_providers_health()
                .await
                .map_err(|e| e.to_string())?;
            let list = engine
                .store()
                .list_providers()
                .await
                .map_err(|e| e.to_string())?;
            Ok(list.into_iter().map(map_provider_dto).collect())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeUnlinkProvider<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    provider_id: jlong,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .unlink_provider(provider_id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeListDirectory<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    parent_id: jlong,
) -> jstring {
    let res: Result<DirectoryDto, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let parent = if parent_id > 0 { Some(parent_id) } else { None };
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let vol = engine
                .store()
                .get_volume(&vid)
                .await
                .map_err(|e| e.to_string())?;
            let listing = engine
                .list_directory(&vid, parent)
                .await
                .map_err(|e| e.to_string())?;
            let pinned_ids: std::collections::HashSet<i64> = engine
                .list_pinned_file_ids()
                .await
                .unwrap_or_default()
                .into_iter()
                .collect();
            Ok(DirectoryDto {
                folders: listing
                    .folders
                    .into_iter()
                    .map(|f| FolderDto {
                        id: f.id,
                        volume_id: f.volume_id.to_string(),
                        parent_id: f.parent_id,
                        name: f.name,
                        created_at: f.created_at.to_rfc3339(),
                    })
                    .collect(),
                files: listing
                    .files
                    .into_iter()
                    .map(|f| {
                        let pinned = pinned_ids.contains(&f.id);
                        map_file_dto(f, &vol.name, pinned)
                    })
                    .collect(),
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeListRecentFiles<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    limit: jint,
) -> jstring {
    let res: Result<Vec<FileDto>, String> = (|| {
        let max_items = usize::try_from(limit.max(1)).unwrap_or(12);
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let vols = engine
                .store()
                .list_volumes()
                .await
                .map_err(|e| e.to_string())?;
            let pinned_ids: std::collections::HashSet<i64> = engine
                .list_pinned_file_ids()
                .await
                .unwrap_or_default()
                .into_iter()
                .collect();
            let mut out = Vec::new();
            for v in vols {
                if !engine.is_volume_unlocked(&v.id) {
                    continue;
                }
                if let Ok(listing) = engine.list_directory(&v.id, None).await {
                    for f in listing.files {
                        let pinned = pinned_ids.contains(&f.id);
                        out.push(map_file_dto(f, &v.name, pinned));
                    }
                }
            }
            out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            out.truncate(max_items);
            Ok(out)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeCreateFolder<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    parent_id: jlong,
    name: JString<'local>,
) -> jstring {
    let res: Result<FolderDto, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let name = read_jstring(&mut env, &name, "name")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let parent = if parent_id > 0 { Some(parent_id) } else { None };
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let f = engine
                .create_folder(&vid, parent, name.trim())
                .await
                .map_err(|e| e.to_string())?;
            Ok(FolderDto {
                id: f.id,
                volume_id: f.volume_id.to_string(),
                parent_id: f.parent_id,
                name: f.name,
                created_at: f.created_at.to_rfc3339(),
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeDeleteFolder<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    folder_id: jlong,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .delete_folder(folder_id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeDeleteFile<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_id: jlong,
) -> jstring {
    let res: Result<usize, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .delete_file(file_id)
                .await
                .map_err(|e| e.to_string())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeUploadFile<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    parent_id: jlong,
    local_path: JString<'local>,
    mime_type: JString<'local>,
) -> jstring {
    let res: Result<FileDto, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let local_path = read_jstring(&mut env, &local_path, "localPath")?;
        let mime_type = read_jstring(&mut env, &mime_type, "mimeType")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let parent = if parent_id > 0 { Some(parent_id) } else { None };
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let vol = engine
                .store()
                .get_volume(&vid)
                .await
                .map_err(|e| e.to_string())?;
            let f = engine
                .upload_file(
                    &vid,
                    parent,
                    Path::new(&local_path),
                    &mime_type,
                    UploadOptions::default(),
                    CancellationToken::new(),
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(map_file_dto(f, &vol.name, false))
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeDownloadFile<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_id: jlong,
    dest_path: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let dest = read_jstring(&mut env, &dest_path, "destPath")?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .download_file(file_id, Path::new(&dest), CancellationToken::new())
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeLoadThumbnail<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_id: jlong,
) -> jbyteArray {
    let bytes_opt: Option<Vec<u8>> = (|| {
        let (engine, _, _, _) = get_engine_snapshot().ok()?;
        let rt = runtime().ok()?;
        let res = rt.block_on(engine.load_decrypted_thumbnail(file_id)).ok()??;
        Some(res.to_vec())
    })();

    match bytes_opt {
        Some(bytes) if !bytes.is_empty() => match env.byte_array_from_slice(&bytes) {
            Ok(arr) => arr.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        _ => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeOpenMediaStream<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_id: jlong,
) -> jstring {
    let res: Result<MediaStreamDto, String> = (|| {
        let (engine, active_bridge, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            if let Some(prev) = active_bridge.lock().await.take() {
                prev.shutdown();
            }
            let (stream, file, _meta) = engine
                .open_seekable_stream(file_id)
                .await
                .map_err(|e| e.to_string())?;
            if file.size_bytes > 0 {
                stream.read_range(0, 1).await.map_err(|e| {
                    tracing::warn!(file_id, error = %e, "Failed to pre-warm video stream");
                    format!("Failed to load video stream: {e}")
                })?;
            }
            let mime = file.mime_type.clone();
            let bridge = LocalRangeBridge::start(stream, mime.clone())
                .await
                .map_err(|e| e.to_string())?;
            let url = bridge.url().to_owned();
            *active_bridge.lock().await = Some(bridge);
            Ok(MediaStreamDto {
                url,
                file_name: file.name,
                mime_type: mime,
                size_bytes: file.size_bytes,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeCloseMediaStream<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let (_, active_bridge, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            if let Some(prev) = active_bridge.lock().await.take() {
                prev.shutdown();
            }
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeSnapshotActivity<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<ActivityDto, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let transfers: Vec<TransferDto> = engine
                .subscribe_transfers()
                .borrow()
                .values()
                .map(|t| TransferDto {
                    transfer_id: t.transfer_id.to_string(),
                    volume_id: t.volume_id.to_string(),
                    name: t.name.clone(),
                    kind: match t.kind {
                        TransferKind::Upload => "upload".into(),
                        TransferKind::Download => "download".into(),
                    },
                    stage: match t.stage {
                        TransferStage::Queued => "queued".into(),
                        TransferStage::Encrypting => "encrypting".into(),
                        TransferStage::Transferring => "transferring".into(),
                        TransferStage::Complete => "complete".into(),
                        TransferStage::Error => "error".into(),
                        TransferStage::Cancelled => "cancelled".into(),
                    },
                    total_bytes: t.total_bytes,
                    completed_bytes: t.completed_bytes,
                    error: t.error.clone(),
                })
                .collect();

            let (counts, jobs) = engine
                .job_status(40)
                .await
                .map_err(|e| e.to_string())?;
            Ok(ActivityDto {
                transfers,
                job_counts: JobCountsDto {
                    queued: counts.queued,
                    running: counts.running,
                    completed: counts.completed,
                    failed: counts.failed,
                },
                jobs: jobs
                    .into_iter()
                    .map(|j| JobDto {
                        id: j.id,
                        job_type: match j.job_type {
                            JobType::DeleteShard => "delete_shard".into(),
                            JobType::BackupShard => "backup_shard".into(),
                            JobType::ScrubChunk => "scrub_chunk".into(),
                            JobType::GcSweep => "gc_sweep".into(),
                        },
                        status: match j.status {
                            JobStatus::Queued => "queued".into(),
                            JobStatus::Running => "running".into(),
                            JobStatus::Completed => "completed".into(),
                            JobStatus::Failed => "failed".into(),
                            JobStatus::Paused => "paused".into(),
                        },
                        attempts: j.attempts,
                        max_attempts: j.max_attempts,
                        last_error: j.last_error,
                        created_at: j.created_at.to_rfc3339(),
                    })
                    .collect(),
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeDrainJobs<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<usize, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async { engine.drain_jobs().await.map_err(|e| e.to_string()) })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeRetryFailedJobs<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<u64, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async { engine.retry_failed_jobs().await.map_err(|e| e.to_string()) })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeRunGc<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<usize, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .enqueue_gc_sweep(24)
                .await
                .map_err(|e| e.to_string())?;
            engine.drain_jobs().await.map_err(|e| e.to_string())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeSetMobilePeerServerEnabled<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    enabled: jboolean,
    allow_lan: jboolean,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let want_enabled = enabled == JNI_TRUE;
        let want_lan = allow_lan == JNI_TRUE;
        let (
            engine,
            tls_id,
            iroh_endpoint,
            default_device_name,
            peer_port,
            peer_host,
            allow_lan_flag,
            bound_loopback_flag,
            active_pairing,
            server_slot,
            root_shutdown,
        ) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            (
                st.engine.clone(),
                st.tls_identity.clone(),
                st.iroh_endpoint.clone(),
                st.default_device_name.clone(),
                Arc::clone(&st.mobile_peer_port),
                Arc::clone(&st.mobile_peer_host),
                Arc::clone(&st.mobile_allow_lan),
                Arc::clone(&st.mobile_bound_loopback),
                Arc::clone(&st.mobile_active_pairing),
                Arc::clone(&st.peer_server_slot),
                st.shutdown.clone(),
            )
        };
        allow_lan_flag.store(want_lan, Ordering::Relaxed);
        let desired_bind_ip = resolve_mobile_bind_ip(&peer_host, want_lan);
        let rt = runtime()?;
        rt.block_on(async move {
            let mut slot = server_slot.lock().await;
            if want_enabled {
                if let Some(ref running) = *slot {
                    if running.bind_ip == desired_bind_ip
                        && running.port == DEFAULT_MOBILE_PEER_PORT
                        && !running.task.is_finished()
                    {
                        peer_port.store(running.port, Ordering::Relaxed);
                        bound_loopback_flag
                            .store(running.bind_ip.is_loopback(), Ordering::Relaxed);
                        return Ok(true);
                    }
                }
            }
            if let Some(mut prev) = slot.take() {
                prev.cancel.cancel();
                if tokio::time::timeout(Duration::from_secs(2), &mut prev.task)
                    .await
                    .is_err()
                {
                    prev.task.abort();
                    let _ = tokio::time::timeout(Duration::from_millis(250), &mut prev.task).await;
                }
            }
            peer_port.store(0, Ordering::Relaxed);
            if !want_enabled {
                return Ok(true);
            }
            let srv_shutdown = root_shutdown.child_token();
            let started = start_mobile_peer_server(
                engine,
                tls_id,
                iroh_endpoint,
                default_device_name,
                peer_port,
                peer_host,
                allow_lan_flag,
                bound_loopback_flag,
                desired_bind_ip,
                active_pairing,
                srv_shutdown.clone(),
            )
            .await;
            if let Some((port, task)) = started {
                *slot = Some(RunningMobileServer {
                    cancel: srv_shutdown,
                    bind_ip: desired_bind_ip,
                    port,
                    task,
                });
                Ok(true)
            } else {
                Ok(false)
            }
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeSetMobilePeerHost<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    host: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let host_str = read_jstring(&mut env, &host, "host")?;
        set_mobile_peer_host(&host_str);
        Ok(true)
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativePairWithDesktop<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    pairing_code: JString<'local>,
    device_id: JString<'local>,
    device_name: JString<'local>,
) -> jstring {
    let res: Result<PairResultDto, String> = (|| {
        let raw_code = read_jstring(&mut env, &pairing_code, "pairingCode")?;
        let device_id = read_jstring(&mut env, &device_id, "deviceId")?;
        let device_name = read_jstring(&mut env, &device_name, "deviceName")?;

        let payload = PairingPayload::parse(&raw_code).map_err(|e| e.to_string())?;
        let peer_url = payload.url.trim_end_matches('/').to_owned();
        let (engine, self_cert_sha256, iroh_ep) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            (
                st.engine.clone(),
                st.tls_identity.cert_sha256_b64.clone(),
                st.iroh_endpoint.clone(),
            )
        };
        let self_base_url = get_mobile_peer_base_url();
        let self_iroh = iroh_info_of(iroh_ep.as_ref());
        let self_iroh_id = self_iroh.as_ref().map(|(id, _)| id.as_str());
        let rt = runtime()?;

        rt.block_on(async {
            let mut client = PeerClient::for_pinned(payload.cert_sha256.as_deref())
                .map_err(|e| e.to_string())?;
            if let Some(ref ep) = iroh_ep {
                client = client.with_iroh_endpoint(Arc::clone(ep));
            }
            let (bundle, desktop_name) = client
                .pair_with_desktop(&payload, device_id.trim(), device_name.trim())
                .await
                .map_err(|e| e.to_string())?;

            let device_token = bundle.device_token;
            let transport_key = bundle.transport_key_b64;
            let pinned_cert = bundle.cert_sha256.or(payload.cert_sha256);
            let peer_iroh_node_id = bundle.iroh_node_id.or(payload.iroh_node_id);
            let peer_iroh_relay_url = bundle.iroh_relay_url.or(payload.iroh_relay_url);
            let now = chrono::Utc::now().to_rfc3339();
            engine
                .store()
                .save_peer_config(&PeerConfigRecord {
                    peer_url: peer_url.clone(),
                    device_id: device_id.trim().to_owned(),
                    device_name: device_name.trim().to_owned(),
                    device_token: device_token.clone(),
                    transport_key: transport_key.clone(),
                    cert_sha256: pinned_cert.clone(),
                    iroh_node_id: peer_iroh_node_id.clone(),
                    iroh_relay_url: peer_iroh_relay_url.clone(),
                    last_sync_at: Some(now),
                })
                .await
                .map_err(|e| e.to_string())?;

            let providers_synced = apply_synced_providers(
                &engine,
                None,
                &bundle.providers,
                self_base_url.as_deref(),
                self_iroh_id,
            )
            .await?;
            let stats = engine
                .store()
                .merge_catalog_snapshot(&bundle.catalog)
                .await
                .map_err(|e| e.to_string())?;

            // Push Android's local storage provider + catalog immediately if peer hosting is active.
            let mut sync_client = PeerClient::for_pinned(pinned_cert.as_deref()).unwrap_or(client);
            if let Some(ref ep) = iroh_ep {
                sync_client = sync_client.with_iroh_endpoint(Arc::clone(ep));
            }
            let fallback_iroh = peer_iroh_node_id
                .as_deref()
                .map(|nid| (nid, peer_iroh_relay_url.as_deref()));
            let wire_key = transport_key.as_deref().unwrap_or(&device_token);
            if self_base_url.is_some() {
                if let Ok(local_snapshot) = export_mobile_catalog_snapshot(&engine).await {
                    if let Ok(mobile_providers) = build_mobile_export_providers(
                        &engine,
                        device_name.trim(),
                        &device_token,
                        Some(wire_key),
                        Some(&self_cert_sha256),
                        self_base_url.as_deref(),
                        self_iroh.as_ref().map(|(id, r)| (id.as_str(), r.as_deref())),
                    )
                    .await
                    {
                        if let Ok((sync_resp, remote_providers)) = sync_client
                            .sync_with_desktop_keys_with_iroh(
                                &peer_url,
                                &device_token,
                                wire_key,
                                local_snapshot,
                                &mobile_providers,
                                fallback_iroh,
                            )
                            .await
                        {
                            let _ = apply_synced_providers(
                                &engine,
                                None,
                                &remote_providers,
                                self_base_url.as_deref(),
                                self_iroh_id,
                            )
                            .await;
                            let _ = engine
                                .store()
                                .merge_catalog_snapshot(&sync_resp.catalog)
                                .await;
                        }
                    }
                }
            }

            Ok(PairResultDto {
                peer_url,
                desktop_name,
                providers_synced,
                volumes_synced: stats.volumes_upserted,
                files_synced: stats.files_upserted,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeSyncWithDesktop<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<SyncResultDto, String> = (|| {
        let (engine, self_cert_sha256, default_device_name, iroh_ep) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            (
                st.engine.clone(),
                st.tls_identity.cert_sha256_b64.clone(),
                st.default_device_name.clone(),
                st.iroh_endpoint.clone(),
            )
        };
        let self_base_url = get_mobile_peer_base_url();
        let self_iroh = iroh_info_of(iroh_ep.as_ref());
        let self_iroh_id = self_iroh.as_ref().map(|(id, _)| id.clone());
        let rt = runtime()?;
        rt.block_on(async {
            let peer_opt = engine
                .store()
                .load_peer_config()
                .await
                .map_err(|e| e.to_string())?;

            let self_norm = self_base_url
                .as_deref()
                .map(|u| u.trim().trim_end_matches('/').to_owned());
            let upstream_norm = peer_opt
                .as_ref()
                .map(|p| p.peer_url.trim().trim_end_matches('/').to_owned());
            let upstream_iroh_id = peer_opt
                .as_ref()
                .and_then(|p| p.iroh_node_id.clone());

            let raw_providers = engine
                .store()
                .export_providers_with_sync_keys()
                .await
                .map_err(|e| e.to_string())?;
            struct AndroidExtraPeer {
                base_url: String,
                auth_token: String,
                cert_sha256: Option<String>,
                wire_key_b64: Option<String>,
                iroh_node_id: Option<String>,
                iroh_relay_url: Option<String>,
            }
            let mut extra_peers: Vec<AndroidExtraPeer> = Vec::new();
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
                let norm = base_url.trim().trim_end_matches('/').to_owned();
                if norm.is_empty()
                    || self_norm.as_deref() == Some(norm.as_str())
                    || (self_iroh_id.is_some() && iroh_node_id == self_iroh_id)
                    || upstream_norm.as_deref() == Some(norm.as_str())
                    || (upstream_iroh_id.is_some() && iroh_node_id == upstream_iroh_id)
                    || auth_token.trim().is_empty()
                {
                    continue;
                }
                if !extra_peers
                    .iter()
                    .any(|p| p.base_url == norm || (p.iroh_node_id.is_some() && p.iroh_node_id == iroh_node_id))
                {
                    extra_peers.push(AndroidExtraPeer {
                        base_url: norm,
                        auth_token,
                        cert_sha256,
                        wire_key_b64,
                        iroh_node_id,
                        iroh_relay_url,
                    });
                }
            }

            if peer_opt.is_none() && extra_peers.is_empty() {
                let has_paired_children = engine
                    .store()
                    .list_paired_devices()
                    .await
                    .map(|devs| devs.into_iter().any(|d| !d.revoked))
                    .unwrap_or(false);
                if has_paired_children {
                    return Err("No reachable peer storage endpoints yet — enable Peer Host Service on a paired phone or tap Sync now from that device.".to_owned());
                }
                return Err("Not paired with any peer yet".to_owned());
            }

            let local_dev_name = peer_opt
                .as_ref()
                .map(|p| p.device_name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default_device_name.clone());

            let mut peers_succeeded = 0usize;
            let mut providers_synced = 0usize;
            let mut volumes_upserted = 0usize;
            let mut folders_upserted = 0usize;
            let mut files_upserted = 0usize;
            let mut tombstones_applied = 0usize;
            let mut last_server_time = chrono::Utc::now().to_rfc3339();
            let mut last_err: Option<String> = None;

            if let Some(ref peer_cfg) = peer_opt {
                let mut client = PeerClient::for_pinned(peer_cfg.cert_sha256.as_deref())
                    .map_err(|e| e.to_string())?;
                if let Some(ref ep) = iroh_ep {
                    client = client.with_iroh_endpoint(Arc::clone(ep));
                }
                let wire_key = peer_cfg
                    .transport_key
                    .as_deref()
                    .unwrap_or(&peer_cfg.device_token);
                let local_snapshot = export_mobile_catalog_snapshot(&engine).await?;
                let outgoing_providers = build_mobile_export_providers(
                    &engine,
                    &peer_cfg.device_name,
                    &peer_cfg.device_token,
                    Some(wire_key),
                    Some(&self_cert_sha256),
                    self_base_url.as_deref(),
                    self_iroh.as_ref().map(|(id, r)| (id.as_str(), r.as_deref())),
                )
                .await?;
                let (up_nid, up_relay) = resolve_upstream_iroh(&engine, peer_cfg).await;
                let fallback_iroh = up_nid.as_deref().map(|nid| (nid, up_relay.as_deref()));
                match client
                    .sync_with_desktop_keys_with_iroh(
                        &peer_cfg.peer_url,
                        &peer_cfg.device_token,
                        wire_key,
                        local_snapshot,
                        &outgoing_providers,
                        fallback_iroh,
                    )
                    .await
                {
                    Ok((sync_resp, remote_providers)) => {
                        backfill_upstream_iroh(
                            &engine,
                            &peer_cfg.peer_url,
                            sync_resp.iroh_node_id.as_deref(),
                            sync_resp.iroh_relay_url.as_deref(),
                            &remote_providers,
                        )
                        .await;
                        let pcount = apply_synced_providers(
                            &engine,
                            None,
                            &remote_providers,
                            self_base_url.as_deref(),
                            self_iroh_id.as_deref(),
                        )
                        .await?;
                        let stats = engine
                            .store()
                            .merge_catalog_snapshot(&sync_resp.catalog)
                            .await
                            .map_err(|e| e.to_string())?;
                        engine
                            .store()
                            .update_peer_last_sync(&sync_resp.server_time)
                            .await
                            .map_err(|e| e.to_string())?;
                        peers_succeeded += 1;
                        providers_synced += pcount;
                        volumes_upserted += stats.volumes_upserted;
                        folders_upserted += stats.folders_upserted;
                        files_upserted += stats.files_upserted;
                        tombstones_applied += stats.tombstones_applied;
                        last_server_time = sync_resp.server_time;
                    }
                    Err(e) => {
                        last_err = Some(e.to_string());
                    }
                }
            }

            let mut extra_changes = 0usize;
            for target in extra_peers {
                let mut client = match PeerClient::for_pinned(target.cert_sha256.as_deref()) {
                    Ok(c) => c,
                    Err(e) => {
                        if last_err.is_none() {
                            last_err = Some(e.to_string());
                        }
                        continue;
                    }
                };
                if let Some(ref ep) = iroh_ep {
                    client = client.with_iroh_endpoint(Arc::clone(ep));
                }
                let wire_key = target.wire_key_b64.as_deref().unwrap_or(&target.auth_token);
                let local_snapshot = export_mobile_catalog_snapshot(&engine).await?;
                let self_access_token = peer_opt
                    .as_ref()
                    .map(|p| p.device_token.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(target.auth_token.as_str());
                let self_wire_key = peer_opt
                    .as_ref()
                    .and_then(|p| p.transport_key.as_deref())
                    .unwrap_or(wire_key);
                let outgoing_providers = build_mobile_export_providers(
                    &engine,
                    &local_dev_name,
                    self_access_token,
                    Some(self_wire_key),
                    Some(&self_cert_sha256),
                    self_base_url.as_deref(),
                    self_iroh.as_ref().map(|(id, r)| (id.as_str(), r.as_deref())),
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
                        &outgoing_providers,
                        fallback_iroh,
                    )
                    .await
                {
                    Ok((sync_resp, remote_providers)) => {
                        let pcount = apply_synced_providers(
                            &engine,
                            None,
                            &remote_providers,
                            self_base_url.as_deref(),
                            self_iroh_id.as_deref(),
                        )
                        .await?;
                        let stats = engine
                            .store()
                            .merge_catalog_snapshot(&sync_resp.catalog)
                            .await
                            .map_err(|e| e.to_string())?;
                        peers_succeeded += 1;
                        providers_synced += pcount;
                        volumes_upserted += stats.volumes_upserted;
                        folders_upserted += stats.folders_upserted;
                        files_upserted += stats.files_upserted;
                        tombstones_applied += stats.tombstones_applied;
                        extra_changes += pcount
                            + stats.volumes_upserted
                            + stats.folders_upserted
                            + stats.files_upserted
                            + stats.tombstones_applied;
                        last_server_time = sync_resp.server_time;
                    }
                    Err(e) => {
                        if last_err.is_none() {
                            last_err = Some(e.to_string());
                        }
                    }
                }
            }

            if peers_succeeded == 0 {
                return Err(last_err.unwrap_or_else(|| "Peer sync failed".to_owned()));
            }

            if extra_changes > 0 && peer_opt.is_some() {
                sync_with_upstream_peer_once(
                    engine.clone(),
                    self_base_url.clone(),
                    Some(self_cert_sha256.clone()),
                    iroh_ep.clone(),
                )
                .await;
            }

            Ok(SyncResultDto {
                providers_synced,
                volumes_upserted,
                folders_upserted,
                files_upserted,
                tombstones_applied,
                server_time: last_server_time,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeDesktopStatus<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<DesktopStatusDto, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let peer_opt = engine
                .store()
                .load_peer_config()
                .await
                .map_err(|e| e.to_string())?;
            let Some(peer) = peer_opt else {
                return Ok(DesktopStatusDto {
                    paired: false,
                    peer_url: None,
                    device_name: None,
                    last_sync_at: None,
                    online: false,
                    latency_ms: None,
                });
            };
            let iroh_ep = state_cell()
                .lock()
                .ok()
                .and_then(|g| g.as_ref().and_then(|st| st.iroh_endpoint.clone()));
            let mut client = PeerClient::for_pinned(peer.cert_sha256.as_deref())
                .map_err(|e| e.to_string())?;
            if let Some(ep) = iroh_ep {
                client = client.with_iroh_endpoint(ep);
            }
            let (up_nid, up_relay) = resolve_upstream_iroh(&engine, &peer).await;
            let fallback_iroh = up_nid.as_deref().map(|nid| (nid, up_relay.as_deref()));
            let (online, latency_ms) = match client
                .check_health_authed_with_iroh(&peer.peer_url, &peer.device_token, fallback_iroh)
                .await
            {
                Ok((health, ms)) => {
                    if health.iroh_node_id.is_some() || health.iroh_relay_url.is_some() {
                        let _ = engine
                            .store()
                            .update_peer_iroh(
                                health.iroh_node_id.as_deref(),
                                health.iroh_relay_url.as_deref(),
                            )
                            .await;
                    }
                    (true, Some(ms))
                }
                Err(_) => (false, None),
            };
            Ok(DesktopStatusDto {
                paired: true,
                peer_url: Some(peer.peer_url),
                device_name: Some(peer.device_name),
                last_sync_at: peer.last_sync_at,
                online,
                latency_ms,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeUnpairDesktop<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .store()
                .clear_peer_config()
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeEngineInfo<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<EngineInfoDto, String> = (|| {
        let (engine, _, _, db_path) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let prov_count = engine
                .store()
                .list_providers()
                .await
                .map(|v| v.len())
                .unwrap_or(0);
            let vol_count = engine
                .store()
                .list_volumes()
                .await
                .map(|v| v.len())
                .unwrap_or(0);
            Ok(EngineInfoDto {
                db_path,
                crypto_version: "v3".into(),
                provider_count: prov_count,
                volume_count: vol_count,
                unlocked_count: engine.unlocked_volume_ids().len(),
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeGenerateDevicePairingCode<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    prefer_direct: jboolean,
) -> jstring {
    let res: Result<GeneratedPairingCodeDto, String> = (|| {
        let (engine, active_cell, self_base_url, self_cert_sha256, default_device_name, iroh_ep) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            let port = st.mobile_peer_port.load(Ordering::Relaxed);
            let allow_lan = st.mobile_allow_lan.load(Ordering::Relaxed);
            let bound_loopback = st.mobile_bound_loopback.load(Ordering::Relaxed);
            let host_url = resolve_mobile_advertised_url(
                port,
                &st.mobile_peer_host,
                allow_lan,
                bound_loopback,
                st.iroh_endpoint.as_ref(),
            );
            (
                st.engine.clone(),
                Arc::clone(&st.mobile_active_pairing),
                host_url,
                st.tls_identity.cert_sha256_b64.clone(),
                st.default_device_name.clone(),
                st.iroh_endpoint.clone(),
            )
        };
        let force_direct = prefer_direct == JNI_TRUE;
        let rt = runtime()?;
        rt.block_on(async move {
            let peer_opt = engine
                .store()
                .load_peer_config()
                .await
                .map_err(|e| e.to_string())?;

            if !force_direct {
                if let Some(ref peer_cfg) = peer_opt {
                    if let Ok(mut client) = PeerClient::for_pinned(peer_cfg.cert_sha256.as_deref()) {
                        if let Some(ref ep) = iroh_ep {
                            client = client.with_iroh_endpoint(Arc::clone(ep));
                        }
                        let (up_nid, up_relay) = resolve_upstream_iroh(&engine, peer_cfg).await;
                        let fallback_iroh = up_nid.as_deref().map(|nid| (nid, up_relay.as_deref()));
                        if let Ok(resp) = client
                            .request_delegated_pairing_with_iroh(
                                &peer_cfg.peer_url,
                                &peer_cfg.device_token,
                                fallback_iroh,
                            )
                            .await
                        {
                            return Ok(GeneratedPairingCodeDto {
                                pairing_uri: resp.pairing_uri,
                                expires_at: resp.expires_at,
                                mode: "desktop_delegated".into(),
                                host_name: format!(
                                    "{} (via {})",
                                    resp.desktop_name, peer_cfg.device_name
                                ),
                            });
                        }
                    }
                }
            }

            let url = self_base_url.ok_or_else(|| {
                if force_direct {
                    "Turn on Peer Host Service for direct phone-to-phone P2P pairing".to_owned()
                } else {
                    "Desktop is offline (or delegated pairing is disabled) and Phone Peer Host Service is not running".to_owned()
                }
            })?;

            let host_name = peer_opt
                .as_ref()
                .map(|p| p.device_name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default_device_name.clone());

            let (iroh_node_id, iroh_relay_url) = match iroh_info_of(iroh_ep.as_ref()) {
                Some((nid, r)) => (Some(nid), r),
                None => (None, None),
            };

            let pairing_id = Uuid::new_v4().to_string();
            let secret_b64 = generate_random_secret_b64url();
            let payload = PairingPayload {
                url,
                pairing_id: pairing_id.clone(),
                pairing_secret_b64: secret_b64.to_string(),
                desktop_name: host_name.clone(),
                cert_sha256: Some(self_cert_sha256),
                iroh_node_id,
                iroh_relay_url,
            };
            let secret = payload.secret_bytes().map_err(|e| e.to_string())?;
            let pairing_uri = payload.to_uri().map_err(|e| e.to_string())?;
            let expires_at_dt: DateTime<Utc> = Utc::now()
                + chrono::Duration::seconds(
                    i64::try_from(MOBILE_PAIRING_TTL.as_secs()).unwrap_or(120),
                );
            let expires_at_rfc3339 = expires_at_dt.to_rfc3339();

            let session = MobileActivePairing {
                pairing_id,
                secret: *secret,
                expires_at_instant: std::time::Instant::now() + MOBILE_PAIRING_TTL,
                host_name: host_name.clone(),
            };
            if let Ok(mut g) = active_cell.lock() {
                *g = Some(session);
            }

            Ok(GeneratedPairingCodeDto {
                pairing_uri,
                expires_at: expires_at_rfc3339,
                mode: "direct_phone".into(),
                host_name,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeListPairedPeers<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<Vec<PairedPeerDto>, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let self_device_id = engine
                .store()
                .load_peer_config()
                .await
                .ok()
                .flatten()
                .map(|p| p.device_id);
            let devs = engine
                .store()
                .list_paired_devices()
                .await
                .map_err(|e| e.to_string())?;
            Ok(devs
                .into_iter()
                .filter(|d| self_device_id.as_deref() != Some(d.device_id.as_str()))
                .map(|d| PairedPeerDto {
                    device_id: d.device_id,
                    device_name: d.device_name,
                    last_seen_at: d.last_seen_at,
                    revoked: d.revoked,
                    paired_via: d.paired_via,
                })
                .collect())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeRevokePairedPeer<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    device_id: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let id = read_jstring(&mut env, &device_id, "deviceId")?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .store()
                .revoke_paired_device(&id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeExportVolumeKey<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
) -> jbyteArray {
    let key_opt: Option<Vec<u8>> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId").ok()?;
        let vid: VolumeId = vid_str.parse().ok()?;
        let (engine, _, _, _) = get_engine_snapshot().ok()?;
        let raw = engine.export_unlocked_volume_key(&vid).ok()?;
        Some(raw.to_vec())
    })();
    match key_opt {
        Some(bytes) => env
            .byte_array_from_slice(&bytes)
            .map(|a| a.into_raw())
            .unwrap_or_else(|_| std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeUnlockVolumeWithKey<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    raw_key: JByteArray<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let key_bytes = env
            .convert_byte_array(&raw_key)
            .map_err(|e| format!("failed to read VMK bytes: {e}"))?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .unlock_volume_with_raw_key(&vid, &key_bytes)
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeGenerateRecoveryKit<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
) -> jstring {
    let res: Result<RecoveryKitDto, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let vol = engine
                .store()
                .get_volume(&vid)
                .await
                .map_err(|e| e.to_string())?;
            let kit = engine
                .generate_volume_recovery_kit(&vid)
                .await
                .map_err(|e| e.to_string())?;
            Ok(RecoveryKitDto {
                recovery_key: kit.recovery_key.to_string(),
                volume_name: vol.name,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeHasRecoveryKit<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .has_recovery_kit(&vid)
                .await
                .map_err(|e| e.to_string())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeRecoverVolume<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    recovery_key: JString<'local>,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let key = read_jstring(&mut env, &recovery_key, "recoveryKey")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .recover_volume_with_kit(&vid, &key, false)
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeGetVolumeHealth<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
) -> jstring {
    let res: Result<VolumeHealthDto, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            let h = engine
                .get_volume_health(&vid)
                .await
                .map_err(|e| e.to_string())?;
            let providers = h
                .providers
                .into_iter()
                .map(|p| VolumeProviderUsageDto {
                    provider_id: p.provider_id,
                    display_name: p.display_name,
                    kind: p.provider_kind.map(|k| provider_kind_tag(k).to_owned()),
                    status: p.provider_status,
                    latency_ms: p.latency_ms,
                    total_shards: p.total_shards,
                    healthy_shards: p.healthy_shards,
                    missing_shards: p.missing_shards,
                    corrupted_shards: p.corrupted_shards,
                    pending_shards: p.pending_shards,
                })
                .collect();
            Ok(VolumeHealthDto {
                total_chunks: h.total_chunks,
                at_risk_chunks: h.at_risk_chunks,
                total_shards: h.total_shards,
                healthy_shards: h.healthy_shards,
                missing_shards: h.missing_shards,
                corrupted_shards: h.corrupted_shards,
                pending_shards: h.pending_shards,
                providers,
            })
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeMigrateVolumeStorage<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    kind: JString<'local>,
    target_provider_id: jlong,
    data_shards: jint,
    parity_shards: jint,
) -> jstring {
    let res: Result<usize, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let kind_str = read_jstring(&mut env, &kind, "kind")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let vol_kind = if kind_str.eq_ignore_ascii_case("single_cloud")
            || kind_str.eq_ignore_ascii_case("enterprise")
        {
            VolumeKind::Enterprise
        } else {
            VolumeKind::Standard
        };
        let target_pid = if target_provider_id > 0 {
            Some(target_provider_id)
        } else {
            None
        };
        let k = u16::try_from(data_shards.max(1)).unwrap_or(10);
        let m = u16::try_from(parity_shards.max(0)).unwrap_or(4);
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .migrate_volume_storage(&vid, vol_kind, target_pid, k, m, CancellationToken::new())
                .await
                .map_err(|e| e.to_string())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeSetFilePinned<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_id: jlong,
    pinned: jboolean,
) -> jstring {
    let res: Result<bool, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let want_pin = pinned == JNI_TRUE;
        let rt = runtime()?;
        rt.block_on(async {
            if want_pin {
                engine
                    .pin_file_offline(file_id, CancellationToken::new())
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                engine
                    .unpin_file_offline(file_id)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(want_pin)
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeListPinnedFileIds<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let res: Result<Vec<i64>, String> = (|| {
        let (engine, _, _, _) = get_engine_snapshot()?;
        let rt = runtime()?;
        rt.block_on(async {
            engine
                .list_pinned_file_ids()
                .await
                .map_err(|e| e.to_string())
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeOpenSafReadStream<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_id: jlong,
) -> jstring {
    let res: Result<SafStreamHandleDto, String> = (|| {
        let (engine, streams_arc, next_handle_arc) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            (
                st.engine.clone(),
                Arc::clone(&st.saf_read_streams),
                Arc::clone(&st.next_saf_handle),
            )
        };
        let rt = runtime()?;
        let (stream, file) = rt.block_on(async {
            let (stream, file, _meta) = engine
                .open_seekable_stream(file_id)
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>((stream, file))
        })?;
        let handle = next_handle_arc.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = streams_arc.lock() {
            map.insert(handle, stream);
        } else {
            return Err("SAF stream map lock poisoned".to_owned());
        }
        Ok(SafStreamHandleDto {
            handle,
            file_name: file.name,
            mime_type: file.mime_type,
            size_bytes: file.size_bytes,
        })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeReadSafStreamRange<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    offset: jlong,
    length: jint,
) -> jbyteArray {
    if offset < 0 || length < 0 {
        return std::ptr::null_mut();
    }
    if length == 0 {
        return env
            .byte_array_from_slice(&[])
            .map(|a| a.into_raw())
            .unwrap_or_else(|_| std::ptr::null_mut());
    }
    let stream_opt: Option<AetherSeekableStream> = state_cell()
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref().and_then(|st| {
                st.saf_read_streams
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&handle).map(|s| s.clone_handle()))
            })
        });
    let Some(stream) = stream_opt else {
        return std::ptr::null_mut();
    };
    let Ok(rt) = runtime() else {
        return std::ptr::null_mut();
    };
    let Ok(bytes) = rt.block_on(stream.read_range(offset as u64, length as usize)) else {
        return std::ptr::null_mut();
    };
    env.byte_array_from_slice(&bytes)
        .map(|a| a.into_raw())
        .unwrap_or_else(|_| std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeCloseSafReadStream<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    let removed = state_cell().lock().ok().and_then(|g| {
        g.as_ref()
            .and_then(|st| st.saf_read_streams.lock().ok().and_then(|mut m| m.remove(&handle)))
    });
    if let Some(stream) = removed {
        stream.cancel_prefetches();
    }
    finish_json_result(&mut env, Ok(true))
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeOpenSafWriteStream<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    volume_id: JString<'local>,
    parent_id: jlong,
    file_name: JString<'local>,
    mime_type: JString<'local>,
    size_hint: jlong,
) -> jstring {
    let res: Result<SafWriteHandleDto, String> = (|| {
        let vid_str = read_jstring(&mut env, &volume_id, "volumeId")?;
        let fname = read_jstring(&mut env, &file_name, "fileName")?;
        let mime = read_jstring(&mut env, &mime_type, "mimeType")?;
        let vid: VolumeId = vid_str
            .parse()
            .map_err(|e: aether_domain::DomainError| e.to_string())?;
        let parent = if parent_id > 0 { Some(parent_id) } else { None };
        let (engine, staging, wmap_arc, next_handle_arc) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            (
                st.engine.clone(),
                Arc::clone(&st.saf_write_staging),
                Arc::clone(&st.saf_write_streams),
                Arc::clone(&st.next_saf_handle),
            )
        };
        let rt = runtime()?;
        let hint = u64::try_from(size_hint.max(0)).unwrap_or(0);
        let chunk_size = rt.block_on(async {
            engine
                .chunk_size_for_upload(&vid, &mime, hint, None)
                .await
                .map_err(|e| e.to_string())
        })?;
        let sid = StagingId::new();
        staging
            .begin_chunked(sid, usize::try_from(chunk_size).unwrap_or(4 * 1024 * 1024))
            .map_err(|e| e.to_string())?;
        let handle = next_handle_arc.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = wmap_arc.lock() {
            map.insert(
                handle,
                SafWriteStreamState {
                    staging_id: sid,
                    volume_id: vid,
                    parent_id: parent,
                    file_name: fname,
                    mime_type: mime,
                    chunk_size,
                    written_bytes: 0,
                },
            );
        } else {
            staging.discard(sid);
            return Err("SAF write stream lock poisoned".to_owned());
        }
        Ok(SafWriteHandleDto { handle, chunk_size })
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeWriteSafStreamChunk<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    offset: jlong,
    data: JByteArray<'local>,
    length: jint,
) -> jstring {
    let res: Result<i32, String> = (|| {
        if offset < 0 || length < 0 {
            return Err("negative SAF write offset or length".to_owned());
        }
        let wanted = usize::try_from(length).map_err(|_| "invalid SAF write length".to_owned())?;
        let raw_vec = Zeroizing::new(
            env.convert_byte_array(&data)
                .map_err(|e| format!("failed to read SAF chunk bytes: {e}"))?,
        );
        let slice_len = wanted.min(raw_vec.len());
        let (sid, staging) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            let mut wmap = st
                .saf_write_streams
                .lock()
                .map_err(|_| "SAF write stream lock poisoned".to_owned())?;
            let entry = wmap
                .get_mut(&handle)
                .ok_or_else(|| "unknown SAF write stream handle".to_owned())?;
            if u64::try_from(offset).unwrap_or(u64::MAX) != entry.written_bytes {
                return Err(format!(
                    "non-sequential SAF write at offset {offset} (expected {})",
                    entry.written_bytes
                ));
            }
            entry.written_bytes = entry.written_bytes.saturating_add(slice_len as u64);
            (entry.staging_id, Arc::clone(&st.saf_write_staging))
        };
        if slice_len > 0 {
            staging
                .append_chunk(sid, &raw_vec[..slice_len])
                .map_err(|e| e.to_string())?;
        }
        Ok(i32::try_from(slice_len).unwrap_or(0))
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeFinishSafWriteStream<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    replace_file_id: jlong,
) -> jstring {
    let res: Result<FileDto, String> = (|| {
        let (engine, staging, stream_state) = {
            let guard = state_cell()
                .lock()
                .map_err(|_| "engine state lock poisoned".to_owned())?;
            let st = guard
                .as_ref()
                .ok_or_else(|| "AetherEngine is not initialized yet".to_owned())?;
            let removed = st
                .saf_write_streams
                .lock()
                .map_err(|_| "SAF write stream lock poisoned".to_owned())?
                .remove(&handle)
                .ok_or_else(|| "unknown SAF write stream handle".to_owned())?;
            (st.engine.clone(), Arc::clone(&st.saf_write_staging), removed)
        };
        let sid = stream_state.staging_id;
        let finish_res = staging.finish_chunked(sid);
        let (_chunks, total_bytes, chunk_sz) = match finish_res {
            Ok(v) => v,
            Err(e) => {
                staging.discard(sid);
                return Err(e.to_string());
            }
        };
        let rt = runtime()?;
        let upload_res = rt.block_on(async {
            let vol = engine
                .store()
                .get_volume(&stream_state.volume_id)
                .await
                .map_err(|e| e.to_string())?;
            let staging_for_reader = Arc::clone(&staging);
            let opts = UploadOptions {
                chunk_size_override: Some(u64::try_from(chunk_sz).unwrap_or(stream_state.chunk_size)),
                ..UploadOptions::default()
            };
            let uploaded = engine
                .upload_from_chunk_reader(
                    &stream_state.volume_id,
                    stream_state.parent_id,
                    &stream_state.file_name,
                    &stream_state.mime_type,
                    total_bytes,
                    opts,
                    move |idx| {
                        staging_for_reader
                            .read_chunk(sid, idx)
                            .map_err(|e| aether_engine::EngineError::InvalidInput(e.to_string()))
                    },
                    CancellationToken::new(),
                )
                .await
                .map_err(|e| e.to_string())?;
            if replace_file_id > 0 && uploaded.id != replace_file_id {
                let _ = engine.delete_file(replace_file_id).await;
            }
            Ok::<_, String>(map_file_dto(uploaded, &vol.name, false))
        });
        staging.discard(sid);
        upload_res
    })();
    finish_json_result(&mut env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_aetheros_nativebridge_AetherNativeBridge_nativeAbortSafWriteStream<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    if let Ok(guard) = state_cell().lock() {
        if let Some(st) = guard.as_ref() {
            if let Ok(mut wmap) = st.saf_write_streams.lock() {
                if let Some(removed) = wmap.remove(&handle) {
                    st.saf_write_staging.discard(removed.staging_id);
                }
            }
        }
    }
    finish_json_result(&mut env, Ok(true))
}
