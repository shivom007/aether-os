//! Encrypted provider credential storage & health metadata repository.

use aether_domain::{ProviderKind, UserProvider};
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

    /// Delete a linked provider.
    pub async fn delete_provider(&self, id: i64) -> Result<(), StoreError> {
        let res = sqlx::query("DELETE FROM user_providers WHERE id = ?")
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
}
