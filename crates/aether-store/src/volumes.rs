//! Volume repository operations.

use std::collections::BTreeMap;

use aether_domain::{
    CryptoVersion, ShardStatus, Volume, VolumeHealthSummary, VolumeId, VolumeKind,
    VolumeProviderUsage,
};
use sqlx::Row;

use crate::{
    now_rfc3339, parse_crypto_version, parse_dt, parse_provider_kind, parse_shard_status,
    parse_volume_kind, to_u16, to_u32, volume_kind_str, AetherStore, StoreError,
};

/// Input parameters for creating a new volume.
#[derive(Debug, Clone)]
pub struct CreateVolumeInput {
    /// Volume identifier (UUIDv4 for new volumes, or legacy string).
    pub id: VolumeId,
    /// Human-readable name.
    pub name: String,
    /// Optional description.
    pub description: String,
    /// Base64 SHA-256 of the Volume Master Key.
    pub master_key_fingerprint: String,
    /// Base64 KDF salt.
    pub kdf_salt: String,
    /// Crypto engine version (default [`CryptoVersion::V3`]).
    pub crypto_version: CryptoVersion,
    /// Standard `K+M` vs Enterprise `1+0`.
    pub volume_kind: VolumeKind,
    /// Required when `volume_kind == VolumeKind::Enterprise`.
    pub target_provider_id: Option<i64>,
    /// Data shards per chunk (`K`).
    pub default_data_shards: u16,
    /// Parity shards per chunk (`M`).
    pub default_parity_shards: u16,
    /// Optional v3 sealed metadata blob.
    pub encrypted_meta: Option<Vec<u8>>,
}

fn row_to_volume(row: &sqlx::sqlite::SqliteRow) -> Result<Volume, StoreError> {
    let id_str: String = row.try_get("id")?;
    let id: VolumeId = id_str
        .parse()
        .map_err(|e| StoreError::CorruptData(format!("invalid volume id {id_str:?}: {e}")))?;
    let crypto_version = parse_crypto_version(row.try_get("crypto_version")?)?;
    let volume_type: String = row.try_get("volume_type")?;
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    Ok(Volume {
        id,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        master_key_fingerprint: row.try_get("master_key_fingerprint")?,
        kdf_salt: row.try_get("kdf_salt")?,
        crypto_version,
        volume_kind: parse_volume_kind(&volume_type)?,
        target_provider_id: row.try_get("target_provider_id")?,
        default_data_shards: to_u16(row.try_get("default_data_shards")?, "default_data_shards")?,
        default_parity_shards: to_u16(
            row.try_get("default_parity_shards")?,
            "default_parity_shards",
        )?,
        encrypted_meta: row.try_get("encrypted_meta")?,
        created_at: parse_dt(&created_str)?,
        updated_at: parse_dt(&updated_str)?,
    })
}

impl AetherStore {
    /// Persist a new volume row.
    pub async fn create_volume(&self, input: CreateVolumeInput) -> Result<Volume, StoreError> {
        if input.volume_kind == VolumeKind::Enterprise && input.target_provider_id.is_none() {
            return Err(StoreError::Conflict(
                "enterprise volume requires target_provider_id".into(),
            ));
        }
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO volumes (
                id, name, description, master_key_fingerprint, kdf_salt,
                crypto_version, volume_type, target_provider_id,
                default_data_shards, default_parity_shards, encrypted_meta,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(input.id.as_str())
        .bind(&input.name)
        .bind(&input.description)
        .bind(&input.master_key_fingerprint)
        .bind(&input.kdf_salt)
        .bind(i64::from(u8::from(input.crypto_version)))
        .bind(volume_kind_str(input.volume_kind))
        .bind(input.target_provider_id)
        .bind(i64::from(input.default_data_shards))
        .bind(i64::from(input.default_parity_shards))
        .bind(&input.encrypted_meta)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        self.get_volume(&input.id).await
    }

    /// Fetch a volume by id.
    pub async fn get_volume(&self, id: &VolumeId) -> Result<Volume, StoreError> {
        let row = sqlx::query("SELECT * FROM volumes WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "volume",
                id: id.to_string(),
            })?;
        row_to_volume(&row)
    }

