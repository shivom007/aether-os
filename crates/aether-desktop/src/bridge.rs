//! Async actor bridging `aether-ui` commands/events to `AetherEngine`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aether_domain::{ProviderKind, VolumeId};
use aether_engine::{
    AetherEngine, EngineEvent, TransferKind, TransferSnapshot, TransferStage, UploadOptions,
};
use aether_media::{NativeMediaSession, PlayerCommand};
use aether_providers::{
    exchange_oauth_code, has_builtin_oauth_credentials, resolve_oauth_client_credentials,
    start_pkce_loopback, OAuthProviderKind, ProviderConfig,
};
use aether_vfs::MountManager;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::peer_server::PeerServerHandle;
use aether_ui::{
    UiCommand, UiEvent, UiFileDetails, UiJobCounts, UiMediaFrame, UiMountInfo, UiOAuthKind,
    UiProviderView, UiToastLevel, UiTransferKind, UiTransferSnapshot, UiTransferStage,
};

struct ActiveMediaHandle {
    volume_id: VolumeId,
    session: Arc<NativeMediaSession>,
    fwd_cancel: CancellationToken,
}

impl ActiveMediaHandle {
    fn stop(&self) {
        self.fwd_cancel.cancel();
        self.session.stop();
    }
}

/// Run the async command/event/transfer bridge until `shutdown` or `cmd_rx` closes.
#[allow(clippy::too_many_arguments)]
pub async fn run_engine_bridge(
    engine: AetherEngine,
    mut cmd_rx: mpsc::Receiver<UiCommand>,
    evt_tx: mpsc::UnboundedSender<UiEvent>,
    transfers_tx: watch::Sender<HashMap<Uuid, UiTransferSnapshot>>,
    media_frame_tx: watch::Sender<Option<UiMediaFrame>>,
    mount_manager: Arc<MountManager>,
    staging_root: Option<PathBuf>,
    auto_lock_minutes: Arc<AtomicU64>,
    peer_server: Option<PeerServerHandle>,
    shutdown: CancellationToken,
) {
    let cancel_map: Arc<Mutex<HashMap<Uuid, CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let active_media: Arc<tokio::sync::Mutex<Option<ActiveMediaHandle>>> =
        Arc::new(tokio::sync::Mutex::new(None));

    // Forward engine broadcast events (lock/unlock, health, jobs) to UI.
    let mut engine_events = engine.subscribe_events();
    let evt_tx_fwd = evt_tx.clone();
    let engine_fwd = engine.clone();
    let media_fwd = active_media.clone();
    let media_tx_fwd = media_frame_tx.clone();
    let mount_fwd = Arc::clone(&mount_manager);
    let shutdown_fwd = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown_fwd.cancelled() => break,
                res = engine_events.recv() => {
                    match res {
                        Ok(EngineEvent::VolumeStateChanged { volume_id, unlocked }) => {
                            if !unlocked {
                                {
                                    let mut guard = media_fwd.lock().await;
                                    if let Some(ref handle) = *guard {
                                        if handle.volume_id == volume_id {
                                            handle.stop();
                                            *guard = None;
                                            let _ = media_tx_fwd.send(None);
                                        }
                                    }
                                }
                                if mount_fwd.unmount_volume(&volume_id).await {
                                    push_mounts(&mount_fwd, &evt_tx_fwd);
                                }
                            }
                            let _ = evt_tx_fwd.send(UiEvent::VolumeLockChanged { volume_id, unlocked });
                        }
                        Ok(EngineEvent::WorkerJobEvent(_)) => {
                            push_jobs(&engine_fwd, &evt_tx_fwd).await;
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    }
                }
            }
        }
    });

    // Throttled transfer progress mirror (50ms / <= 20 Hz).
    let mut engine_xfers = engine.subscribe_transfers();
    let xfer_tx_clone = transfers_tx.clone();
    let shutdown_xfer = shutdown.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(50));
        let mut dirty = false;
        loop {
            tokio::select! {
                biased;
                _ = shutdown_xfer.cancelled() => break,
                changed = engine_xfers.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    dirty = true;
                }
                _ = interval.tick(), if dirty => {
                    dirty = false;
                    let mapped = map_transfers(&engine_xfers.borrow());
                    let _ = xfer_tx_clone.send(mapped);
                }
            }
        }
    });

    // Forward incoming mobile peer syncs so the open Desktop window updates immediately.
    if let Some(ref ps) = peer_server {
        let mut sync_rx = ps.subscribe_sync_events();
        let engine_sync = engine.clone();
        let evt_tx_sync = evt_tx.clone();
        let ps_clone = ps.clone();
        let shutdown_sync = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_sync.cancelled() => break,
                    res = sync_rx.recv() => {
                        match res {
                            Ok(()) => {
                                push_volumes(&engine_sync, &evt_tx_sync).await;
                                push_providers(&engine_sync, &evt_tx_sync).await;
                                push_jobs(&engine_sync, &evt_tx_sync).await;
                                push_peer_state(Some(&ps_clone), &evt_tx_sync).await;
                                let _ = evt_tx_sync.send(UiEvent::CatalogSynced);
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        }
                    }
                }
            }
        });
        // Background automatic peer sync loop (5s initial sync, then every 120s).
        let engine_auto = engine.clone();
        let evt_tx_auto = evt_tx.clone();
        let ps_auto = ps.clone();
        let shutdown_auto = shutdown.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = shutdown_auto.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            let mut tick = tokio::time::interval(Duration::from_secs(120));
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_auto.cancelled() => break,
                    _ = tick.tick() => {
                        if let Ok((peers, vols, files)) = ps_auto.sync_all_remote_peers().await {
                            if peers > 0 && (vols > 0 || files > 0) {
                                push_volumes(&engine_auto, &evt_tx_auto).await;
                                push_providers(&engine_auto, &evt_tx_auto).await;
                                push_jobs(&engine_auto, &evt_tx_auto).await;
                                push_peer_state(Some(&ps_auto), &evt_tx_auto).await;
                                let _ = evt_tx_auto.send(UiEvent::CatalogSynced);
                            }
                        }
                    }
                }
            }
        });
    }

    // Idle auto-lock watchdog (checks every 30s).
    let engine_watchdog = engine.clone();
    let shutdown_watchdog = shutdown.clone();
    let watchdog_mins = Arc::clone(&auto_lock_minutes);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                biased;
                _ = shutdown_watchdog.cancelled() => break,
                _ = tick.tick() => {
                    let mins = watchdog_mins.load(Ordering::Relaxed);
                    if mins > 0 {
                        let _ = engine_watchdog.lock_expired_volumes(Duration::from_secs(mins * 60));
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                handle_command(
                    &engine,
                    cmd,
                    &evt_tx,
                    &transfers_tx,
                    &media_frame_tx,
                    &active_media,
                    &mount_manager,
                    staging_root.as_ref(),
                    &cancel_map,
                    &auto_lock_minutes,
                    peer_server.as_ref(),
                )
                .await;
            }
        }
    }

    if let Some(handle) = active_media.lock().await.take() {
        handle.stop();
    }
    let _ = media_frame_tx.send(None);
    let _ = mount_manager.unmount_all().await;
}

