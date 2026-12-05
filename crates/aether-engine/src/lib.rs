//! # aether-engine
//!
//! Core Aether-OS orchestrator combining `aether-domain`, `aether-crypto`,
//! `aether-erasure`, `aether-store`, and `aether-providers` into a unified
//! desktop engine with bounded-memory upload/download pipelines, self-tuning
//! hedged shard fetching, durable outbox background jobs, and Prometheus metrics.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod compute;
pub mod contract;
pub mod download;
pub mod hedged_fetch;
pub mod metrics;
pub mod upload;
pub mod worker;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aether_crypto::{
    derive_master_key, master_key_fingerprint, open_metadata, seal_metadata, unwrap_file_dek,
    KdfParams, UnlockedVolumeKey,
};
use aether_domain::{
    CryptoVersion, File, Folder, Job, JobType, MediaMetadata, ProviderKind, UserProvider, Volume,
    VolumeId, VolumeKind,
};
use aether_media::{
    open_thumbnail, AetherSeekableStream, CacheStats, ChunkFetcher, ChunkLayout,
    EncryptedChunkCache, MediaError, DEFAULT_CACHE_MAX_BYTES,
};
use aether_providers::{
    build_provider, ManagedProvider, ProviderConfig, StorageProvider,
};
use aether_store::{
    AetherStore, ChunkWithShards, CreateVolumeInput, DirectoryListing, FileDetails, JobCounts,
    JobPayload, LocalSecretStore, StoreError,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use download::{fetch_and_decrypt_chunk, ChunkDecryptParams};
use rand::{rngs::OsRng, RngCore};
use secrecy::{ExposeSecret, SecretString};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

pub use compute::ComputePools;
pub use contract::{
    EngineCommand, EngineEvent, JobEventView, ProviderHealthView, ToastLevel, TransferKind,
    TransferSnapshot, TransferStage,
};
pub use download::download_file_pipeline;
pub use hedged_fetch::{fetch_minimum_shards, HedgedFetchResult};
pub use upload::{
    compute_file_fingerprint, select_chunk_size, upload_bytes_pipeline, upload_file_pipeline,
    UploadOptions,
};
pub use worker::JobRunner;

/// Errors returned by `aether-engine`.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// Persistence error.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    /// Cryptographic error.
    #[error("crypto error: {0}")]
    Crypto(#[from] aether_crypto::CryptoError),
    /// Erasure coding error.
    #[error("erasure error: {0}")]
    Erasure(#[from] aether_erasure::ErasureError),
    /// Not enough verified shards could be fetched to reconstruct a chunk.
    #[error("insufficient shards (need {needed}, have {have}): {details}")]
    ShardFetchFailed {
        /// Minimum shards required (`K`).
        needed: usize,
        /// Verified shards successfully fetched.
        have: usize,
        /// Per-shard error details.
        details: String,
    },
    /// Storage provider error.
    #[error("provider error: {0}")]
    Provider(aether_providers::ProviderError),
    /// Media probing, caching, or streaming error.
    #[error("media error: {0}")]
    Media(#[from] MediaError),
    /// Compute thread pool error.
    #[error("compute error: {0}")]
    Compute(String),
    /// Invalid input or configuration.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Volume must be unlocked before encrypting/decrypting.
    #[error("volume {0} is locked")]
    VolumeLocked(VolumeId),
    /// Passphrase failed fingerprint verification.
    #[error("incorrect passphrase for volume {0}")]
    InvalidPassphrase(VolumeId),
    /// Operation cancelled.
    #[error("operation cancelled")]
    Cancelled,
    /// Local filesystem I/O error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization error.
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

impl From<aether_providers::ProviderError> for EngineError {
    fn from(err: aether_providers::ProviderError) -> Self {
        match err {
            aether_providers::ProviderError::Cancelled => Self::Cancelled,
            other => Self::Provider(other),
        }
    }
}

mod async_trait_hook {
    use std::sync::Arc;

    use aether_providers::{ProviderError, TokenPersistHook};
    use aether_store::AetherStore;

    pub(crate) struct StoreTokenHook {
        pub(crate) store: AetherStore,
        pub(crate) provider_id: i64,
    }

    #[async_trait::async_trait]
    impl TokenPersistHook for StoreTokenHook {
        async fn persist_config_json(&self, config_json: Vec<u8>) -> Result<(), ProviderError> {
            self.store
                .update_provider_config(self.provider_id, &config_json)
                .await
                .map_err(|e| ProviderError::InvalidConfig(e.to_string()))
        }
    }

    pub(crate) fn make_hook(store: AetherStore, provider_id: i64) -> Arc<dyn TokenPersistHook> {
        Arc::new(StoreTokenHook { store, provider_id })
    }
}

// Re-export async_trait via aether_providers' internal dependency? No, let's check:
// TokenPersistHook uses `#[async_trait]` from `async-trait`. Let's use `async-trait` directly
// in `Cargo.toml` OR implement `TokenPersistHook` without proc macro? Actually adding `async-trait`
// to `aether-engine/Cargo.toml` is 1 line! Wait—let's check `aether-engine/Cargo.toml`.

/// Primary Aether-OS headless engine coordinating volumes, transfers, providers, and durable jobs.
#[derive(Clone)]
pub struct AetherEngine {
    store: AetherStore,
    compute: ComputePools,
    providers: Arc<RwLock<HashMap<i64, Arc<dyn StorageProvider>>>>,
    unlocked_volumes: Arc<RwLock<HashMap<VolumeId, UnlockedVolumeKey>>>,
    transfers_tx: Arc<watch::Sender<HashMap<Uuid, TransferSnapshot>>>,
    events_tx: broadcast::Sender<EngineEvent>,
    worker_paused: Arc<AtomicBool>,
    media_cache: Arc<EncryptedChunkCache>,
}

impl AetherEngine {
    /// Open an on-disk engine instance, initialize Prometheus metrics, recover
    /// stale running jobs, and hydrate linked storage providers.
    pub async fn open(
        db_path: &Path,
        secrets: Arc<dyn LocalSecretStore>,
    ) -> Result<Self, EngineError> {
        let store = AetherStore::open(db_path, secrets).await?;
        let cache_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("media-cache");
        Self::from_store(store, Some(&cache_dir)).await
    }

    /// Open an in-memory engine instance (for tests and ephemeral CLI runs).
    pub async fn open_in_memory(secrets: Arc<dyn LocalSecretStore>) -> Result<Self, EngineError> {
        let store = AetherStore::open_in_memory(secrets).await?;
        Self::from_store(store, None).await
    }

    async fn from_store(
        store: AetherStore,
        media_cache_dir: Option<&Path>,
    ) -> Result<Self, EngineError> {
        let _ = metrics::init_prometheus_recorder();
        let _ = store.recover_stale_running_jobs().await?;

        let compute = ComputePools::new_default()?;
        let (transfers_tx, _) = watch::channel(HashMap::new());
        let (events_tx, _) = broadcast::channel(256);
        let media_cache = Arc::new(match media_cache_dir {
            Some(dir) => EncryptedChunkCache::new(dir.to_path_buf(), DEFAULT_CACHE_MAX_BYTES)?,
            None => EncryptedChunkCache::new_ephemeral(DEFAULT_CACHE_MAX_BYTES)?,
        });

        let engine = Self {
            store,
            compute,
            providers: Arc::new(RwLock::new(HashMap::new())),
            unlocked_volumes: Arc::new(RwLock::new(HashMap::new())),
            transfers_tx: Arc::new(transfers_tx),
            events_tx,
            worker_paused: Arc::new(AtomicBool::new(false)),
            media_cache,
        };
        engine.reload_providers().await?;
        Ok(engine)
    }

    /// Borrow the underlying store.
    pub fn store(&self) -> &AetherStore {
        &self.store
    }

    /// Borrow the compute pool.
    pub fn compute(&self) -> &ComputePools {
        &self.compute
    }

    /// Subscribe to UI engine events.
    pub fn subscribe_events(&self) -> broadcast::Receiver<EngineEvent> {
        self.events_tx.subscribe()
    }

    /// Subscribe to throttled transfer progress snapshots.
    pub fn subscribe_transfers(&self) -> watch::Receiver<HashMap<Uuid, TransferSnapshot>> {
        self.transfers_tx.subscribe()
    }

    /// Render Prometheus text exposition from the in-process metrics registry.
    pub fn render_prometheus_metrics(&self) -> String {
        metrics::render_prometheus_text()
    }

    /// Reload and instantiate [`ManagedProvider`] wrappers for all persisted providers.
    pub async fn reload_providers(&self) -> Result<(), EngineError> {
        let rows = self.store.list_providers().await?;
        let mut map: HashMap<i64, Arc<dyn StorageProvider>> = HashMap::new();
        for row in rows {
            let (_, cfg_bytes) = self.store.get_provider_with_config(row.id).await?;
            let cfg: ProviderConfig = serde_json::from_slice(&cfg_bytes)?;
            let hook = async_trait_hook::make_hook(self.store.clone(), row.id);
            let inner = build_provider(cfg, Some(hook))?;
            let managed: Arc<dyn StorageProvider> = Arc::new(ManagedProvider::new(inner));
            map.insert(row.id, managed);
        }
        if let Ok(mut guard) = self.providers.write() {
            *guard = map;
        }
        Ok(())
    }

    /// Inject a custom/mock provider instance directly (primarily for chaos/hedging tests).
    pub fn register_runtime_provider(
        &self,
        provider_id: i64,
        provider: Arc<dyn StorageProvider>,
    ) {
        if let Ok(mut guard) = self.providers.write() {
            guard.insert(provider_id, provider);
        }
    }

    /// Resolve a runtime provider by database row id.
    pub fn resolve_provider(&self, provider_id: i64) -> Option<Arc<dyn StorageProvider>> {
        self.providers
            .read()
            .ok()
            .and_then(|g| g.get(&provider_id).cloned())
    }

    /// Persist a new linked provider and hydrate its runtime adapter.
    pub async fn add_provider(
        &self,
        kind: ProviderKind,
        display_name: &str,
        config: &ProviderConfig,
    ) -> Result<UserProvider, EngineError> {
        let json = serde_json::to_vec(config)?;
        let row = self
            .store
            .create_provider(kind, display_name, &json)
            .await?;
        let hook = async_trait_hook::make_hook(self.store.clone(), row.id);
        let inner = build_provider(config.clone(), Some(hook))?;
        self.register_runtime_provider(row.id, Arc::new(ManagedProvider::new(inner)));
        Ok(row)
    }

    /// Run authenticated health probes across all linked providers.
    pub async fn check_all_providers_health(
        &self,
    ) -> Result<Vec<ProviderHealthView>, EngineError> {
        let rows = self.store.list_providers().await?;
        let mut views = Vec::with_capacity(rows.len());
        for row in rows {
            let (status, latency) = match self.resolve_provider(row.id) {
                Some(prov) => match prov.check_health().await {
                    Ok(rep) => {
                        let st = if rep.healthy { "healthy" } else { "unhealthy" };
                        (st.to_owned(), Some(rep.latency_ms))
                    }
                    Err(_) => ("unhealthy".to_owned(), None),
                },
                None => ("unknown".to_owned(), None),
            };
            self.store
                .update_provider_health(row.id, &status, latency.unwrap_or(0))
                .await?;
            views.push(ProviderHealthView {
                provider_id: row.id,
                kind: row.provider_kind,
                display_name: row.display_name,
                status,
                latency_ms: latency,
            });
        }
        let _ = self
            .events_tx
            .send(EngineEvent::ProviderHealthUpdated(views.clone()));
        Ok(views)
    }

    /// Create and immediately unlock a new Crypto v3 volume.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_volume(
        &self,
        name: &str,
        description: &str,
        kind: VolumeKind,
        target_provider_id: Option<i64>,
        data_shards: u16,
        parity_shards: u16,
        passphrase: &SecretString,
    ) -> Result<Volume, EngineError> {
        let mut salt = [0u8; 32];
        OsRng.fill_bytes(&mut salt);
        let salt_b64 = B64.encode(salt);
        let pass_bytes = passphrase.expose_secret().as_bytes().to_vec();

        let (vmk, fingerprint) = self
            .compute
            .spawn(move || -> Result<([u8; 32], String), EngineError> {
                let derived = derive_master_key(&pass_bytes, &salt, KdfParams::default())?;
                let fp = master_key_fingerprint(&derived);
                Ok((*derived, fp))
            })
            .await??;

        let vol_id = VolumeId::new();
        let meta_json = serde_json::json!({
            "name": name,
            "description": description,
        });
        let sealed_meta = seal_metadata(&vmk, &salt, &vol_id, meta_json.to_string().as_bytes())?;

        let (k, m_shards) = if kind == VolumeKind::Enterprise {
            (1, 0)
        } else {
            (data_shards, parity_shards)
        };

        let vol = self
            .store
            .create_volume(CreateVolumeInput {
                id: vol_id.clone(),
                name: name.to_owned(),
                description: description.to_owned(),
                master_key_fingerprint: fingerprint.clone(),
                kdf_salt: salt_b64,
                crypto_version: CryptoVersion::V3,
                volume_kind: kind,
                target_provider_id,
                default_data_shards: k,
                default_parity_shards: m_shards,
                encrypted_meta: Some(sealed_meta),
            })
            .await?;

        if let Ok(mut guard) = self.unlocked_volumes.write() {
            guard.insert(
                vol_id.clone(),
                UnlockedVolumeKey::new(vol_id.clone(), vmk, fingerprint),
            );
        }
        let _ = self.events_tx.send(EngineEvent::VolumeStateChanged {
            volume_id: vol_id,
            unlocked: true,
        });
        Ok(vol)
    }

    /// Derive and verify the Volume Master Key, keeping it in zeroized memory.
    pub async fn unlock_volume(
        &self,
        volume_id: &VolumeId,
        passphrase: &SecretString,
    ) -> Result<(), EngineError> {
        self.unlock_volume_with_options(volume_id, passphrase, false)
            .await
    }

    /// Derive and verify the Volume Master Key, optionally caching it in the OS keychain.
    pub async fn unlock_volume_with_options(
        &self,
        volume_id: &VolumeId,
        passphrase: &SecretString,
        remember_in_keychain: bool,
    ) -> Result<(), EngineError> {
        let vol = self.store.get_volume(volume_id).await?;
        let salt = B64
            .decode(&vol.kdf_salt)
            .map_err(|e| EngineError::InvalidInput(format!("invalid volume kdf_salt: {e}")))?;
        let pass_bytes = passphrase.expose_secret().as_bytes().to_vec();

        let (vmk, fp) = self
            .compute
            .spawn(move || -> Result<([u8; 32], String), EngineError> {
                let derived = derive_master_key(&pass_bytes, &salt, KdfParams::default())?;
                let fp = master_key_fingerprint(&derived);
                Ok((*derived, fp))
            })
            .await??;

        if fp != vol.master_key_fingerprint {
            return Err(EngineError::InvalidPassphrase(volume_id.clone()));
        }

        if remember_in_keychain {
            self.store
                .secrets()
                .store_volume_key(volume_id.as_str(), &vmk)?;
        }

        if let Ok(mut guard) = self.unlocked_volumes.write() {
            guard.insert(
                volume_id.clone(),
                UnlockedVolumeKey::new(volume_id.clone(), vmk, fp),
            );
        }
        let _ = self.events_tx.send(EngineEvent::VolumeStateChanged {
            volume_id: volume_id.clone(),
            unlocked: true,
        });
        Ok(())
    }

    /// Attempt to unlock `volume_id` from a previously cached OS keychain key.
    /// Returns `Ok(true)` if unlocked, `Ok(false)` if no cached key was present.
    pub async fn try_unlock_from_keychain(
        &self,
        volume_id: &VolumeId,
    ) -> Result<bool, EngineError> {
        let vol = self.store.get_volume(volume_id).await?;
        let Some(cached_key) = self.store.secrets().load_volume_key(volume_id.as_str())? else {
            return Ok(false);
        };
        let fp = master_key_fingerprint(&cached_key);
        if fp != vol.master_key_fingerprint {
            let _ = self.store.secrets().delete_volume_key(volume_id.as_str());
            return Ok(false);
        }
        if let Ok(mut guard) = self.unlocked_volumes.write() {
            guard.insert(
                volume_id.clone(),
                UnlockedVolumeKey::new(volume_id.clone(), *cached_key, fp),
            );
        }
        let _ = self.events_tx.send(EngineEvent::VolumeStateChanged {
            volume_id: volume_id.clone(),
            unlocked: true,
        });
        Ok(true)
    }

    /// Delete any cached Volume Master Key for `volume_id` from the OS keychain.
    pub fn forget_volume_key(&self, volume_id: &VolumeId) -> Result<(), EngineError> {
        Ok(self.store.secrets().delete_volume_key(volume_id.as_str())?)
    }

    /// Return whether `volume_id` is currently unlocked in memory.
    pub fn is_volume_unlocked(&self, volume_id: &VolumeId) -> bool {
        self.unlocked_volumes
            .read()
            .map(|g| g.contains_key(volume_id))
            .unwrap_or(false)
    }

    /// Snapshot the currently unlocked volume ids.
    pub fn unlocked_volume_ids(&self) -> Vec<VolumeId> {
        self.unlocked_volumes
            .read()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Delete an empty volume and remove any cached keychain entry.
    pub async fn delete_volume(&self, volume_id: &VolumeId) -> Result<(), EngineError> {
        self.store.delete_volume(volume_id).await?;
        self.lock_volume(volume_id);
        let _ = self.forget_volume_key(volume_id);
        Ok(())
    }

    /// Delete an empty folder.
    pub async fn delete_folder(&self, folder_id: i64) -> Result<(), EngineError> {
        Ok(self.store.delete_folder(folder_id).await?)
    }

    /// Unlink a storage provider from the catalog and runtime registry.
    pub async fn unlink_provider(&self, provider_id: i64) -> Result<(), EngineError> {
        self.store.delete_provider(provider_id).await?;
        if let Ok(mut guard) = self.providers.write() {
            guard.remove(&provider_id);
        }
        Ok(())
    }

    /// Lock a single volume (drops and zeroizes its key, and purges encrypted SSD media cache).
    pub fn lock_volume(&self, volume_id: &VolumeId) {
        if let Ok(mut guard) = self.unlocked_volumes.write() {
            guard.remove(volume_id);
        }
        self.media_cache.purge();
        let _ = self.events_tx.send(EngineEvent::VolumeStateChanged {
            volume_id: volume_id.clone(),
            unlocked: false,
        });
    }

    /// Lock all unlocked volumes immediately ("Panic Lock") and purge encrypted SSD media cache.
    pub fn lock_all_volumes(&self) {
        let ids: Vec<VolumeId> = if let Ok(mut guard) = self.unlocked_volumes.write() {
            let keys: Vec<VolumeId> = guard.keys().cloned().collect();
            guard.clear();
            keys
        } else {
            Vec::new()
        };
        self.media_cache.purge();
        for id in ids {
            let _ = self.events_tx.send(EngineEvent::VolumeStateChanged {
                volume_id: id,
                unlocked: false,
            });
        }
    }

    /// Lock any volumes idle longer than `timeout`.
    pub fn lock_expired_volumes(&self, timeout: Duration) -> usize {
        let expired: Vec<VolumeId> = if let Ok(mut guard) = self.unlocked_volumes.write() {
            let keys: Vec<VolumeId> = guard
                .iter()
                .filter(|(_, k)| k.is_idle_expired(timeout))
                .map(|(id, _)| id.clone())
                .collect();
            for id in &keys {
                guard.remove(id);
            }
            keys
        } else {
            Vec::new()
        };
        let count = expired.len();
        for id in expired {
            let _ = self.events_tx.send(EngineEvent::VolumeStateChanged {
                volume_id: id,
                unlocked: false,
            });
        }
        count
    }

    fn get_unlocked_key(&self, volume_id: &VolumeId) -> Result<UnlockedVolumeKey, EngineError> {
        let mut guard = self
            .unlocked_volumes
            .write()
            .map_err(|_| EngineError::Compute("volume lock poisoned".into()))?;
        let key = guard
            .get_mut(volume_id)
            .ok_or_else(|| EngineError::VolumeLocked(volume_id.clone()))?;
        key.touch();
        Ok(UnlockedVolumeKey::new(
            key.volume_id().clone(),
            *key.expose_master_key(),
            key.fingerprint().to_owned(),
        ))
    }

    /// Create a folder (sealing `name` for v3 unlocked volumes).
    pub async fn create_folder(
        &self,
        volume_id: &VolumeId,
        parent_id: Option<i64>,
        name: &str,
    ) -> Result<Folder, EngineError> {
        let vol = self.store.get_volume(volume_id).await?;
        let sealed = if vol.crypto_version == CryptoVersion::V3 {
            let key = self.get_unlocked_key(volume_id)?;
            let salt = B64
                .decode(&vol.kdf_salt)
                .map_err(|e| EngineError::InvalidInput(e.to_string()))?;
            let json = serde_json::json!({ "name": name }).to_string();
            Some(seal_metadata(
                key.expose_master_key(),
                &salt,
                volume_id,
                json.as_bytes(),
            )?)
        } else {
            None
        };
        Ok(self
            .store
            .create_folder(volume_id, parent_id, name, sealed.as_deref())
            .await?)
    }

    /// List a volume directory, decrypting v3 `encrypted_meta` names when unlocked.
    pub async fn list_directory(
        &self,
        volume_id: &VolumeId,
        parent_id: Option<i64>,
    ) -> Result<DirectoryListing, EngineError> {
        let vol = self.store.get_volume(volume_id).await?;
        let mut listing = self.store.list_directory(volume_id, parent_id).await?;
        if let Ok(key) = self.get_unlocked_key(volume_id) {
            if let Ok(salt) = B64.decode(&vol.kdf_salt) {
                for folder in &mut listing.folders {
                    if let Some(blob) = &folder.encrypted_meta {
                        if let Ok(plain) =
                            open_metadata(key.expose_master_key(), &salt, volume_id, blob)
                        {
                            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&plain) {
                                if let Some(n) = val.get("name").and_then(|v| v.as_str()) {
                                    folder.name = n.to_owned();
                                }
                            }
                        }
                    }
                }
                for file in &mut listing.files {
                    decrypt_file_metadata(&key, &salt, volume_id, file);
                }
            }
        }
        Ok(listing)
    }

    /// Upload a local file into an unlocked volume.
    pub async fn upload_file(
        &self,
        volume_id: &VolumeId,
        folder_id: Option<i64>,
        source_path: &Path,
        mime_type: &str,
        options: UploadOptions,
        cancel: CancellationToken,
    ) -> Result<File, EngineError> {
        let vol = self.store.get_volume(volume_id).await?;
        let unlocked = self.get_unlocked_key(volume_id)?;
        let provider_ids: Vec<i64> = self
            .store
            .list_providers()
            .await?
            .into_iter()
            .map(|p| p.id)
            .collect();

        let transfer_id = Uuid::new_v4();
        let file_name = source_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();
        let transfers_tx = self.transfers_tx.clone();
        let vol_id_clone = volume_id.clone();

        let res = upload_file_pipeline(
            &self.store,
            &self.compute,
            &vol,
            &unlocked,
            folder_id,
            source_path,
            mime_type,
            options,
            &provider_ids,
            |pid| self.resolve_provider(pid),
            |done, total| {
                transfers_tx.send_modify(|map| {
                    map.insert(
                        transfer_id,
                        TransferSnapshot {
                            transfer_id,
                            volume_id: vol_id_clone.clone(),
                            name: file_name.clone(),
                            kind: TransferKind::Upload,
                            stage: if done >= total && total > 0 {
                                TransferStage::Complete
                            } else {
                                TransferStage::Transferring
                            },
                            total_bytes: total,
                            completed_bytes: done,
                            error: None,
                        },
                    );
                });
            },
            cancel,
        )
        .await;

        if let Err(ref e) = res {
            self.transfers_tx.send_modify(|map| {
                map.insert(
                    transfer_id,
                    TransferSnapshot {
                        transfer_id,
                        volume_id: volume_id.clone(),
                        name: file_name.clone(),
                        kind: TransferKind::Upload,
                        stage: if matches!(e, EngineError::Cancelled) {
                            TransferStage::Cancelled
                        } else {
                            TransferStage::Error
                        },
                        total_bytes: 0,
                        completed_bytes: 0,
                        error: Some(e.to_string()),
                    },
                );
            });
        }
        res
    }

    /// Download and decrypt a file from an unlocked volume to `destination`.
    pub async fn download_file(
        &self,
        file_id: i64,
        destination: &Path,
        cancel: CancellationToken,
    ) -> Result<(), EngineError> {
        let details: FileDetails = self.store.get_file_details(file_id).await?;
        let vol = self.store.get_volume(&details.file.volume_id).await?;
        let unlocked = self.get_unlocked_key(&vol.id)?;

        let transfer_id = Uuid::new_v4();
        let transfers_tx = self.transfers_tx.clone();
        let vol_id = vol.id.clone();
        let name = details.file.name.clone();
        let engine_clone = self.clone();

        download_file_pipeline(
            &self.store,
            &self.compute,
            &vol,
            &unlocked,
            file_id,
            destination,
            move |pid| engine_clone.resolve_provider(pid),
            |done, total| {
                transfers_tx.send_modify(|map| {
                    map.insert(
                        transfer_id,
                        TransferSnapshot {
                            transfer_id,
                            volume_id: vol_id.clone(),
                            name: name.clone(),
                            kind: TransferKind::Download,
                            stage: if done >= total {
                                TransferStage::Complete
                            } else {
                                TransferStage::Transferring
                            },
                            total_bytes: total,
                            completed_bytes: done,
                            error: None,
                        },
                    );
                });
            },
            cancel,
        )
        .await
    }

    /// Delete a file transactionally and enqueue physical shard deletions in the durable outbox.
    pub async fn delete_file(&self, file_id: i64) -> Result<usize, EngineError> {
        Ok(self.store.delete_file_transactional(file_id).await?)
    }

    /// Enqueue a garbage collection sweep job (`pending` shards older than `max_age_hours`).
    pub async fn enqueue_gc_sweep(&self, max_age_hours: u64) -> Result<Job, EngineError> {
        let payload = serde_json::to_string(&JobPayload::GcSweep { max_age_hours })?;
        Ok(self.store.enqueue_job(JobType::GcSweep, payload, 3).await?)
    }

    /// Enqueue a proactive integrity scrub & self-heal job for `chunk_id`.
    pub async fn enqueue_scrub_chunk(&self, chunk_id: i64) -> Result<Job, EngineError> {
        let payload = serde_json::to_string(&JobPayload::ScrubChunk { chunk_id })?;
        Ok(self
            .store
            .enqueue_job(JobType::ScrubChunk, payload, 5)
            .await?)
    }

    /// Encrypt and upload an in-memory `Zeroizing<Vec<u8>>` buffer (e.g., from VFS write-back
    /// staging) without creating plaintext files on disk.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_bytes(
        &self,
        volume_id: &VolumeId,
        folder_id: Option<i64>,
        file_name: &str,
        mime_type: &str,
        data: Zeroizing<Vec<u8>>,
        options: UploadOptions,
        cancel: CancellationToken,
    ) -> Result<File, EngineError> {
        let vol = self.store.get_volume(volume_id).await?;
        let unlocked = self.get_unlocked_key(volume_id)?;
        let provider_ids: Vec<i64> = self
            .store
            .list_providers()
            .await?
            .into_iter()
            .map(|p| p.id)
            .collect();

        let transfer_id = Uuid::new_v4();
        let transfers_tx = self.transfers_tx.clone();
        let vol_id_clone = volume_id.clone();
        let name_owned = file_name.to_owned();

        let res = upload_bytes_pipeline(
            &self.store,
            &self.compute,
            &vol,
            &unlocked,
            folder_id,
            file_name,
            mime_type,
            data,
            options,
            &provider_ids,
            |pid| self.resolve_provider(pid),
            |done, total| {
                transfers_tx.send_modify(|map| {
                    map.insert(
                        transfer_id,
                        TransferSnapshot {
                            transfer_id,
                            volume_id: vol_id_clone.clone(),
                            name: name_owned.clone(),
                            kind: TransferKind::Upload,
                            stage: if done >= total {
                                TransferStage::Complete
                            } else {
                                TransferStage::Transferring
                            },
                            total_bytes: total,
                            completed_bytes: done,
                            error: None,
                        },
                    );
                });
            },
            cancel,
        )
        .await;

        if let Err(ref e) = res {
            self.transfers_tx.send_modify(|map| {
                map.insert(
                    transfer_id,
                    TransferSnapshot {
                        transfer_id,
                        volume_id: volume_id.clone(),
                        name: file_name.to_owned(),
                        kind: TransferKind::Upload,
                        stage: if matches!(e, EngineError::Cancelled) {
                            TransferStage::Cancelled
                        } else {
                            TransferStage::Error
                        },
                        total_bytes: 0,
                        completed_bytes: 0,
                        error: Some(e.to_string()),
                    },
                );
            });
        }
        res
    }

    /// Enqueue proactive `ScrubChunk` jobs for every chunk in `volume_id`.
    pub async fn enqueue_scrub_volume(&self, volume_id: &VolumeId) -> Result<usize, EngineError> {
        let chunk_ids = self.store.list_volume_chunk_ids(volume_id).await?;
        let mut count = 0usize;
        for cid in chunk_ids {
            let _ = self.enqueue_scrub_chunk(cid).await?;
            count += 1;
        }
        Ok(count)
    }

    /// Spawn periodic background maintenance: 12h GC sweeps and proactive volume shard scrubbing.
    pub fn spawn_maintenance_loop(
        &self,
        gc_interval: Duration,
        scrub_interval: Duration,
        shutdown: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let engine = self.clone();
        tokio::spawn(async move {
            let mut gc_tick = tokio::time::interval(gc_interval.max(Duration::from_secs(60)));
            let mut scrub_tick =
                tokio::time::interval(scrub_interval.max(Duration::from_secs(60)));
            gc_tick.tick().await;
            scrub_tick.tick().await;

            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = gc_tick.tick() => {
                        let _ = engine.enqueue_gc_sweep(24).await;
                    }
                    _ = scrub_tick.tick() => {
                        if let Ok(vols) = engine.store.list_volumes().await {
                            for v in vols {
                                let _ = engine.enqueue_scrub_volume(&v.id).await;
                            }
                        }
                    }
                }
            }
        })
    }

    /// Pause or resume the durable job worker pool.
    pub fn set_worker_pool_paused(&self, paused: bool) {
        self.worker_paused.store(paused, Ordering::Relaxed);
    }

    /// Whether the durable job worker pool is currently paused.
    pub fn is_worker_pool_paused(&self) -> bool {
        self.worker_paused.load(Ordering::Relaxed)
    }

    /// Re-queue all failed durable background jobs.
    pub async fn retry_failed_jobs(&self) -> Result<u64, EngineError> {
        Ok(self.store.retry_failed_jobs().await?)
    }

    /// Drain all currently due durable jobs synchronously (useful for CLI & tests).
    pub async fn drain_jobs(&self) -> Result<usize, EngineError> {
        let this = self.clone();
        let runner = JobRunner::new(
            self.store.clone(),
            self.compute.clone(),
            self.worker_paused.clone(),
            self.events_tx.clone(),
            move |pid| this.resolve_provider(pid),
        );
        runner.drain_due_jobs("desktop-worker-1").await
    }

    /// Spawn the background durable job loop.
    pub fn spawn_worker_loop(&self, shutdown: CancellationToken) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        let runner = JobRunner::new(
            self.store.clone(),
            self.compute.clone(),
            self.worker_paused.clone(),
            self.events_tx.clone(),
            move |pid| this.resolve_provider(pid),
        );
        tokio::spawn(runner.run_loop("desktop-worker-1".to_owned(), shutdown))
    }

    /// Fetch recent durable jobs and queue counts.
    pub async fn job_status(&self, limit: u32) -> Result<(JobCounts, Vec<Job>), EngineError> {
        let counts = self.store.job_counts().await?;
        let recent = self.store.list_recent_jobs(limit).await?;
        Ok((counts, recent))
    }

    /// Decrypt a file's sealed 200px JPEG thumbnail (`files.thumbnail_ref`), if present.
    pub async fn load_decrypted_thumbnail(
        &self,
        file_id: i64,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, EngineError> {
        let details = self.store.get_file_details(file_id).await?;
        let Some(ref sealed) = details.file.thumbnail_ref else {
            return Ok(None);
        };
        let key = self.get_unlocked_key(&details.file.volume_id)?;
        let jpeg = open_thumbnail(key.expose_master_key(), &details.file.volume_id, sealed)?;
        Ok(Some(jpeg))
    }

    /// Open a zero-disk random-access [`AetherSeekableStream`] backed by the 4-chunk RAM
    /// ring, 3-chunk lookahead prefetcher, and encrypted local SSD read-ahead cache.
    pub async fn open_seekable_stream(
        &self,
        file_id: i64,
    ) -> Result<(AetherSeekableStream, File, Option<MediaMetadata>), EngineError> {
        let details = self.store.get_file_details(file_id).await?;
        let vol = self.store.get_volume(&details.file.volume_id).await?;
        let unlocked = self.get_unlocked_key(&vol.id)?;
        let kdf_salt = B64
            .decode(&vol.kdf_salt)
            .map_err(|e| EngineError::InvalidInput(format!("invalid kdf_salt: {e}")))?;

        let mut file = details.file.clone();
        decrypt_file_metadata(&unlocked, &kdf_salt, &vol.id, &mut file);
        let media_meta = file.media_metadata.clone();

        let total_chunks = u32::try_from(details.chunks.len())
            .map_err(|_| EngineError::InvalidInput("chunk count overflows u32".into()))?;
        let crypto_version = details.version.crypto_version;
        let file_dek = match crypto_version {
            CryptoVersion::V3 => {
                let wrapped = details.version.wrapped_dek.as_deref().ok_or_else(|| {
                    EngineError::InvalidInput("v3 file version missing wrapped_dek".into())
                })?;
                Some(unwrap_file_dek(
                    unlocked.expose_master_key(),
                    &vol.id,
                    file.uuid,
                    details.version.version,
                    wrapped,
                )?)
            }
            CryptoVersion::V1 | CryptoVersion::V2 => None,
        };

        let layout = ChunkLayout::new(
            details
                .chunks
                .iter()
                .map(|c| (c.chunk.chunk_index, c.chunk.plain_size)),
        );
        let chunks_by_idx: HashMap<u32, ChunkWithShards> = details
            .chunks
            .into_iter()
            .map(|c| (c.chunk.chunk_index, c))
            .collect();

        let params = ChunkDecryptParams {
            volume_id: vol.id.clone(),
            kdf_salt,
            file_uuid: file.uuid,
            version: details.version.version,
            total_chunks,
            crypto_version,
            vmk: Zeroizing::new(*unlocked.expose_master_key()),
            file_dek,
        };

        let fetcher = Arc::new(EngineChunkFetcher {
            engine: self.clone(),
            chunks_by_idx,
            params,
        });

        let stream = AetherSeekableStream::new(
            file.uuid,
            details.version.version,
            layout,
            fetcher,
            Some(Arc::clone(&self.media_cache)),
        );
        Ok((stream, file, media_meta))
    }

    /// Snapshot encrypted SSD media cache counters.
    pub fn media_cache_stats(&self) -> CacheStats {
        self.media_cache.stats()
    }
}