    /// List all volumes ordered by creation time.
    pub async fn list_volumes(&self) -> Result<Vec<Volume>, StoreError> {
        let rows = sqlx::query("SELECT * FROM volumes ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_volume).collect()
    }

    /// Update a volume's name and/or description.
    pub async fn update_volume(
        &self,
        id: &VolumeId,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<Volume, StoreError> {
        let existing = self.get_volume(id).await?;
        let new_name = name.unwrap_or(&existing.name);
        let new_desc = description.unwrap_or(&existing.description);
        let now = now_rfc3339();
        sqlx::query("UPDATE volumes SET name = ?, description = ?, updated_at = ? WHERE id = ?")
            .bind(new_name)
            .bind(new_desc)
            .bind(&now)
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        self.get_volume(id).await
    }

    /// Delete an empty volume. Rejects non-empty volumes with [`StoreError::Conflict`].
    pub async fn delete_volume(&self, id: &VolumeId) -> Result<(), StoreError> {
        let _ = self.get_volume(id).await?;
        let file_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE volume_id = ?")
                .bind(id.as_str())
                .fetch_one(&self.pool)
                .await?;
        let folder_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM folders WHERE volume_id = ?")
                .bind(id.as_str())
                .fetch_one(&self.pool)
                .await?;
        if file_count > 0 || folder_count > 0 {
            return Err(StoreError::Conflict("volume is not empty".into()));
        }
        let now = now_rfc3339();
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM volumes WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO sync_tombstones (entity_type, entity_uuid, deleted_at)
             VALUES ('volume', ?, ?)
             ON CONFLICT(entity_type, entity_uuid) DO UPDATE SET deleted_at = excluded.deleted_at",
        )
        .bind(id.as_str())
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Update a volume's storage topology (`standard`/`enterprise`, target provider, `K`, `M`).
    pub async fn update_volume_storage_profile(
        &self,
        id: &VolumeId,
        kind: VolumeKind,
        target_provider_id: Option<i64>,
        data_shards: u16,
        parity_shards: u16,
    ) -> Result<Volume, StoreError> {
        if kind == VolumeKind::Enterprise && target_provider_id.is_none() {
            return Err(StoreError::Conflict(
                "enterprise volume requires target_provider_id".into(),
            ));
        }
        let now = now_rfc3339();
        sqlx::query(
            "UPDATE volumes
             SET volume_type = ?, target_provider_id = ?, default_data_shards = ?,
                 default_parity_shards = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(volume_kind_str(kind))
        .bind(target_provider_id)
        .bind(i64::from(data_shards))
        .bind(i64::from(parity_shards))
        .bind(&now)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        self.get_volume(id).await
    }

    /// Aggregate chunk & shard redundancy health counts and per-provider usage for `volume_id`.
    pub async fn get_volume_health(
        &self,
        volume_id: &VolumeId,
    ) -> Result<VolumeHealthSummary, StoreError> {
        let chunk_rows = sqlx::query(
            "SELECT c.id AS chunk_id,
                    c.data_shards,
                    s.status,
                    s.provider_id,
                    up.display_name AS provider_name,
                    up.provider_kind AS provider_kind,
                    up.status AS provider_status,
                    up.ewma_latency_ms AS provider_latency_ms
             FROM chunks c
             JOIN file_versions fv ON fv.id = c.file_version_id
             JOIN files f ON f.id = fv.file_id
             LEFT JOIN shards s ON s.chunk_id = c.id
             LEFT JOIN user_providers up ON up.id = s.provider_id
             WHERE f.volume_id = ?
             ORDER BY c.id ASC",
        )
        .bind(volume_id.as_str())
        .fetch_all(&self.pool)
        .await?;

        let mut summary = VolumeHealthSummary::default();
        let mut by_provider: BTreeMap<i64, VolumeProviderUsage> = BTreeMap::new();
        let mut current_chunk_id: Option<i64> = None;
        let mut current_k: usize = 0;
        let mut current_healthy: usize = 0;

        for row in chunk_rows {
            let chunk_id: i64 = row.try_get("chunk_id")?;
            let k = usize::from(to_u16(row.try_get("data_shards")?, "data_shards")?);
            if current_chunk_id != Some(chunk_id) {
                if current_chunk_id.is_some() && current_healthy < current_k {
                    summary.at_risk_chunks += 1;
                }
                summary.total_chunks += 1;
                current_chunk_id = Some(chunk_id);
                current_k = k;
                current_healthy = 0;
            }
            if let Ok(Some(status_str)) = row.try_get::<Option<String>, _>("status") {
                summary.total_shards += 1;
                let parsed_status = parse_shard_status(&status_str)?;
                match parsed_status {
                    ShardStatus::Healthy => {
                        summary.healthy_shards += 1;
                        current_healthy += 1;
                    }
                    ShardStatus::Missing => summary.missing_shards += 1,
                    ShardStatus::Corrupted => summary.corrupted_shards += 1,
                    ShardStatus::Pending => summary.pending_shards += 1,
                }
                if let Ok(Some(provider_id)) = row.try_get::<Option<i64>, _>("provider_id") {
                    let entry = by_provider.entry(provider_id).or_insert_with(|| {
                        let name_opt: Option<String> =
                            row.try_get("provider_name").ok().flatten();
                        let display_name = name_opt
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| format!("Provider #{provider_id}"));
                        let kind_str: Option<String> =
                            row.try_get("provider_kind").ok().flatten();
                        let provider_kind = kind_str.and_then(|s| parse_provider_kind(&s).ok());
                        let provider_status: String = row
                            .try_get::<Option<String>, _>("provider_status")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "unknown".to_owned());
                        let latency_ms = row
                            .try_get::<Option<i64>, _>("provider_latency_ms")
                            .ok()
                            .flatten()
                            .and_then(|v| to_u32(v, "ewma_latency_ms").ok());
                        VolumeProviderUsage {
                            provider_id,
                            display_name,
                            provider_kind,
                            provider_status,
                            latency_ms,
                            total_shards: 0,
                            healthy_shards: 0,
                            missing_shards: 0,
                            corrupted_shards: 0,
                            pending_shards: 0,
                        }
                    });
                    entry.total_shards += 1;
                    match parsed_status {
                        ShardStatus::Healthy => entry.healthy_shards += 1,
                        ShardStatus::Missing => entry.missing_shards += 1,
                        ShardStatus::Corrupted => entry.corrupted_shards += 1,
                        ShardStatus::Pending => entry.pending_shards += 1,
                    }
                }
            }
        }
        if current_chunk_id.is_some() && current_healthy < current_k {
            summary.at_risk_chunks += 1;
        }
        let mut providers: Vec<VolumeProviderUsage> = by_provider.into_values().collect();
        providers.sort_by(|a, b| {
            b.total_shards
                .cmp(&a.total_shards)
                .then_with(|| a.provider_id.cmp(&b.provider_id))
        });
        summary.providers = providers;
        Ok(summary)
    }

    /// Persist (or replace) a wrapped recovery kit blob for `volume_id`.
    pub async fn upsert_recovery_kit(
        &self,
        volume_id: &VolumeId,
        wrapped_vmk: &[u8],
        salt: &[u8],
    ) -> Result<(), StoreError> {
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO recovery_kits (volume_id, wrapped_vmk, salt, created_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(volume_id) DO UPDATE SET
                 wrapped_vmk = excluded.wrapped_vmk,
                 salt = excluded.salt,
                 created_at = excluded.created_at",
        )
        .bind(volume_id.as_str())
        .bind(wrapped_vmk)
        .bind(salt)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetch the stored recovery kit `(wrapped_vmk, salt, created_at)` for `volume_id`, if any.
    pub async fn get_recovery_kit(
        &self,
        volume_id: &VolumeId,
    ) -> Result<Option<(Vec<u8>, Vec<u8>, String)>, StoreError> {
        let row = sqlx::query(
            "SELECT wrapped_vmk, salt, created_at FROM recovery_kits WHERE volume_id = ?",
        )
        .bind(volume_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(r) => Ok(Some((
                r.try_get("wrapped_vmk")?,
                r.try_get("salt")?,
                r.try_get("created_at")?,
            ))),
            None => Ok(None),
        }
    }
}
