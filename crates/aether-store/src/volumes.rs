//! Volume repository operations.

use aether_domain::{CryptoVersion, Volume, VolumeId, VolumeKind};
use sqlx::Row;

use crate::{
    now_rfc3339, parse_crypto_version, parse_dt, parse_volume_kind, to_u16, volume_kind_str,
    AetherStore, StoreError,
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
}