fn map_transfers(src: &HashMap<Uuid, TransferSnapshot>) -> HashMap<Uuid, UiTransferSnapshot> {
    src.iter()
        .map(|(id, s)| {
            (
                *id,
                UiTransferSnapshot {
                    transfer_id: s.transfer_id,
                    volume_id: s.volume_id.clone(),
                    name: s.name.clone(),
                    kind: match s.kind {
                        TransferKind::Upload => UiTransferKind::Upload,
                        TransferKind::Download => UiTransferKind::Download,
                    },
                    stage: match s.stage {
                        TransferStage::Queued => UiTransferStage::Queued,
                        TransferStage::Encrypting => UiTransferStage::Encrypting,
                        TransferStage::Transferring => UiTransferStage::Transferring,
                        TransferStage::Complete => UiTransferStage::Complete,
                        TransferStage::Error => UiTransferStage::Error,
                        TransferStage::Cancelled => UiTransferStage::Cancelled,
                    },
                    total_bytes: s.total_bytes,
                    completed_bytes: s.completed_bytes,
                    error: s.error.clone(),
                },
            )
        })
        .collect()
}

async fn push_volumes(engine: &AetherEngine, evt_tx: &mpsc::UnboundedSender<UiEvent>) {
    match engine.store().list_volumes().await {
        Ok(volumes) => {
            let unlocked_ids = engine.unlocked_volume_ids();
            let _ = evt_tx.send(UiEvent::VolumesLoaded {
                volumes,
                unlocked_ids,
            });
        }
        Err(e) => send_err(evt_tx, e.to_string()),
    }
}