fn decrypt_file_metadata(
    key: &UnlockedVolumeKey,
    salt: &[u8],
    volume_id: &VolumeId,
    file: &mut File,
) {
    let Some(blob) = &file.encrypted_meta else {
        return;
    };
    let Ok(plain) = open_metadata(key.expose_master_key(), salt, volume_id, blob) else {
        return;
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&plain) else {
        return;
    };
    if let Some(n) = val.get("name").and_then(|v| v.as_str()) {
        file.name = n.to_owned();
    }
    if let Some(m) = val.get("mime_type").and_then(|v| v.as_str()) {
        file.mime_type = m.to_owned();
    }
    if file.media_metadata.is_none() {
        if let Some(mm_val) = val.get("media_metadata") {
            if let Ok(mm) = serde_json::from_value::<MediaMetadata>(mm_val.clone()) {
                file.media_metadata = Some(mm);
            }
        }
    }
}

struct EngineChunkFetcher {
    engine: AetherEngine,
    chunks_by_idx: HashMap<u32, ChunkWithShards>,
    params: ChunkDecryptParams,
}

#[async_trait::async_trait]
impl ChunkFetcher for EngineChunkFetcher {
    async fn fetch_chunk(
        &self,
        chunk_index: u32,
        cancel: CancellationToken,
    ) -> Result<Zeroizing<Vec<u8>>, MediaError> {
        let cw = self
            .chunks_by_idx
            .get(&chunk_index)
            .cloned()
            .ok_or_else(|| MediaError::Stream(format!("unknown chunk index {chunk_index}")))?;
        let engine_c = self.engine.clone();
        fetch_and_decrypt_chunk(
            &self.engine.store,
            &self.engine.compute,
            cw,
            &self.params,
            move |pid| engine_c.resolve_provider(pid),
            cancel,
        )
        .await
        .map_err(|e| match e {
            EngineError::Cancelled => MediaError::Cancelled,
            other => MediaError::Stream(other.to_string()),
        })
    }
}
