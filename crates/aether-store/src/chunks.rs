//! Chunk & shard allocation, health transitions, backup records, and GC queries.

use aether_domain::{Chunk, JobType, RsCodec, Shard, ShardStatus};
use chrono::{DateTime, Utc};
use sqlx::Row;

use crate::jobs::DeleteShardPayload;
use crate::{
    job_type_str, now_rfc3339, parse_dt, parse_rs_codec, parse_shard_status, rs_codec_str,
    shard_status_str, to_i64, to_u16, to_u32, to_u64, AetherStore, StoreError,
};

/// Input for idempotent chunk + shard allocation.
#[derive(Debug, Clone)]
pub struct AllocateChunkInput {
    /// Owning `FileVersion` row id.
    pub file_version_id: i64,
    /// Zero-based chunk index.
    pub chunk_index: u32,
    /// Configured chunk boundary in bytes.
    pub chunk_size: u64,
    /// Unencrypted byte size of this chunk.
    pub plain_size: u64,
    /// Encrypted payload size before RS padding.
    pub cipher_size: u64,
    /// `K`.
    pub data_shards: u16,
    /// `M`.
    pub parity_shards: u16,
    /// Codec tag (`leopard_simd` or `vandermonde_legacy`).
    pub rs_codec: RsCodec,
    /// Candidate provider ids (`len >= 1`). Round-robined across `0..K+M`.
    pub provider_ids: Vec<i64>,
}

/// Chunk paired with its ordered shard rows.
#[derive(Debug, Clone)]
pub struct ChunkWithShards {
    /// Chunk metadata.
    pub chunk: Chunk,
    /// Ordered shard allocations (`0..K+M`).
    pub shards: Vec<Shard>,
}

pub(crate) fn row_to_chunk(row: &sqlx::sqlite::SqliteRow) -> Result<Chunk, StoreError> {
    let codec_str: String = row.try_get("rs_codec")?;
    Ok(Chunk {
        id: row.try_get("id")?,
        file_version_id: row.try_get("file_version_id")?,
        chunk_index: to_u32(row.try_get("chunk_index")?, "chunk_index")?,
        chunk_size: to_u64(row.try_get("chunk_size")?, "chunk_size")?,
        plain_size: to_u64(row.try_get("plain_size")?, "plain_size")?,
        cipher_size: to_u64(row.try_get("cipher_size")?, "cipher_size")?,
        data_shards: to_u16(row.try_get("data_shards")?, "data_shards")?,
        parity_shards: to_u16(row.try_get("parity_shards")?, "parity_shards")?,
        rs_codec: parse_rs_codec(&codec_str)?,
    })
}

pub(crate) fn row_to_shard(row: &sqlx::sqlite::SqliteRow) -> Result<Shard, StoreError> {
    let status_str: String = row.try_get("status")?;
    let hash_blob: Option<Vec<u8>> = row.try_get("blake3_hash")?;
    let blake3_hash = match hash_blob {
        Some(bytes) => {
            let arr: [u8; 32] = bytes.try_into().map_err(|_| {
                StoreError::CorruptData("shard blake3_hash must be 32 bytes".into())
            })?;
            Some(arr)
        }
        None => None,
    };
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    Ok(Shard {
        id: row.try_get("id")?,
        chunk_id: row.try_get("chunk_id")?,
        shard_index: to_u16(row.try_get("shard_index")?, "shard_index")?,
        provider_id: row.try_get("provider_id")?,
        provider_file_id: row.try_get("provider_file_id")?,
        blake3_hash,
        status: parse_shard_status(&status_str)?,
        created_at: parse_dt(&created_str)?,
        updated_at: parse_dt(&updated_str)?,
    })
}

