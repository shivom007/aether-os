//! Durable cursor-based Mode B catalog synchronization coordinator.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use aether_domain::{CryptoVersion, VolumeId, VolumeKind};
use aether_store::{AetherStore, CreateVolumeInput, StoreError};
use tokio_util::sync::CancellationToken;

use crate::client::RemoteControlClient;
use crate::protocol::{SyncCheckpoint, SyncDeltaEvent, SyncPushVolume};
use crate::SyncError;

/// Summary of one delta synchronization pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Number of remote events applied during this pass.
    pub events_applied: usize,
    /// Persistent monotonic cursor after completion.
    pub cursor: i64,
}

/// Synchronizes local `AetherStore` state with an `aether-server` control plane.
#[derive(Clone)]
pub struct SyncCoordinator {
    client: RemoteControlClient,
    checkpoint_path: PathBuf,
}

impl SyncCoordinator {
    /// Construct a sync coordinator storing durable cursor state at `checkpoint_path`.
    pub fn new(client: RemoteControlClient, checkpoint_path: PathBuf) -> Self {
        Self {
            client,
            checkpoint_path,
        }
    }

    /// Load the last committed monotonic cursor (returns `0` if none persisted yet).
    pub fn load_cursor(&self) -> Result<i64, SyncError> {
        if !self.checkpoint_path.exists() {
            return Ok(0);
        }
        let raw = fs::read(&self.checkpoint_path)?;
        let cp: SyncCheckpoint = serde_json::from_slice(&raw)?;
        Ok(cp.last_seq)
    }

    fn save_cursor(&self, cursor: i64) -> Result<(), SyncError> {
        if let Some(parent) = self.checkpoint_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_vec_pretty(&SyncCheckpoint { last_seq: cursor })?;
        let tmp = self.checkpoint_path.with_extension("tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, &self.checkpoint_path)?;
        Ok(())
    }

    /// Push all locally known volumes to the control plane (`POST /api/v2/sync/push`).
    pub async fn push_local_volumes(&self, local_store: &AetherStore) -> Result<usize, SyncError> {
        let vols = local_store.list_volumes().await?;
        if vols.is_empty() {
            return Ok(0);
        }
        let payload: Vec<SyncPushVolume> = vols
            .into_iter()
            .map(|v| SyncPushVolume {
                id: v.id.to_string(),
                name: v.name,
                description: v.description,
                master_key_fingerprint: v.master_key_fingerprint,
                kdf_salt: v.kdf_salt,
                crypto_version: i64::from(u8::from(v.crypto_version)),
                volume_type: match v.volume_kind {
                    VolumeKind::Standard => "standard".into(),
                    VolumeKind::Enterprise => "enterprise".into(),
                },
                default_data_shards: i64::from(v.default_data_shards),
                default_parity_shards: i64::from(v.default_parity_shards),
            })
            .collect();
        let res = self.client.push_volumes(payload).await?;
        Ok(res.applied)
    }

    /// Pull and apply all pending delta events since the persisted cursor checkpoint.
    pub async fn sync_once(&self, local_store: &AetherStore) -> Result<SyncReport, SyncError> {
        let mut cursor = self.load_cursor()?;
        let mut applied = 0usize;

        loop {
            let page = self.client.pull_delta(cursor, 200).await?;
            for ev in &page.events {
                Self::apply_event(local_store, ev).await?;
                applied += 1;
            }
            if page.next_cursor > cursor {
                cursor = page.next_cursor;
                self.save_cursor(cursor)?;
            }
            if !page.has_more || page.events.is_empty() {
                break;
            }
        }

        Ok(SyncReport {
            events_applied: applied,
            cursor,
        })
    }

    async fn apply_event(local_store: &AetherStore, ev: &SyncDeltaEvent) -> Result<(), SyncError> {
        if ev.entity_type != "volume" {
            // Folder/file incremental records are handled seamlessly when browsing or extended later.
            return Ok(());
        }

        let vol_id: VolumeId = ev.entity_id.parse()?;
        if ev.op == "delete" {
            match local_store.delete_volume(&vol_id).await {
                Ok(()) | Err(StoreError::NotFound { .. }) => return Ok(()),
                Err(StoreError::Conflict(_)) => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }

        if ev.op == "upsert" {
            // Idempotent insert when volume does not yet exist locally.
            if local_store.get_volume(&vol_id).await.is_ok() {
                return Ok(());
            }
            let p = &ev.payload;
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Synced Volume")
                .to_owned();
            let description = p
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let fp = p
                .get("masterKeyFingerprint")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let salt = p
                .get("kdfSalt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let crypto_u8 = p
                .get("cryptoVersion")
                .and_then(|v| v.as_u64())
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or(3);
            let crypto_version = CryptoVersion::try_from(crypto_u8).unwrap_or(CryptoVersion::V3);
            let volume_kind = match p.get("volumeType").and_then(|v| v.as_str()) {
                Some("enterprise") => VolumeKind::Enterprise,
                _ => VolumeKind::Standard,
            };
            let k = p
                .get("defaultDataShards")
                .and_then(|v| v.as_u64())
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(10);
            let m = p
                .get("defaultParityShards")
                .and_then(|v| v.as_u64())
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(4);

            local_store
                .create_volume(CreateVolumeInput {
                    id: vol_id,
                    name,
                    description,
                    master_key_fingerprint: fp,
                    kdf_salt: salt,
                    crypto_version,
                    volume_kind,
                    target_provider_id: None,
                    default_data_shards: k,
                    default_parity_shards: m,
                    encrypted_meta: None,
                })
                .await?;
        }

        Ok(())
    }

    /// Spawn a background Mode B periodic sync task until `shutdown` is cancelled.
    pub fn spawn_sync_loop(
        self,
        local_store: AetherStore,
        interval: Duration,
        shutdown: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval.max(Duration::from_secs(5)));
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        if let Err(e) = self.sync_once(&local_store).await {
                            tracing::debug!(error = %e, "mode B delta sync tick skipped");
                        }
                    }
                }
            }
        })
    }
}
