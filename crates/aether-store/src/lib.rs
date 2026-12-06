//! # aether-store
//!
//! Embedded SQLite WAL persistence, encrypted provider credential storage, and
//! transactional durable job outbox for Aether-OS (architecture §9).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod chunks;
mod fs;
mod jobs;
mod providers;
pub mod secrets;
pub mod sync_catalog;
mod volumes;

use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use aether_domain::{
    CryptoVersion, JobStatus, JobType, ProviderKind, RsCodec, ShardStatus, VolumeKind,
};
use chrono::{DateTime, Utc};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use zeroize::Zeroizing;

pub use chunks::{AllocateChunkInput, ChunkWithShards};
pub use fs::{DirectoryListing, FileDetails, RegisterFileInput, RegisterFileResult};
pub use jobs::{DeleteShardPayload, JobCounts, JobPayload};
pub use secrets::{open_provider_config, seal_provider_config, LocalSecretStore, MemorySecretStore};
#[cfg(not(target_os = "android"))]
pub use secrets::OsKeyringStore;
pub use sync_catalog::{
    CatalogMergeStats, CatalogSnapshot, PairedDeviceRecord, PeerConfigRecord, SyncChunkEntry,
    SyncFileEntry, SyncFileVersionEntry, SyncFolderEntry, SyncPairedDeviceEntry,
    SyncRecoveryKitEntry, SyncShardEntry, SyncTombstoneEntry, SyncVolumeEntry,
};
pub use volumes::CreateVolumeInput;

/// Errors returned by `aether-store`.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Underlying SQLx database error.
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// Migration runner error.
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// Requested entity was not found.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Entity type.
        entity: &'static str,
        /// Identifier.
        id: String,
    },
    /// Operation violated a business/integrity constraint (e.g. non-empty delete).
    #[error("conflict: {0}")]
    Conflict(String),
    /// Stored data could not be decoded into domain types.
    #[error("corrupt stored data: {0}")]
    CorruptData(String),
    /// OS Keychain error.
    #[error("keyring error: {0}")]
    Keyring(String),
    /// Local credential encryption/decryption error.
    #[error("crypto error: {0}")]
    Crypto(String),
    /// JSON serialization error.
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Embedded SQLite store holding the catalog, encrypted provider configs, and durable job outbox.
#[derive(Clone)]
pub struct AetherStore {
    pool: SqlitePool,
    wrapping_key: Arc<Zeroizing<[u8; 32]>>,
    secrets: Arc<dyn LocalSecretStore>,
}

impl AetherStore {
    /// Open (or create) an on-disk SQLite database in WAL mode and run migrations.
    pub async fn open(
        db_path: &Path,
        secrets: Arc<dyn LocalSecretStore>,
    ) -> Result<Self, StoreError> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| StoreError::CorruptData(format!("create db dir failed: {e}")))?;
            }
        }
        let wrapping_key = Arc::new(secrets.get_or_create_wrapping_key()?);
        let opts = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self {
            pool,
            wrapping_key,
            secrets,
        })
    }

    /// Open an isolated in-memory SQLite database (single connection so schema & data persist).
    pub async fn open_in_memory(secrets: Arc<dyn LocalSecretStore>) -> Result<Self, StoreError> {
        let wrapping_key = Arc::new(secrets.get_or_create_wrapping_key()?);
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self {
            pool,
            wrapping_key,
            secrets,
        })
    }

    /// Borrow the underlying SQLite pool.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Borrow the OS keychain / secret store handle.
    pub fn secrets(&self) -> &Arc<dyn LocalSecretStore> {
        &self.secrets
    }

    /// Borrow the 32-byte local wrapping key.
    pub(crate) fn wrapping_key(&self) -> &[u8; 32] {
        self.wrapping_key.as_ref()
    }
}

pub(crate) fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

pub(crate) fn parse_dt(s: &str) -> Result<DateTime<Utc>, StoreError> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| StoreError::CorruptData(format!("invalid timestamp {s:?}: {e}")))
}

pub(crate) fn to_i64(val: u64, field: &'static str) -> Result<i64, StoreError> {
    i64::try_from(val).map_err(|_| StoreError::CorruptData(format!("{field} overflows i64")))
}

pub(crate) fn to_u64(val: i64, field: &'static str) -> Result<u64, StoreError> {
    u64::try_from(val).map_err(|_| StoreError::CorruptData(format!("{field} negative: {val}")))
}