impl AetherStore {
    /// Idempotently create or reuse a chunk row and allocate any missing/non-healthy shards.
    pub async fn allocate_chunk_and_shards(
        &self,
        input: AllocateChunkInput,
    ) -> Result<ChunkWithShards, StoreError> {
        if input.provider_ids.is_empty() {
            return Err(StoreError::Conflict(
                "at least one storage provider is required to allocate shards".into(),
            ));
        }

        let mut tx = self.pool.begin().await?;
        let chunk_row = sqlx::query(
            "SELECT * FROM chunks WHERE file_version_id = ? AND chunk_index = ?",
        )
        .bind(input.file_version_id)
        .bind(i64::from(input.chunk_index))
        .fetch_optional(&mut *tx)
        .await?;

        let chunk = match chunk_row {
            Some(row) => row_to_chunk(&row)?,
            None => {
                let res = sqlx::query(
                    "INSERT INTO chunks (
                        file_version_id, chunk_index, chunk_size, plain_size,
                        cipher_size, data_shards, parity_shards, rs_codec
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(input.file_version_id)
                .bind(i64::from(input.chunk_index))
                .bind(to_i64(input.chunk_size, "chunk_size")?)
                .bind(to_i64(input.plain_size, "plain_size")?)
                .bind(to_i64(input.cipher_size, "cipher_size")?)
                .bind(i64::from(input.data_shards))
                .bind(i64::from(input.parity_shards))
                .bind(rs_codec_str(input.rs_codec))
                .execute(&mut *tx)
                .await?;
                let id = res.last_insert_rowid();
                let row = sqlx::query("SELECT * FROM chunks WHERE id = ?")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
                row_to_chunk(&row)?
            }
        };

        // Remove non-healthy shards so retries recreate them cleanly.
        sqlx::query("DELETE FROM shards WHERE chunk_id = ? AND status != 'healthy'")
            .bind(chunk.id)
            .execute(&mut *tx)
            .await?;

        let existing_healthy = sqlx::query(
            "SELECT * FROM shards WHERE chunk_id = ? AND status = 'healthy' ORDER BY shard_index ASC",
        )
        .bind(chunk.id)
        .fetch_all(&mut *tx)
        .await?;

        let mut healthy_indices = std::collections::HashSet::new();
        for row in &existing_healthy {
            let idx = to_u16(row.try_get("shard_index")?, "shard_index")?;
            healthy_indices.insert(idx);
        }

        let total = usize::from(chunk.data_shards) + usize::from(chunk.parity_shards);
        let now = now_rfc3339();
        for i in 0..total {
            let idx = u16::try_from(i)
                .map_err(|_| StoreError::CorruptData("shard index overflow".into()))?;
            if healthy_indices.contains(&idx) {
                continue;
            }
            let provider_id = input.provider_ids[i % input.provider_ids.len()];
            sqlx::query(
                "INSERT INTO shards (
                    chunk_id, shard_index, provider_id, provider_file_id,
                    blake3_hash, status, created_at, updated_at
                ) VALUES (?, ?, ?, 'pending', NULL, 'pending', ?, ?)",
            )
            .bind(chunk.id)
            .bind(i64::from(idx))
            .bind(provider_id)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }

        let all_rows =
            sqlx::query("SELECT * FROM shards WHERE chunk_id = ? ORDER BY shard_index ASC")
                .bind(chunk.id)
                .fetch_all(&mut *tx)
                .await?;
        let shards = all_rows
            .iter()
            .map(row_to_shard)
            .collect::<Result<Vec<_>, _>>()?;

        tx.commit().await?;
        Ok(ChunkWithShards { chunk, shards })
    }