async fn find_existing_oauth_creds(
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

async fn push_oauth_availability(engine: &AetherEngine, evt_tx: &mpsc::UnboundedSender<UiEvent>) {
    let google_drive = has_builtin_oauth_credentials(OAuthProviderKind::GoogleDrive)
        || find_existing_oauth_creds(engine, ProviderKind::Gdrive)
            .await
            .is_some();
    let dropbox = has_builtin_oauth_credentials(OAuthProviderKind::Dropbox)
        || find_existing_oauth_creds(engine, ProviderKind::Dropbox)
            .await
            .is_some();
    let _ = evt_tx.send(UiEvent::OAuthAvailability {
        google_drive,
        dropbox,
    });
}

async fn push_providers(engine: &AetherEngine, evt_tx: &mpsc::UnboundedSender<UiEvent>) {
    push_oauth_availability(engine, evt_tx).await;
    match engine.store().list_providers().await {
        Ok(list) => {
            let views = list
                .into_iter()
                .map(|p| UiProviderView {
                    id: p.id,
                    kind: p.provider_kind,
                    display_name: p.display_name,
                    status: p.status,
                    latency_ms: p.ewma_latency_ms,
                })
                .collect();
            let _ = evt_tx.send(UiEvent::ProvidersLoaded(views));
        }
        Err(e) => send_err(evt_tx, e.to_string()),
    }
}

async fn push_jobs(engine: &AetherEngine, evt_tx: &mpsc::UnboundedSender<UiEvent>) {
    match engine.job_status(50).await {
        Ok((counts, jobs)) => {
            let _ = evt_tx.send(UiEvent::JobsLoaded {
                counts: UiJobCounts {
                    queued: counts.queued,
                    running: counts.running,
                    completed: counts.completed,
                    failed: counts.failed,
                },
                jobs,
                paused: engine.is_worker_pool_paused(),
            });
        }
        Err(e) => send_err(evt_tx, e.to_string()),
    }
}

async fn push_directory(
    engine: &AetherEngine,
    evt_tx: &mpsc::UnboundedSender<UiEvent>,
    volume_id: aether_domain::VolumeId,
    parent_id: Option<i64>,
) {
    match engine.list_directory(&volume_id, parent_id).await {
        Ok(listing) => {
            if let Ok(pins) = engine.list_pinned_file_ids().await {
                let _ = evt_tx.send(UiEvent::PinnedFilesUpdated(pins));
            }
            let _ = evt_tx.send(UiEvent::DirectoryLoaded {
                volume_id,
                parent_id,
                folders: listing.folders,
                files: listing.files,
            });
        }
        Err(e) => send_err(evt_tx, e.to_string()),
    }
}

fn send_err(evt_tx: &mpsc::UnboundedSender<UiEvent>, msg: String) {
    let _ = evt_tx.send(UiEvent::Toast {
        level: UiToastLevel::Error,
        message: msg,
    });
}

fn send_ok(evt_tx: &mpsc::UnboundedSender<UiEvent>, msg: impl Into<String>) {
    let _ = evt_tx.send(UiEvent::Toast {
        level: UiToastLevel::Success,
        message: msg.into(),
    });
}

fn push_mounts(mount_manager: &MountManager, evt_tx: &mpsc::UnboundedSender<UiEvent>) {
    let list = mount_manager
        .list_mounts()
        .into_iter()
        .map(|m| UiMountInfo {
            volume_id: m.volume_id,
            volume_name: m.volume_name,
            endpoint_url: m.endpoint_url,
            os_mount_hint: m.os_mount_hint,
            mount_point: m.mount_point,
        })
        .collect();
    let _ = evt_tx.send(UiEvent::MountsUpdated(list));
}

async fn push_peer_state(
    peer_server: Option<&PeerServerHandle>,
    evt_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if let Some(ps) = peer_server {
        let state = ps.snapshot_ui_state().await;
        let _ = evt_tx.send(UiEvent::PeerStateUpdated(state));
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    engine: &AetherEngine,
    cmd: UiCommand,
    evt_tx: &mpsc::UnboundedSender<UiEvent>,
    transfers_tx: &watch::Sender<HashMap<Uuid, UiTransferSnapshot>>,
    media_frame_tx: &watch::Sender<Option<UiMediaFrame>>,
    active_media: &Arc<tokio::sync::Mutex<Option<ActiveMediaHandle>>>,
    mount_manager: &Arc<MountManager>,
    staging_root: Option<&PathBuf>,
    cancel_map: &Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    auto_lock_minutes: &Arc<AtomicU64>,
    peer_server: Option<&PeerServerHandle>,
) {
    match cmd {
        UiCommand::RefreshAll => {
            push_volumes(engine, evt_tx).await;
            push_providers(engine, evt_tx).await;
            push_jobs(engine, evt_tx).await;
            push_peer_state(peer_server, evt_tx).await;
            let _ = evt_tx.send(UiEvent::MetricsLoaded(engine.render_prometheus_metrics()));
        }
        UiCommand::CreateVolume {
            name,
            description,
            kind,
            target_provider_id,
            data_shards,
            parity_shards,
            passphrase,
        } => {
            match engine
                .create_volume(
                    &name,
                    &description,
                    kind,
                    target_provider_id,
                    data_shards,
                    parity_shards,
                    &passphrase,
                )
                .await
            {
                Ok(vol) => {
                    send_ok(evt_tx, format!("Created and unlocked \"{}\"", vol.name));
                    push_volumes(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::UnlockVolume {
            volume_id,
            passphrase,
            remember_in_keychain,
        } => {
            match engine
                .unlock_volume_with_options(&volume_id, &passphrase, remember_in_keychain)
                .await
            {
                Ok(()) => {
                    send_ok(evt_tx, "Vault unlocked");
                    push_volumes(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::TryUnlockKeychain { volume_id } => {
            match engine.try_unlock_from_keychain(&volume_id).await {
                Ok(true) => {
                    send_ok(evt_tx, "Vault unlocked from keychain");
                    push_volumes(engine, evt_tx).await;
                }
                Ok(false) => {}
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::LockVolume { volume_id } => {
            {
                let mut guard = active_media.lock().await;
                if let Some(ref handle) = *guard {
                    if handle.volume_id == volume_id {
                        handle.stop();
                        *guard = None;
                        let _ = media_frame_tx.send(None);
                    }
                }
            }
            if mount_manager.unmount_volume(&volume_id).await {
                push_mounts(mount_manager, evt_tx);
            }
            engine.lock_volume(&volume_id);
            push_volumes(engine, evt_tx).await;
            send_ok(evt_tx, "Vault locked");
        }
        UiCommand::LockAllVolumes => {
            if let Some(handle) = active_media.lock().await.take() {
                handle.stop();
                let _ = media_frame_tx.send(None);
            }
            if mount_manager.unmount_all().await > 0 {
                push_mounts(mount_manager, evt_tx);
            }
            engine.lock_all_volumes();
            push_volumes(engine, evt_tx).await;
            send_ok(evt_tx, "All vaults locked");
        }
        UiCommand::DeleteVolume { volume_id } => match engine.delete_volume(&volume_id).await {
            Ok(()) => {
                send_ok(evt_tx, "Vault deleted");
                push_volumes(engine, evt_tx).await;
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::ListDirectory {
            volume_id,
            parent_id,
        } => {
            push_directory(engine, evt_tx, volume_id, parent_id).await;
        }
        UiCommand::CreateFolder {
            volume_id,
            parent_id,
            name,
        } => match engine.create_folder(&volume_id, parent_id, &name).await {
            Ok(_) => {
                send_ok(evt_tx, format!("Created folder \"{name}\""));
                push_directory(engine, evt_tx, volume_id, parent_id).await;
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::DeleteFolder {
            volume_id,
            parent_id,
            folder_id,
        } => match engine.delete_folder(folder_id).await {
            Ok(()) => {
                send_ok(evt_tx, "Folder deleted");
                push_directory(engine, evt_tx, volume_id, parent_id).await;
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::DeleteFile {
            volume_id,
            parent_id,
            file_id,
        } => match engine.delete_file(file_id).await {
            Ok(_queued) => {
                send_ok(evt_tx, "File deleted");
                push_directory(engine, evt_tx, volume_id, parent_id).await;
                push_jobs(engine, evt_tx).await;
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::InspectFile { file_id } => match engine.store().get_file_details(file_id).await {
            Ok(details) => {
                let shard_count: usize = details.chunks.iter().map(|c| c.shards.len()).sum();
                let healthy_shards: usize = details
                    .chunks
                    .iter()
                    .flat_map(|c| c.shards.iter())
                    .filter(|s| s.status == aether_domain::ShardStatus::Healthy)
                    .count();
                let codec_label = details
                    .chunks
                    .first()
                    .map(|c| {
                        format!(
                            "{}+{} {:?}",
                            c.chunk.data_shards, c.chunk.parity_shards, c.chunk.rs_codec
                        )
                    })
                    .unwrap_or_else(|| "empty".into());
                let _ = evt_tx.send(UiEvent::FileDetailsLoaded(Box::new(UiFileDetails {
                    file: details.file,
                    chunk_count: details.chunks.len(),
                    shard_count,
                    healthy_shards,
                    crypto_version: details.version.crypto_version,
                    codec_label,
                })));
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::EnqueueUploads {
            volume_id,
            parent_id,
            paths,
        } => {
            for path in paths {
                let engine_c = engine.clone();
                let evt_c = evt_tx.clone();
                let vol_c = volume_id.clone();
                let cancel_tok = CancellationToken::new();
                let transfer_key = Uuid::new_v4();
                if let Ok(mut g) = cancel_map.lock() {
                    g.insert(transfer_key, cancel_tok.clone());
                }
                let cancel_map_c = cancel_map.clone();
                let xfer_tx_c = transfers_tx.clone();
                tokio::spawn(async move {
                    let mime = guess_mime(&path);
                    match engine_c
                        .upload_file(
                            &vol_c,
                            parent_id,
                            &path,
                            mime,
                            UploadOptions::default(),
                            cancel_tok,
                        )
                        .await
                    {
                        Ok(file) => {
                            send_ok(&evt_c, format!("Encrypted & uploaded \"{}\"", file.name));
                            push_directory(&engine_c, &evt_c, vol_c, parent_id).await;
                        }
                        Err(e) => send_err(&evt_c, e.to_string()),
                    }
                    if let Ok(mut g) = cancel_map_c.lock() {
                        g.remove(&transfer_key);
                    }
                    let mapped = map_transfers(&engine_c.subscribe_transfers().borrow());
                    let _ = xfer_tx_c.send(mapped);
                });
            }
        }
        UiCommand::EnqueueDownload {
            file_id,
            destination,
        } => {
            let engine_c = engine.clone();
            let evt_c = evt_tx.clone();
            let cancel_tok = CancellationToken::new();
            let transfer_key = Uuid::new_v4();
            if let Ok(mut g) = cancel_map.lock() {
                g.insert(transfer_key, cancel_tok.clone());
            }
            let cancel_map_c = cancel_map.clone();
            let xfer_tx_c = transfers_tx.clone();
            tokio::spawn(async move {
                match engine_c
                    .download_file(file_id, &destination, cancel_tok)
                    .await
                {
                    Ok(()) => {
                        send_ok(&evt_c, "File saved");
                    }
                    Err(e) => send_err(&evt_c, e.to_string()),
                }
                if let Ok(mut g) = cancel_map_c.lock() {
                    g.remove(&transfer_key);
                }
                let mapped = map_transfers(&engine_c.subscribe_transfers().borrow());
                let _ = xfer_tx_c.send(mapped);
            });
        }
        UiCommand::CancelTransfer { transfer_id } => {
            if let Ok(g) = cancel_map.lock() {
                if let Some(tok) = g.get(&transfer_id) {
                    tok.cancel();
                } else {
                    for tok in g.values() {
                        tok.cancel();
                    }
                }
            }
        }
        UiCommand::LinkLocalProvider {
            display_name,
            root_dir,
        } => {
            match engine
                .add_provider(
                    ProviderKind::Local,
                    &display_name,
                    &ProviderConfig::Local { root_dir },
                )
                .await
            {
                Ok(_) => {
                    send_ok(evt_tx, format!("Linked \"{display_name}\""));
                    push_providers(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::LinkS3Provider {
            display_name,
            kind,
            endpoint_url,
            region,
            bucket,
            access_key,
            secret_key,
            allow_http,
        } => {
            match engine
                .add_provider(
                    kind,
                    &display_name,
                    &ProviderConfig::S3 {
                        endpoint_url,
                        region,
                        bucket,
                        access_key,
                        secret_key,
                        allow_http,
                        kind,
                    },
                )
                .await
            {
                Ok(_) => {
                    send_ok(evt_tx, format!("Linked \"{display_name}\""));
                    push_providers(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::StartOAuthLink {
            provider,
            client_id,
            client_secret,
        } => {
            let (oauth_kind, provider_kind, provider_name) = match provider {
                UiOAuthKind::GoogleDrive => (
                    OAuthProviderKind::GoogleDrive,
                    ProviderKind::Gdrive,
                    "Google Drive",
                ),
                UiOAuthKind::Dropbox => (
                    OAuthProviderKind::Dropbox,
                    ProviderKind::Dropbox,
                    "Dropbox",
                ),
            };
            let resolved = match resolve_oauth_client_credentials(
                oauth_kind,
                Some(client_id.as_str()),
                client_secret.as_deref(),
            ) {
                Ok(pair) => Ok(pair),
                Err(err) => {
                    if let Some(existing) =
                        find_existing_oauth_creds(engine, provider_kind).await
                    {
                        Ok(existing)
                    } else {
                        Err(err)
                    }
                }
            };
            let (resolved_id, resolved_secret) = match resolved {
                Ok(pair) => pair,
                Err(e) => {
                    send_err(evt_tx, e.to_string());
                    return;
                }
            };
            match start_pkce_loopback(oauth_kind, &resolved_id).await {
                Ok(handle) => {
                    let _ = evt_tx.send(UiEvent::OAuthUrlReady {
                        provider_name: provider_name.to_owned(),
                        authorize_url: handle.authorize_url,
                    });
                    let engine_c = engine.clone();
                    let evt_c = evt_tx.clone();
                    tokio::spawn(async move {
                        match handle.wait_for_code.await {
                            Ok(code) => {
                                match exchange_oauth_code(
                                    oauth_kind,
                                    &resolved_id,
                                    resolved_secret.as_deref(),
                                    &code,
                                    &handle.pkce.code_verifier,
                                    &handle.redirect_uri,
                                )
                                .await
                                {
                                    Ok(cfg) => {
                                        if let Err(e) = engine_c
                                            .add_provider(provider_kind, provider_name, &cfg)
                                            .await
                                        {
                                            send_err(&evt_c, e.to_string());
                                        } else {
                                            send_ok(&evt_c, format!("Linked {provider_name}"));
                                            push_providers(&engine_c, &evt_c).await;
                                        }
                                    }
                                    Err(e) => send_err(&evt_c, e.to_string()),
                                }
                            }
                            Err(e) => send_err(&evt_c, e.to_string()),
                        }
                    });
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::UnlinkProvider { provider_id } => {
            match engine.unlink_provider(provider_id).await {
                Ok(removed_volumes) => {
                    let mut unmounted_any = false;
                    for vid in &removed_volumes {
                        {
                            let mut guard = active_media.lock().await;
                            if guard.as_ref().is_some_and(|h| &h.volume_id == vid) {
                                if let Some(handle) = guard.take() {
                                    handle.stop();
                                    let _ = media_frame_tx.send(None);
                                }
                            }
                        }
                        if mount_manager.unmount_volume(vid).await {
                            unmounted_any = true;
                        }
                    }
                    if unmounted_any {
                        push_mounts(mount_manager, evt_tx);
                    }
                    let msg = if removed_volumes.is_empty() {
                        "Provider unlinked."
                    } else {
                        "Provider unlinked; its local vault listing was removed (remote files preserved)."
                    };
                    send_ok(evt_tx, msg);
                    push_providers(engine, evt_tx).await;
                    push_volumes(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::ProbeAllProviders => match engine.check_all_providers_health().await {
            Ok(_) => {
                push_providers(engine, evt_tx).await;
                send_ok(evt_tx, "Provider health check complete");
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::SetWorkerPaused { paused } => {
            engine.set_worker_pool_paused(paused);
            push_jobs(engine, evt_tx).await;
        }
        UiCommand::RetryFailedJobs => match engine.retry_failed_jobs().await {
            Ok(n) => {
                send_ok(evt_tx, format!("Retrying {n} failed tasks"));
                push_jobs(engine, evt_tx).await;
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::DrainJobs => match engine.drain_jobs().await {
            Ok(n) => {
                send_ok(evt_tx, format!("Completed {n} background tasks"));
                push_jobs(engine, evt_tx).await;
            }
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::RunGc => match engine.enqueue_gc_sweep(24).await {
            Ok(_) => match engine.drain_jobs().await {
                Ok(_) => {
                    send_ok(evt_tx, "Unused space cleaned up");
                    push_jobs(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            },
            Err(e) => send_err(evt_tx, e.to_string()),
        },
        UiCommand::RefreshMetrics => {
            let _ = evt_tx.send(UiEvent::MetricsLoaded(engine.render_prometheus_metrics()));
        }
        UiCommand::UpdateAutoLockMinutes { minutes } => {
            auto_lock_minutes.store(minutes, Ordering::Relaxed);
            send_ok(
                evt_tx,
                if minutes == 0 {
                    "Auto-lock disabled".to_owned()
                } else {
                    format!("Auto-lock set to {minutes} minutes")
                },
            );
        }
        UiCommand::LoadThumbnail { file_id } => {
            if let Ok(Some(jpeg)) = engine.load_decrypted_thumbnail(file_id).await {
                let _ = evt_tx.send(UiEvent::ThumbnailLoaded {
                    file_id,
                    jpeg_bytes: jpeg.to_vec(),
                });
            }
        }
        UiCommand::OpenMediaPlayer { file_id } => {
            if let Some(prev) = active_media.lock().await.take() {
                prev.stop();
            }
            let _ = media_frame_tx.send(None);

            match engine.open_seekable_stream(file_id).await {
                Ok((stream, file, meta_opt)) => {
                    let ext = std::path::Path::new(&file.name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase());
                    let session = Arc::new(NativeMediaSession::start(
                        stream,
                        file.mime_type.clone(),
                        ext,
                        meta_opt.clone(),
                    ));
                    let fwd_cancel = CancellationToken::new();
                    let fwd_tok = fwd_cancel.clone();
                    let mut rx = session.frames_rx();
                    let sess_c = Arc::clone(&session);
                    let tx_c = media_frame_tx.clone();
                    let f_name = file.name.clone();
                    let f_mime = file.mime_type.clone();
                    let meta_c = meta_opt.clone();

                    tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                biased;
                                _ = fwd_tok.cancelled() => break,
                                changed = rx.changed() => {
                                    if changed.is_err() {
                                        break;
                                    }
                                    let maybe = rx.borrow().clone();
                                    if let Some(df) = maybe {
                                        let stats = sess_c.stream_stats();
                                        let _ = tx_c.send(Some(UiMediaFrame {
                                            file_id,
                                            file_name: f_name.clone(),
                                            mime_type: f_mime.clone(),
                                            width: df.width,
                                            height: df.height,
                                            rgba: df.rgba,
                                            position_secs: df.position_secs,
                                            duration_secs: df.duration_secs,
                                            playing: df.playing,
                                            backend: df.backend,
                                            status_note: df.status_note,
                                            ram_hits: stats.ram_hits,
                                            ssd_hits: stats.ssd_hits,
                                            network_fetches: stats.network_fetches,
                                            metadata: meta_c.clone(),
                                        }));
                                    }
                                }
                            }
                        }
                    });

                    *active_media.lock().await = Some(ActiveMediaHandle {
                        volume_id: file.volume_id,
                        session,
                        fwd_cancel,
                    });
                }
                Err(e) => {
                    send_err(evt_tx, e.to_string());
                    let _ = evt_tx.send(UiEvent::MediaPlayerClosed);
                }
            }
        }
        UiCommand::MediaTogglePlay => {
            if let Some(ref handle) = *active_media.lock().await {
                handle.session.send(PlayerCommand::TogglePlay);
            }
        }
        UiCommand::MediaSeek { position_secs } => {
            if let Some(ref handle) = *active_media.lock().await {
                handle.session.send(PlayerCommand::Seek(position_secs));
            }
        }
        UiCommand::CloseMediaPlayer => {
            if let Some(handle) = active_media.lock().await.take() {
                handle.stop();
            }
            let _ = media_frame_tx.send(None);
            let _ = evt_tx.send(UiEvent::MediaPlayerClosed);
        }
        UiCommand::MountVolume { volume_id } => {
            let vol_name = engine
                .store()
                .get_volume(&volume_id)
                .await
                .map(|v| v.name)
                .unwrap_or_else(|_| "Vault".to_owned());
            match mount_manager
                .mount_volume(engine, volume_id, vol_name, staging_root.cloned())
                .await
            {
                Ok(info) => {
                    push_mounts(mount_manager, evt_tx);
                    if let Some(warn) = info.mount_warning {
                        let _ = evt_tx.send(UiEvent::Toast {
                            level: UiToastLevel::Warning,
                            message: format!(
                                "Drive server started, but Windows could not assign a drive letter ({warn})."
                            ),
                        });
                    }
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::UnmountVolume { volume_id } => {
            let _ = mount_manager.unmount_volume(&volume_id).await;
            push_mounts(mount_manager, evt_tx);
            send_ok(evt_tx, "Drive unmounted");
        }
        UiCommand::UnmountAllVolumes => {
            mount_manager.unmount_all().await;
            push_mounts(mount_manager, evt_tx);
            send_ok(evt_tx, "All drives unmounted");
        }
        UiCommand::ScrubVolume { volume_id } => {
            match engine.enqueue_scrub_volume(&volume_id).await {
                Ok(_queued) => {
                    send_ok(evt_tx, "Checking pieces in the background");
                    let processed = engine.drain_jobs().await.unwrap_or(0);
                    if processed > 0 {
                        send_ok(evt_tx, "Piece check complete");
                    }
                    push_jobs(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::RefreshPeerStatus => {
            push_peer_state(peer_server, evt_tx).await;
        }
        UiCommand::UpdatePeerUrl { url } => {
            if let Some(ps) = peer_server {
                ps.set_advertised_url(url);
                push_peer_state(Some(ps), evt_tx).await;
                send_ok(evt_tx, "Peer address updated");
            }
        }
        UiCommand::GeneratePairingCode => {
            if let Some(ps) = peer_server {
                match ps.generate_pairing_session() {
                    Ok(_) => {
                        push_peer_state(Some(ps), evt_tx).await;
                    }
                    Err(e) => send_err(evt_tx, e),
                }
            } else {
                send_err(
                    evt_tx,
                    "Peer sync server is not running. Close any duplicate Aether Desktop window and restart."
                        .to_owned(),
                );
            }
        }
        UiCommand::CancelPairingCode => {
            if let Some(ps) = peer_server {
                ps.cancel_pairing_session();
                push_peer_state(Some(ps), evt_tx).await;
            }
        }
        UiCommand::RevokePairedDevice { device_id } => {
            match engine.store().revoke_paired_device(&device_id).await {
                Ok(()) => {
                    push_peer_state(peer_server, evt_tx).await;
                    send_ok(evt_tx, "Paired device revoked");
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::SyncPeers => {
            let sync_outcome = if let Some(ps) = peer_server {
                Some(ps.sync_all_remote_peers().await)
            } else {
                None
            };
            let _ = engine.reload_providers().await;
            push_volumes(engine, evt_tx).await;
            push_providers(engine, evt_tx).await;
            push_jobs(engine, evt_tx).await;
            push_peer_state(peer_server, evt_tx).await;
            let _ = evt_tx.send(UiEvent::PeerSyncFinished);
            match sync_outcome {
                Some(Ok((peers_synced, volumes_upserted, files_upserted)))
                    if peers_synced > 0 =>
                {
                    send_ok(
                        evt_tx,
                        format!(
                            "Synced with phone ({volumes_upserted} vaults, {files_upserted} files updated)"
                        ),
                    );
                }
                Some(Ok(_)) => {
                    let _ = evt_tx.send(UiEvent::Toast {
                        level: UiToastLevel::Info,
                        message: "Refreshed local catalog (tap Sync on phone once to link phone-local vaults)"
                            .to_owned(),
                    });
                }
                Some(Err(e)) => {
                    let _ = evt_tx.send(UiEvent::Toast {
                        level: UiToastLevel::Warning,
                        message: format!(
                            "Refreshed local catalog (phone peer unreachable: {e})"
                        ),
                    });
                }
                None => send_ok(evt_tx, "Catalog refreshed"),
            }
        }
        UiCommand::SetDelegatedPairingEnabled { enabled } => {
            if let Some(ps) = peer_server {
                ps.set_delegated_pairing_enabled(enabled);
                push_peer_state(Some(ps), evt_tx).await;
                send_ok(
                    evt_tx,
                    if enabled {
                        "Delegated mobile pairing enabled"
                    } else {
                        "Delegated mobile pairing disabled"
                    },
                );
            }
        }
        UiCommand::CopySecretToClipboard { value } => {
            match aether_crypto::write_secret_clipboard(&value) {
                Ok(digest) => {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(45)).await;
                        aether_crypto::clear_clipboard_if_matches_sha256(&digest);
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to write protected clipboard secret");
                }
            }
        }
        UiCommand::SetWindowCaptureProtected { protected } => {
            aether_crypto::set_process_windows_capture_excluded(protected);
        }
        UiCommand::SetFilePinned { file_id, pinned } => {
            let res = if pinned {
                engine
                    .pin_file_offline(file_id, CancellationToken::new())
                    .await
            } else {
                engine.unpin_file_offline(file_id).await
            };
            match res {
                Ok(()) => {
                    if let Ok(ids) = engine.list_pinned_file_ids().await {
                        let _ = evt_tx.send(UiEvent::PinnedFilesUpdated(ids));
                    }
                    send_ok(
                        evt_tx,
                        if pinned {
                            "File pinned for encrypted offline access"
                        } else {
                            "Removed offline pin"
                        },
                    );
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::LoadVolumeHealth { volume_id } => {
            match engine.get_volume_health(&volume_id).await {
                Ok(summary) => {
                    let _ = evt_tx.send(UiEvent::VolumeHealthLoaded { volume_id, summary });
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::CheckVolumeHasRecoveryKit { volume_id } => {
            if let Ok(has_kit) = engine.has_recovery_kit(&volume_id).await {
                let _ = evt_tx.send(UiEvent::RecoveryKitStatus { volume_id, has_kit });
            }
        }
        UiCommand::GenerateRecoveryKit { volume_id } => {
            let vol_name = engine
                .store()
                .get_volume(&volume_id)
                .await
                .map(|v| v.name)
                .unwrap_or_else(|_| volume_id.to_string());
            match engine.generate_volume_recovery_kit(&volume_id).await {
                Ok(kit) => {
                    let _ = evt_tx.send(UiEvent::RecoveryKitStatus {
                        volume_id: volume_id.clone(),
                        has_kit: true,
                    });
                    let _ = evt_tx.send(UiEvent::RecoveryKitGenerated {
                        volume_id,
                        volume_name: vol_name,
                        recovery_key: kit.recovery_key.to_string(),
                    });
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::RecoverVolumeWithKit {
            volume_id,
            recovery_key,
            remember_in_keychain,
        } => {
            match engine
                .recover_volume_with_kit(&volume_id, &recovery_key, remember_in_keychain)
                .await
            {
                Ok(()) => {
                    send_ok(evt_tx, "Vault unlocked with recovery key");
                    push_volumes(engine, evt_tx).await;
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
        UiCommand::MigrateVolumeStorage {
            volume_id,
            kind,
            target_provider_id,
            data_shards,
            parity_shards,
        } => {
            match engine
                .migrate_volume_storage(
                    &volume_id,
                    kind,
                    target_provider_id,
                    data_shards,
                    parity_shards,
                    CancellationToken::new(),
                )
                .await
            {
                Ok(migrated_chunks) => {
                    let _ = engine.drain_jobs().await;
                    let _ = evt_tx.send(UiEvent::StorageMigrationCompleted {
                        volume_id: volume_id.clone(),
                        migrated_chunks,
                    });
                    if let Ok(summary) = engine.get_volume_health(&volume_id).await {
                        let _ = evt_tx.send(UiEvent::VolumeHealthLoaded { volume_id, summary });
                    }
                    push_volumes(engine, evt_tx).await;
                    push_jobs(engine, evt_tx).await;
                    send_ok(
                        evt_tx,
                        format!("Storage migration complete ({migrated_chunks} chunks updated)"),
                    );
                }
                Err(e) => send_err(evt_tx, e.to_string()),
            }
        }
    }
}

fn guess_mime(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/matroska",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("flac") => "audio/flac",
        Some("ogg" | "oga") => "audio/ogg",
        Some("m4a" | "aac") => "audio/mp4",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("pdf") => "application/pdf",
        Some("txt" | "md" | "log") => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_store::MemorySecretStore;
    use tempfile::TempDir;

    #[tokio::test]
    async fn bridge_handles_refresh_provider_and_volume_lifecycle() {
        let dir = TempDir::new().unwrap();
        let secrets = Arc::new(MemorySecretStore::from_bytes([0x11; 32]));
        let engine = AetherEngine::open(&dir.path().join("bridge.db"), secrets)
            .await
            .unwrap();

        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
        let (transfers_tx, _transfers_rx) = watch::channel(HashMap::new());
        let (media_frame_tx, mut media_frame_rx) = watch::channel(None);
        let mount_manager = Arc::new(MountManager::new());
        let auto_lock = Arc::new(AtomicU64::new(15));
        let shutdown = CancellationToken::new();

        let bridge_handle = tokio::spawn(run_engine_bridge(
            engine.clone(),
            cmd_rx,
            evt_tx,
            transfers_tx,
            media_frame_tx,
            mount_manager.clone(),
            Some(dir.path().join("vfs-staging")),
            auto_lock,
            None,
            shutdown.clone(),
        ));

        cmd_tx
            .send(UiCommand::LinkLocalProvider {
                display_name: "Disk".into(),
                root_dir: dir.path().join("prov"),
            })
            .await
            .unwrap();
        cmd_tx.send(UiCommand::RefreshAll).await.unwrap();

        let mut saw_provider = false;
        let mut provider_id = 0i64;
        for _ in 0..10 {
            if let Ok(Some(UiEvent::ProvidersLoaded(list))) =
                tokio::time::timeout(Duration::from_secs(2), evt_rx.recv()).await
            {
                if list.len() == 1 && list[0].display_name == "Disk" {
                    provider_id = list[0].id;
                    saw_provider = true;
                    break;
                }
            }
        }
        assert!(saw_provider);

        // Verify media player command flow through the bridge on an encrypted audio file.
        let vol = engine
            .create_volume(
                "AudioVol",
                "",
                aether_domain::VolumeKind::Enterprise,
                Some(provider_id),
                1,
                0,
                &secrecy::SecretString::from("pw"),
            )
            .await
            .unwrap();
        let wav_path = dir.path().join("tone.wav");
        let sr = 8000u32;
        let mut wav = Vec::with_capacity(44 + 8000 * 2);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + 16000u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sr.to_le_bytes());
        wav.extend_from_slice(&(sr * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.resize(44 + 16000, 0x10);
        tokio::fs::write(&wav_path, &wav).await.unwrap();

        let uploaded = engine
            .upload_file(
                &vol.id,
                None,
                &wav_path,
                "audio/wav",
                UploadOptions::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        cmd_tx
            .send(UiCommand::OpenMediaPlayer {
                file_id: uploaded.id,
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                media_frame_rx.changed().await.unwrap();
                if let Some(ref f) = *media_frame_rx.borrow() {
                    if f.file_id == uploaded.id && !f.rgba.is_empty() {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();

        cmd_tx.send(UiCommand::CloseMediaPlayer).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = evt_rx.recv().await {
                if matches!(ev, UiEvent::MediaPlayerClosed) {
                    break;
                }
            }
        })
        .await
        .unwrap();

        // Mount VFS drive and verify LockVolume auto-unmounts it cleanly.
        cmd_tx
            .send(UiCommand::MountVolume {
                volume_id: vol.id.clone(),
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = evt_rx.recv().await {
                if let UiEvent::MountsUpdated(list) = ev {
                    if list.iter().any(|m| m.volume_id == vol.id) {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(mount_manager.is_mounted(&vol.id));

        cmd_tx
            .send(UiCommand::LockVolume {
                volume_id: vol.id.clone(),
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = evt_rx.recv().await {
                if let UiEvent::MountsUpdated(list) = ev {
                    if list.is_empty() {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(!mount_manager.is_mounted(&vol.id));

        shutdown.cancel();
        let _ = bridge_handle.await;
    }
}