pub(crate) fn to_u32(val: i64, field: &'static str) -> Result<u32, StoreError> {
    u32::try_from(val).map_err(|_| StoreError::CorruptData(format!("{field} out of u32: {val}")))
}

pub(crate) fn to_u16(val: i64, field: &'static str) -> Result<u16, StoreError> {
    u16::try_from(val).map_err(|_| StoreError::CorruptData(format!("{field} out of u16: {val}")))
}

pub(crate) fn parse_crypto_version(val: i64) -> Result<CryptoVersion, StoreError> {
    let byte = u8::try_from(val)
        .map_err(|_| StoreError::CorruptData(format!("invalid crypto_version {val}")))?;
    CryptoVersion::try_from(byte)
        .map_err(|e| StoreError::CorruptData(format!("invalid crypto_version {val}: {e}")))
}

pub(crate) fn parse_volume_kind(s: &str) -> Result<VolumeKind, StoreError> {
    match s {
        "standard" => Ok(VolumeKind::Standard),
        "enterprise" => Ok(VolumeKind::Enterprise),
        other => Err(StoreError::CorruptData(format!("unknown volume_type {other:?}"))),
    }
}

pub(crate) fn volume_kind_str(kind: VolumeKind) -> &'static str {
    match kind {
        VolumeKind::Standard => "standard",
        VolumeKind::Enterprise => "enterprise",
    }
}

pub(crate) fn parse_rs_codec(s: &str) -> Result<RsCodec, StoreError> {
    match s {
        "vandermonde_legacy" => Ok(RsCodec::VandermondeLegacy),
        "leopard_simd" => Ok(RsCodec::LeopardSimd),
        other => Err(StoreError::CorruptData(format!("unknown rs_codec {other:?}"))),
    }
}

pub(crate) fn rs_codec_str(codec: RsCodec) -> &'static str {
    match codec {
        RsCodec::VandermondeLegacy => "vandermonde_legacy",
        RsCodec::LeopardSimd => "leopard_simd",
    }
}

pub(crate) fn parse_shard_status(s: &str) -> Result<ShardStatus, StoreError> {
    match s {
        "pending" => Ok(ShardStatus::Pending),
        "healthy" => Ok(ShardStatus::Healthy),
        "missing" => Ok(ShardStatus::Missing),
        "corrupted" => Ok(ShardStatus::Corrupted),
        other => Err(StoreError::CorruptData(format!("unknown shard status {other:?}"))),
    }
}

pub(crate) fn shard_status_str(status: ShardStatus) -> &'static str {
    match status {
        ShardStatus::Pending => "pending",
        ShardStatus::Healthy => "healthy",
        ShardStatus::Missing => "missing",
        ShardStatus::Corrupted => "corrupted",
    }
}

pub(crate) fn parse_provider_kind(s: &str) -> Result<ProviderKind, StoreError> {
    match s {
        "s3" => Ok(ProviderKind::S3),
        "r2" => Ok(ProviderKind::R2),
        "b2" => Ok(ProviderKind::B2),
        "gdrive" => Ok(ProviderKind::Gdrive),
        "dropbox" => Ok(ProviderKind::Dropbox),
        "azure" => Ok(ProviderKind::Azure),
        "local" => Ok(ProviderKind::Local),
        "peer" => Ok(ProviderKind::Peer),
        other => Err(StoreError::CorruptData(format!("unknown provider_kind {other:?}"))),
    }
}

pub(crate) fn provider_kind_str(kind: ProviderKind) -> &'static str {
    match kind {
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

pub(crate) fn parse_job_type(s: &str) -> Result<JobType, StoreError> {
    match s {
        "delete_shard" => Ok(JobType::DeleteShard),
        "backup_shard" => Ok(JobType::BackupShard),
        "scrub_chunk" => Ok(JobType::ScrubChunk),
        "gc_sweep" => Ok(JobType::GcSweep),
        other => Err(StoreError::CorruptData(format!("unknown job_type {other:?}"))),
    }
}

pub(crate) fn job_type_str(jt: JobType) -> &'static str {
    match jt {
        JobType::DeleteShard => "delete_shard",
        JobType::BackupShard => "backup_shard",
        JobType::ScrubChunk => "scrub_chunk",
        JobType::GcSweep => "gc_sweep",
    }
}

pub(crate) fn parse_job_status(s: &str) -> Result<JobStatus, StoreError> {
    match s {
        "queued" => Ok(JobStatus::Queued),
        "running" => Ok(JobStatus::Running),
        "completed" => Ok(JobStatus::Completed),
        "failed" => Ok(JobStatus::Failed),
        "paused" => Ok(JobStatus::Paused),
        other => Err(StoreError::CorruptData(format!("unknown job status {other:?}"))),
    }
}

