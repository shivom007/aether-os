//! Encrypted provider credential storage & health metadata repository.

use aether_domain::{ProviderKind, UserProvider, VolumeId};
use sqlx::Row;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::secrets::{open_provider_config, seal_provider_config};
use crate::{
    now_rfc3339, parse_dt, parse_provider_kind, provider_kind_str, to_u32, AetherStore, StoreError,
};

fn row_to_provider(row: &sqlx::sqlite::SqliteRow) -> Result<UserProvider, StoreError> {
    let kind_str: String = row.try_get("provider_kind")?;
    let latency: Option<i64> = row.try_get("ewma_latency_ms")?;
    let ewma_latency_ms = match latency {
        Some(v) => Some(to_u32(v, "ewma_latency_ms")?),
        None => None,
    };
    let last_checked_str: Option<String> = row.try_get("last_checked_at")?;
    let last_checked_at = match last_checked_str {
        Some(s) => Some(parse_dt(&s)?),
        None => None,
    };
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    Ok(UserProvider {
        id: row.try_get("id")?,
        provider_kind: parse_provider_kind(&kind_str)?,
        display_name: row.try_get("display_name")?,
        encrypted_config: row.try_get("encrypted_config")?,
        status: row.try_get("status")?,
        ewma_latency_ms,
        last_checked_at,
        created_at: parse_dt(&created_str)?,
        updated_at: parse_dt(&updated_str)?,
    })
}

impl AetherStore {
    /// Encrypt and persist a new linked storage provider.
    pub async fn create_provider(
        &self,
        kind: ProviderKind,
        display_name: &str,
        config_json: &[u8],
    ) -> Result<UserProvider, StoreError> {
        let sealed = seal_provider_config(self.wrapping_key(), config_json)?;
        let now = now_rfc3339();
        let sync_key = Uuid::new_v4().to_string();
        let res = sqlx::query(
            "INSERT INTO user_providers (
                provider_kind, display_name, encrypted_config, status,
                ewma_latency_ms, last_checked_at, created_at, updated_at, sync_key
            ) VALUES (?, ?, ?, 'unknown', NULL, NULL, ?, ?, ?)",
        )
        .bind(provider_kind_str(kind))
        .bind(display_name)
        .bind(sealed)
        .bind(&now)
        .bind(&now)
        .bind(&sync_key)
        .execute(&self.pool)
        .await?;

        let id = res.last_insert_rowid();
        self.get_provider(id).await
    }

    /// Fetch provider metadata (with sealed config blob).
    pub async fn get_provider(&self, id: i64) -> Result<UserProvider, StoreError> {
        let row = sqlx::query("SELECT * FROM user_providers WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "provider",
                id: id.to_string(),
            })?;
        row_to_provider(&row)
    }

    /// Fetch and decrypt a provider's configuration JSON.
    pub async fn get_provider_with_config(
        &self,
        id: i64,
    ) -> Result<(UserProvider, Zeroizing<Vec<u8>>), StoreError> {
        let provider = self.get_provider(id).await?;
        let plain = open_provider_config(self.wrapping_key(), &provider.encrypted_config)?;
        Ok((provider, plain))
    }

    /// List all linked providers.
    pub async fn list_providers(&self) -> Result<Vec<UserProvider>, StoreError> {
        let rows = sqlx::query("SELECT * FROM user_providers ORDER BY id ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_provider).collect()
    }

    /// Re-encrypt and update a provider's configuration JSON (e.g. after OAuth token refresh).
    pub async fn update_provider_config(
        &self,
        id: i64,
        config_json: &[u8],
    ) -> Result<(), StoreError> {
        let sealed = seal_provider_config(self.wrapping_key(), config_json)?;
        let now = now_rfc3339();
        let res = sqlx::query(
            "UPDATE user_providers SET encrypted_config = ?, updated_at = ? WHERE id = ?",
        )
        .bind(sealed)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StoreError::NotFound {
                entity: "provider",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    /// Update health status and EWMA latency for a provider.
    pub async fn update_provider_health(
        &self,
        id: i64,
        status: &str,
        ewma_latency_ms: u32,
    ) -> Result<(), StoreError> {
        let now = now_rfc3339();
        sqlx::query(
            "UPDATE user_providers SET status = ?, ewma_latency_ms = ?, last_checked_at = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(status)
        .bind(i64::from(ewma_latency_ms))
        .bind(&now)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Unlink a provider cleanly inside a transaction:
    /// - Removes any corresponding vaults (`volumes.target_provider_id == id`) and their local
    ///   catalog entries (`files`, `folders`, `file_versions`, `chunks`, `shards`, `recovery_kits`,
    ///   `offline_pins`) **without** emitting `sync_tombstones` or deleting remote blobs.
    /// - Removes any remaining `shards` / `shard_backups` rows referencing `provider_id = id`
    ///   (preserving multi-cloud `Standard` vaults whose `target_provider_id` is `NULL`).
    /// - Deletes the `user_providers` row and returns the removed `VolumeId`s.
    pub async fn delete_provider(&self, id: i64) -> Result<Vec<VolumeId>, StoreError> {
        let mut tx = self.pool.begin().await?;
        let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM user_providers WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(StoreError::NotFound {
                entity: "provider",
                id: id.to_string(),
            });
        }

        let vol_rows: Vec<String> =
            sqlx::query_scalar("SELECT id FROM volumes WHERE target_provider_id = ?")
                .bind(id)
                .fetch_all(&mut *tx)
                .await?;
        let mut removed_volumes = Vec::with_capacity(vol_rows.len());
        for vid_str in vol_rows {
            let vid: VolumeId = vid_str
                .parse()
                .map_err(|e| StoreError::CorruptData(format!("invalid volume id {vid_str:?}: {e}")))?;
            // Cascade file_versions -> chunks -> shards -> shard_backups and offline_pins cleanly.
            sqlx::query("DELETE FROM files WHERE volume_id = ?")
                .bind(vid.as_str())
                .execute(&mut *tx)
                .await?;
            // Break self-referential folder hierarchy before deleting folders of the volume.
            sqlx::query("UPDATE folders SET parent_id = NULL WHERE volume_id = ?")
                .bind(vid.as_str())
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM folders WHERE volume_id = ?")
                .bind(vid.as_str())
                .execute(&mut *tx)
                .await?;
            // Delete local volume row without writing a sync tombstone so remote storage & re-sync stay intact.
            sqlx::query("DELETE FROM volumes WHERE id = ?")
                .bind(vid.as_str())
                .execute(&mut *tx)
                .await?;
            removed_volumes.push(vid);
        }

        sqlx::query(
            "DELETE FROM shard_backups
             WHERE provider_id = ?
                OR shard_id IN (SELECT id FROM shards WHERE provider_id = ?)",
        )
        .bind(id)
        .bind(id)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM shards WHERE provider_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;

        let res = sqlx::query("DELETE FROM user_providers WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StoreError::NotFound {
                entity: "provider",
                id: id.to_string(),
            });
        }
        tx.commit().await?;
        Ok(removed_volumes)
    }
}