    /// Fetch a chunk and all its shards by `chunk_id`.
    pub async fn get_chunk_with_shards(&self, chunk_id: i64) -> Result<ChunkWithShards, StoreError> {
        let crow = sqlx::query("SELECT * FROM chunks WHERE id = ?")
            .bind(chunk_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "chunk",
                id: chunk_id.to_string(),
            })?;
        let chunk = row_to_chunk(&crow)?;
        let srows = sqlx::query("SELECT * FROM shards WHERE chunk_id = ? ORDER BY shard_index ASC")
            .bind(chunk_id)
            .fetch_all(&self.pool)
            .await?;
        let shards = srows
            .iter()
            .map(row_to_shard)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ChunkWithShards { chunk, shards })
    }

    /// Fetch a single shard by id.
    pub async fn get_shard(&self, shard_id: i64) -> Result<Shard, StoreError> {
        let row = sqlx::query("SELECT * FROM shards WHERE id = ?")
            .bind(shard_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "shard",
                id: shard_id.to_string(),
            })?;
        row_to_shard(&row)
    }

    /// Mark a shard healthy with its provider file id and optional BLAKE3 digest.
    pub async fn mark_shard_healthy(
        &self,
        shard_id: i64,
        provider_file_id: String,
        blake3_hash: Option<[u8; 32]>,
    ) -> Result<(), StoreError> {
        let now = now_rfc3339();
        let hash_slice: Option<&[u8]> = blake3_hash.as_ref().map(|h| h.as_slice());
        let res = sqlx::query(
            "UPDATE shards SET provider_file_id = ?, blake3_hash = COALESCE(?, blake3_hash),
             status = 'healthy', updated_at = ? WHERE id = ?",
        )
        .bind(provider_file_id)
        .bind(hash_slice)
        .bind(&now)
        .bind(shard_id)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StoreError::NotFound {
                entity: "shard",
                id: shard_id.to_string(),
            });
        }
        Ok(())
    }

    /// Update a shard's status (`pending`, `healthy`, `missing`, `corrupted`).
    pub async fn mark_shard_status(
        &self,
        shard_id: i64,
        status: ShardStatus,
    ) -> Result<(), StoreError> {
        let now = now_rfc3339();
        sqlx::query("UPDATE shards SET status = ?, updated_at = ? WHERE id = ?")
            .bind(shard_status_str(status))
            .bind(&now)
            .bind(shard_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Record or update a secondary backup copy of a shard.
    pub async fn record_shard_backup(
        &self,
        shard_id: i64,
        provider_id: i64,
        object_key: &str,
    ) -> Result<(), StoreError> {
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO shard_backups (shard_id, provider_id, object_key, created_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(shard_id) DO UPDATE SET provider_id = excluded.provider_id, object_key = excluded.object_key",
        )
        .bind(shard_id)
        .bind(provider_id)
        .bind(object_key)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// List stale `pending` shards created strictly before `cutoff` along with any backup info.
    pub async fn list_stale_pending_shards(
        &self,
        cutoff: DateTime<Utc>,
    ) -> Result<Vec<(Shard, Option<(i64, String)>)>, StoreError> {
        let cutoff_str = cutoff.to_rfc3339();
        let rows = sqlx::query(
            "SELECT s.*, sb.provider_id AS backup_provider_id, sb.object_key AS backup_key
             FROM shards s
             LEFT JOIN shard_backups sb ON sb.shard_id = s.id
             WHERE s.status = 'pending' AND s.created_at < ?",
        )
        .bind(&cutoff_str)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let shard = row_to_shard(row)?;
            let bp: Option<i64> = row.try_get("backup_provider_id")?;
            let bk: Option<String> = row.try_get("backup_key")?;
            let backup = match (bp, bk) {
                (Some(p), Some(k)) => Some((p, k)),
                _ => None,
            };
            out.push((shard, backup));
        }
        Ok(out)
    }

    /// Delete a shard row by id (used by GC).
    pub async fn delete_shard_record(&self, shard_id: i64) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM shards WHERE id = ?")
            .bind(shard_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Atomically replace a chunk's erasure profile and shards (used by storage migration),
    /// enqueuing `DeleteShard` outbox jobs for every previously uploaded shard.
    pub async fn replace_chunk_profile_and_shards(
        &self,
        chunk_id: i64,
        data_shards: u16,
        parity_shards: u16,
        rs_codec: RsCodec,
        new_shards: &[(u16, i64, String, [u8; 32])],
    ) -> Result<usize, StoreError> {
        let mut tx = self.pool.begin().await?;
        let old_rows = sqlx::query(
            "SELECT s.provider_id, s.provider_file_id, s.status,
                    sb.provider_id AS backup_provider_id, sb.object_key AS backup_key
             FROM shards s
             LEFT JOIN shard_backups sb ON sb.shard_id = s.id
             WHERE s.chunk_id = ?",
        )
        .bind(chunk_id)
        .fetch_all(&mut *tx)
        .await?;

        let now = now_rfc3339();
        let mut delete_jobs = 0usize;
        for r in old_rows {
            let status: String = r.try_get("status")?;
            let provider_file_id: String = r.try_get("provider_file_id")?;
            let provider_id: i64 = r.try_get("provider_id")?;
            let backup_provider_id: Option<i64> = r.try_get("backup_provider_id")?;
            let backup_key: Option<String> = r.try_get("backup_key")?;
            if status == shard_status_str(ShardStatus::Pending) && backup_key.is_none() {
                continue;
            }
            if provider_file_id == "pending" && backup_key.is_none() {
                continue;
            }
            let payload = DeleteShardPayload {
                provider_id,
                provider_file_id,
                backup_provider_id,
                backup_object_key: backup_key,
            };
            let payload_json = serde_json::to_string(&payload)?;
            sqlx::query(
                "INSERT INTO jobs (
                    job_type, payload_json, status, attempts, max_attempts,
                    next_run_at, created_at, updated_at
                 ) VALUES (?, ?, 'queued', 0, 10, ?, ?, ?)",
            )
            .bind(job_type_str(JobType::DeleteShard))
            .bind(payload_json)
            .bind(&now)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            delete_jobs += 1;
        }

        sqlx::query("DELETE FROM shards WHERE chunk_id = ?")
            .bind(chunk_id)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "UPDATE chunks SET data_shards = ?, parity_shards = ?, rs_codec = ? WHERE id = ?",
        )
        .bind(i64::from(data_shards))
        .bind(i64::from(parity_shards))
        .bind(rs_codec_str(rs_codec))
        .bind(chunk_id)
        .execute(&mut *tx)
        .await?;

        for (shard_index, provider_id, provider_file_id, hash) in new_shards {
            sqlx::query(
                "INSERT INTO shards (
                    chunk_id, shard_index, provider_id, provider_file_id,
                    blake3_hash, status, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, 'healthy', ?, ?)",
            )
            .bind(chunk_id)
            .bind(i64::from(*shard_index))
            .bind(*provider_id)
            .bind(provider_file_id)
            .bind(hash.as_slice())
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(delete_jobs)
    }
}