pub(crate) fn job_status_str(js: JobStatus) -> &'static str {
    match js {
        JobStatus::Queued => "queued",
        JobStatus::Running => "running",
        JobStatus::Completed => "completed",
        JobStatus::Failed => "failed",
        JobStatus::Paused => "paused",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_domain::{FileUuid, VolumeId};
    use tempfile::TempDir;

    fn test_secrets() -> Arc<dyn LocalSecretStore> {
        Arc::new(MemorySecretStore::from_bytes([0x33u8; 32]))
    }

    #[tokio::test]
    async fn wal_mode_and_migrations_succeed_on_disk() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("aether.db");
        let store = AetherStore::open(&db_path, test_secrets()).await.unwrap();

        let mode: String = sqlx::query_scalar("PRAGMA journal_mode;")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
    }

    #[tokio::test]
    async fn volume_non_empty_delete_guard_and_resumable_profile_agnostic() {
        let store = AetherStore::open_in_memory(test_secrets()).await.unwrap();
        let prov = store
            .create_provider(ProviderKind::Local, "Local-1", br#"{"root":"/tmp"}"#)
            .await
            .unwrap();

        let vol = store
            .create_volume(CreateVolumeInput {
                id: VolumeId::new(),
                name: "Enterprise Vault".into(),
                description: "1+0 vault".into(),
                master_key_fingerprint: "fp".into(),
                kdf_salt: "c2FsdA==".into(),
                crypto_version: CryptoVersion::V3,
                volume_kind: VolumeKind::Enterprise,
                target_provider_id: Some(prov.id),
                default_data_shards: 1,
                default_parity_shards: 0,
                encrypted_meta: None,
            })
            .await
            .unwrap();

        let reg = store
            .register_file(RegisterFileInput {
                uuid: FileUuid::new(),
                volume_id: vol.id.clone(),
                folder_id: None,
                name: "movie.mkv".into(),
                size_bytes: 1024,
                mime_type: "video/matroska".into(),
                thumbnail_ref: None,
                fingerprint: Some("fp-enterprise-1".into()),
                media_metadata: None,
                encrypted_meta: None,
                crypto_version: CryptoVersion::V3,
                wrapped_dek: Some(vec![1; 60]),
            })
            .await
            .unwrap();
        assert!(!reg.resumed);

        // Allocate 1+0 chunk and mark its single shard healthy.
        let alloc = store
            .allocate_chunk_and_shards(AllocateChunkInput {
                file_version_id: reg.version.id,
                chunk_index: 0,
                chunk_size: 1024,
                plain_size: 1024,
                cipher_size: 1040,
                data_shards: 1,
                parity_shards: 0,
                rs_codec: RsCodec::LeopardSimd,
                provider_ids: vec![prov.id],
            })
            .await
            .unwrap();
        assert_eq!(alloc.shards.len(), 1);
        store
            .mark_shard_healthy(alloc.shards[0].id, "local_1".into(), Some([0xAA; 32]))
            .await
            .unwrap();

        // Resuming the same fingerprint on a 1+0 vault MUST recognize chunk 0 as completed!
        let resumed = store
            .register_file(RegisterFileInput {
                uuid: FileUuid::new(),
                volume_id: vol.id.clone(),
                folder_id: None,
                name: "movie.mkv".into(),
                size_bytes: 1024,
                mime_type: "video/matroska".into(),
                thumbnail_ref: None,
                fingerprint: Some("fp-enterprise-1".into()),
                media_metadata: None,
                encrypted_meta: None,
                crypto_version: CryptoVersion::V3,
                wrapped_dek: Some(vec![1; 60]),
            })
            .await
            .unwrap();
        assert!(resumed.resumed);
        assert_eq!(resumed.completed_chunks, vec![0]);

        // Deleting non-empty volume fails.
        assert!(matches!(
            store.delete_volume(&vol.id).await,
            Err(StoreError::Conflict(_))
        ));

        // Transactional file deletion removes file AND enqueues DeleteShard job atomically.
        let jobs_queued = store.delete_file_transactional(reg.file.id).await.unwrap();
        assert_eq!(jobs_queued, 1);
        assert!(store.get_file_details(reg.file.id).await.is_err());
        let counts = store.job_counts().await.unwrap();
        assert_eq!(counts.queued, 1);

        // Now volume is empty and can be deleted.
        store.delete_volume(&vol.id).await.unwrap();
    }
}
