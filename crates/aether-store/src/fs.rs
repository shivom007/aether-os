//! Folder & file catalog operations including transactional outbox deletion.

use aether_domain::{
    CryptoVersion, File, FileUuid, FileVersion, Folder, JobType, MediaMetadata, ShardStatus,
    VolumeId,
};
use sqlx::Row;
use uuid::Uuid;

use crate::chunks::{row_to_chunk, row_to_shard, ChunkWithShards};
use crate::jobs::DeleteShardPayload;
use crate::{
    job_type_str, now_rfc3339, parse_crypto_version, parse_dt, shard_status_str, to_i64, to_u32,
    to_u64, AetherStore, StoreError,
};

/// Result of listing a folder (or volume root when `parent_id` is `None`).
#[derive(Debug, Clone)]
pub struct DirectoryListing {
    /// Child folders.
    pub folders: Vec<Folder>,
    /// Child files.
    pub files: Vec<File>,
}

/// Input parameters for registering a new (or resuming an existing) file upload.
#[derive(Debug, Clone)]
pub struct RegisterFileInput {
    /// Stable file UUID.
    pub uuid: FileUuid,
    /// Owning volume.
    pub volume_id: VolumeId,
    /// Parent folder (`None` = root).
    pub folder_id: Option<i64>,
    /// Display name (or opaque placeholder for v3).
    pub name: String,
    /// Total plaintext byte size.
    pub size_bytes: u64,
    /// MIME type.
    pub mime_type: String,
    /// Optional thumbnail reference or inline sealed string.
    pub thumbnail_ref: Option<String>,
    /// Resumable upload fingerprint.
    pub fingerprint: Option<String>,
    /// Optional `MediaMetadata` v1.
    pub media_metadata: Option<MediaMetadata>,
    /// Optional v3 sealed metadata blob.
    pub encrypted_meta: Option<Vec<u8>>,
    /// Crypto engine version for the initial `FileVersion`.
    pub crypto_version: CryptoVersion,
    /// v3 wrapped `FileDEK` for the initial `FileVersion`.
    pub wrapped_dek: Option<Vec<u8>>,
}

/// Result returned by [`AetherStore::register_file`].
#[derive(Debug, Clone)]
pub struct RegisterFileResult {
    /// File record.
    pub file: File,
    /// Active version record.
    pub version: FileVersion,
    /// Chunk indices whose `healthy_shards == data_shards + parity_shards`.
    pub completed_chunks: Vec<u32>,
    /// Whether an existing upload was matched by fingerprint.
    pub resumed: bool,
}

/// Complete file tree details (file + latest version + chunks with shards).
#[derive(Debug, Clone)]
pub struct FileDetails {
    /// File record.
    pub file: File,
    /// Latest version record.
    pub version: FileVersion,
    /// Ordered chunks with their shard allocations.
    pub chunks: Vec<ChunkWithShards>,
}

fn row_to_folder(row: &sqlx::sqlite::SqliteRow) -> Result<Folder, StoreError> {
    let uuid_str: String = row.try_get("uuid")?;
    let uuid = Uuid::parse_str(&uuid_str)
        .map_err(|e| StoreError::CorruptData(format!("invalid folder uuid {uuid_str:?}: {e}")))?;
    let vol_str: String = row.try_get("volume_id")?;
    let volume_id: VolumeId = vol_str
        .parse()
        .map_err(|e| StoreError::CorruptData(format!("invalid volume id {vol_str:?}: {e}")))?;
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    Ok(Folder {
        id: row.try_get("id")?,
        uuid,
        volume_id,
        parent_id: row.try_get("parent_id")?,
        name: row.try_get("name")?,
        encrypted_meta: row.try_get("encrypted_meta")?,
        created_at: parse_dt(&created_str)?,
        updated_at: parse_dt(&updated_str)?,
    })
}

fn row_to_file(row: &sqlx::sqlite::SqliteRow) -> Result<File, StoreError> {
    let uuid_str: String = row.try_get("uuid")?;
    let uuid = Uuid::parse_str(&uuid_str)
        .map_err(|e| StoreError::CorruptData(format!("invalid file uuid {uuid_str:?}: {e}")))?;
    let vol_str: String = row.try_get("volume_id")?;
    let volume_id: VolumeId = vol_str
        .parse()
        .map_err(|e| StoreError::CorruptData(format!("invalid volume id {vol_str:?}: {e}")))?;
    let media_raw: Option<String> = row.try_get("media_metadata")?;
    let media_metadata = match media_raw {
        Some(raw) if !raw.is_empty() => Some(serde_json::from_str(&raw)?),
        _ => None,
    };
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    Ok(File {
        id: row.try_get("id")?,
        uuid: FileUuid(uuid),
        volume_id,
        folder_id: row.try_get("folder_id")?,
        name: row.try_get("name")?,
        size_bytes: to_u64(row.try_get("size_bytes")?, "size_bytes")?,
        mime_type: row.try_get("mime_type")?,
        thumbnail_ref: row.try_get("thumbnail_ref")?,
        fingerprint: row.try_get("fingerprint")?,
        media_metadata,
        encrypted_meta: row.try_get("encrypted_meta")?,
        conflict_label: row.try_get("conflict_label").ok().flatten(),
        created_at: parse_dt(&created_str)?,
        updated_at: parse_dt(&updated_str)?,
    })
}

fn row_to_file_version(row: &sqlx::sqlite::SqliteRow) -> Result<FileVersion, StoreError> {
    let created_str: String = row.try_get("created_at")?;
    Ok(FileVersion {
        id: row.try_get("id")?,
        file_id: row.try_get("file_id")?,
        version: to_u32(row.try_get("version")?, "version")?,
        size_bytes: to_u64(row.try_get("size_bytes")?, "size_bytes")?,
        crypto_version: parse_crypto_version(row.try_get("crypto_version")?)?,
        wrapped_dek: row.try_get("wrapped_dek")?,
        created_at: parse_dt(&created_str)?,
    })
}

impl AetherStore {
    /// Create a folder inside a volume.
    pub async fn create_folder(
        &self,
        volume_id: &VolumeId,
        parent_id: Option<i64>,
        name: &str,
        encrypted_meta: Option<&[u8]>,
    ) -> Result<Folder, StoreError> {
        let _ = self.get_volume(volume_id).await?;
        let uuid = Uuid::new_v4().to_string();
        let now = now_rfc3339();
        let res = sqlx::query(
            "INSERT INTO folders (uuid, volume_id, parent_id, name, encrypted_meta, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(volume_id.as_str())
        .bind(parent_id)
        .bind(name)
        .bind(encrypted_meta)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        let id = res.last_insert_rowid();
        let row = sqlx::query("SELECT * FROM folders WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        row_to_folder(&row)
    }

    /// Delete an empty folder. Rejects non-empty folders with [`StoreError::Conflict`].
    pub async fn delete_folder(&self, folder_id: i64) -> Result<(), StoreError> {
        let uuid: Option<String> = sqlx::query_scalar("SELECT uuid FROM folders WHERE id = ?")
            .bind(folder_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(uuid) = uuid else {
            return Err(StoreError::NotFound {
                entity: "folder",
                id: folder_id.to_string(),
            });
        };
        let child_folders: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM folders WHERE parent_id = ?")
                .bind(folder_id)
                .fetch_one(&self.pool)
                .await?;
        let child_files: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE folder_id = ?")
                .bind(folder_id)
                .fetch_one(&self.pool)
                .await?;
        if child_folders > 0 || child_files > 0 {
            return Err(StoreError::Conflict("folder is not empty".into()));
        }
        let now = now_rfc3339();
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM folders WHERE id = ?")
            .bind(folder_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO sync_tombstones (entity_type, entity_uuid, deleted_at)
             VALUES ('folder', ?, ?)
             ON CONFLICT(entity_type, entity_uuid) DO UPDATE SET deleted_at = excluded.deleted_at",
        )
        .bind(&uuid)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// List folders and files in `volume_id` under `parent_id` (`None` = root).
    pub async fn list_directory(
        &self,
        volume_id: &VolumeId,
        parent_id: Option<i64>,
    ) -> Result<DirectoryListing, StoreError> {
        let folder_rows = match parent_id {
            Some(pid) => {
                sqlx::query(
                    "SELECT * FROM folders WHERE volume_id = ? AND parent_id = ? ORDER BY name ASC",
                )
                .bind(volume_id.as_str())
                .bind(pid)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT * FROM folders WHERE volume_id = ? AND parent_id IS NULL ORDER BY name ASC",
                )
                .bind(volume_id.as_str())
                .fetch_all(&self.pool)
                .await?
            }
        };

        let file_rows = match parent_id {
            Some(pid) => {
                sqlx::query(
                    "SELECT * FROM files WHERE volume_id = ? AND folder_id = ? ORDER BY name ASC",
                )
                .bind(volume_id.as_str())
                .bind(pid)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT * FROM files WHERE volume_id = ? AND folder_id IS NULL ORDER BY name ASC",
                )
                .bind(volume_id.as_str())
                .fetch_all(&self.pool)
                .await?
            }
        };

        Ok(DirectoryListing {
            folders: folder_rows
                .iter()
                .map(row_to_folder)
                .collect::<Result<Vec<_>, _>>()?,
            files: file_rows
                .iter()
                .map(row_to_file)
                .collect::<Result<Vec<_>, _>>()?,
        })
    }

    /// Register a new file (and initial `FileVersion`), or resume an existing upload by `fingerprint`.
    ///
    /// Fixes the legacy `len(shards) == 14` bug by checking `healthy_shards == data_shards + parity_shards`.
    pub async fn register_file(
        &self,
        input: RegisterFileInput,
    ) -> Result<RegisterFileResult, StoreError> {
        let _ = self.get_volume(&input.volume_id).await?;

        if let Some(fp) = &input.fingerprint {
            if !fp.is_empty() {
                if let Some(existing_row) = sqlx::query(
                    "SELECT * FROM files WHERE volume_id = ? AND fingerprint = ? LIMIT 1",
                )
                .bind(input.volume_id.as_str())
                .bind(fp)
                .fetch_optional(&self.pool)
                .await?
                {
                    let file = row_to_file(&existing_row)?;
                    let details = self.get_file_details(file.id).await?;
                    let mut completed_chunks = Vec::new();
                    for cw in &details.chunks {
                        let healthy_count = cw
                            .shards
                            .iter()
                            .filter(|s| s.status == ShardStatus::Healthy)
                            .count();
                        if cw.chunk.is_complete(healthy_count) {
                            completed_chunks.push(cw.chunk.chunk_index);
                        }
                    }
                    return Ok(RegisterFileResult {
                        file: details.file,
                        version: details.version,
                        completed_chunks,
                        resumed: true,
                    });
                }
            }
        }

        let media_json = match &input.media_metadata {
            Some(mm) => Some(
                mm.to_json_bounded()
                    .map_err(|e| StoreError::Conflict(e.to_string()))?,
            ),
            None => None,
        };

        let now = now_rfc3339();
        let mut tx = self.pool.begin().await?;

        let file_res = sqlx::query(
            "INSERT INTO files (
                uuid, volume_id, folder_id, name, size_bytes, mime_type,
                thumbnail_ref, fingerprint, media_metadata, encrypted_meta,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(input.uuid.0.to_string())
        .bind(input.volume_id.as_str())
        .bind(input.folder_id)
        .bind(&input.name)
        .bind(to_i64(input.size_bytes, "size_bytes")?)
        .bind(&input.mime_type)
        .bind(&input.thumbnail_ref)
        .bind(&input.fingerprint)
        .bind(&media_json)
        .bind(&input.encrypted_meta)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        let file_id = file_res.last_insert_rowid();

        let ver_res = sqlx::query(
            "INSERT INTO file_versions (
                file_id, version, size_bytes, crypto_version, wrapped_dek, created_at
            ) VALUES (?, 1, ?, ?, ?, ?)",
        )
        .bind(file_id)
        .bind(to_i64(input.size_bytes, "size_bytes")?)
        .bind(i64::from(u8::from(input.crypto_version)))
        .bind(&input.wrapped_dek)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        let ver_id = ver_res.last_insert_rowid();

        tx.commit().await?;

        let file_row = sqlx::query("SELECT * FROM files WHERE id = ?")
            .bind(file_id)
            .fetch_one(&self.pool)
            .await?;
        let ver_row = sqlx::query("SELECT * FROM file_versions WHERE id = ?")
            .bind(ver_id)
            .fetch_one(&self.pool)
            .await?;

        Ok(RegisterFileResult {
            file: row_to_file(&file_row)?,
            version: row_to_file_version(&ver_row)?,
            completed_chunks: Vec::new(),
            resumed: false,
        })
    }

    /// Fetch a file, its latest version, and all chunks + shards ordered by `chunk_index` / `shard_index`.
    pub async fn get_file_details(&self, file_id: i64) -> Result<FileDetails, StoreError> {
        let file_row = sqlx::query("SELECT * FROM files WHERE id = ?")
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "file",
                id: file_id.to_string(),
            })?;
        let file = row_to_file(&file_row)?;

        let ver_row = sqlx::query(
            "SELECT * FROM file_versions WHERE file_id = ? ORDER BY version DESC LIMIT 1",
        )
        .bind(file_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "file_version",
            id: file_id.to_string(),
        })?;
        let version = row_to_file_version(&ver_row)?;

        let chunk_rows = sqlx::query(
            "SELECT * FROM chunks WHERE file_version_id = ? ORDER BY chunk_index ASC",
        )
        .bind(version.id)
        .fetch_all(&self.pool)
        .await?;

        let mut chunks = Vec::with_capacity(chunk_rows.len());
        for crow in &chunk_rows {
            let chunk = row_to_chunk(crow)?;
            let shard_rows = sqlx::query(
                "SELECT * FROM shards WHERE chunk_id = ? ORDER BY shard_index ASC",
            )
            .bind(chunk.id)
            .fetch_all(&self.pool)
            .await?;
            let shards = shard_rows
                .iter()
                .map(row_to_shard)
                .collect::<Result<Vec<_>, _>>()?;
            chunks.push(ChunkWithShards { chunk, shards });
        }

        Ok(FileDetails {
            file,
            version,
            chunks,
        })
    }

    /// Update probed `MediaMetadata` on an existing file.
    pub async fn update_file_media_metadata(
        &self,
        file_id: i64,
        metadata: &MediaMetadata,
    ) -> Result<(), StoreError> {
        let json = metadata
            .to_json_bounded()
            .map_err(|e| StoreError::Conflict(e.to_string()))?;
        let now = now_rfc3339();
        let res = sqlx::query("UPDATE files SET media_metadata = ?, updated_at = ? WHERE id = ?")
            .bind(json)
            .bind(&now)
            .bind(file_id)
            .execute(&self.pool)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StoreError::NotFound {
                entity: "file",
                id: file_id.to_string(),
            });
        }
        Ok(())
    }

    /// Delete a file and enqueue durable `DeleteShard` outbox jobs in **one atomic SQLite transaction**.
    ///
    /// Returns the number of `DeleteShard` jobs enqueued.
    pub async fn delete_file_transactional(&self, file_id: i64) -> Result<usize, StoreError> {
        let mut tx = self.pool.begin().await?;

        let file_uuid: Option<String> = sqlx::query_scalar("SELECT uuid FROM files WHERE id = ?")
            .bind(file_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(file_uuid) = file_uuid else {
            return Err(StoreError::NotFound {
                entity: "file",
                id: file_id.to_string(),
            });
        };

        let rows = sqlx::query(
            "SELECT s.id AS shard_id, s.provider_id, s.provider_file_id, s.status,
                    sb.provider_id AS backup_provider_id, sb.object_key AS backup_key
             FROM shards s
             JOIN chunks c ON c.id = s.chunk_id
             JOIN file_versions fv ON fv.id = c.file_version_id
             LEFT JOIN shard_backups sb ON sb.shard_id = s.id
             WHERE fv.file_id = ?",
        )
        .bind(file_id)
        .fetch_all(&mut *tx)
        .await?;

        let now = now_rfc3339();
        let mut enqueued = 0usize;
        for row in &rows {
            let status: String = row.try_get("status")?;
            let provider_file_id: String = row.try_get("provider_file_id")?;
            let provider_id: i64 = row.try_get("provider_id")?;
            let backup_provider_id: Option<i64> = row.try_get("backup_provider_id")?;
            let backup_key: Option<String> = row.try_get("backup_key")?;

            // Skip pending shards that were never uploaded unless a backup exists.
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
            enqueued += 1;
        }

        // Foreign keys have ON DELETE CASCADE from files -> file_versions -> chunks -> shards -> shard_backups.
        sqlx::query("DELETE FROM files WHERE id = ?")
            .bind(file_id)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "INSERT INTO sync_tombstones (entity_type, entity_uuid, deleted_at)
             VALUES ('file', ?, ?)
             ON CONFLICT(entity_type, entity_uuid) DO UPDATE SET deleted_at = excluded.deleted_at",
        )
        .bind(&file_uuid)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(enqueued)
    }

    /// List all chunk row ids belonging to files inside `volume_id`.
    pub async fn list_volume_chunk_ids(&self, volume_id: &VolumeId) -> Result<Vec<i64>, StoreError> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT c.id FROM chunks c
             JOIN file_versions fv ON fv.id = c.file_version_id
             JOIN files f ON f.id = fv.file_id
             WHERE f.volume_id = ?
             ORDER BY c.id ASC",
        )
        .bind(volume_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        Ok(ids)
    }

    /// List all file rows belonging to `volume_id` ordered by creation time.
    pub async fn list_volume_files(&self, volume_id: &VolumeId) -> Result<Vec<File>, StoreError> {
        let rows = sqlx::query("SELECT * FROM files WHERE volume_id = ? ORDER BY id ASC")
            .bind(volume_id.as_str())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_file).collect()
    }

    /// Mark or unmark a file as pinned for persistent offline playback.
    pub async fn set_file_pinned(&self, file_id: i64, pinned: bool) -> Result<(), StoreError> {
        if pinned {
            let now = now_rfc3339();
            sqlx::query(
                "INSERT INTO pinned_files (file_id, pinned_at) VALUES (?, ?)
                 ON CONFLICT(file_id) DO UPDATE SET pinned_at = excluded.pinned_at",
            )
            .bind(file_id)
            .bind(&now)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query("DELETE FROM pinned_files WHERE file_id = ?")
                .bind(file_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Return all file row ids currently pinned for offline access.
    pub async fn list_pinned_file_ids(&self) -> Result<Vec<i64>, StoreError> {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT file_id FROM pinned_files ORDER BY file_id ASC")
            .fetch_all(&self.pool)
            .await?;
        Ok(ids)
    }

    /// Check whether `file_id` is pinned for offline access.
    pub async fn is_file_pinned(&self, file_id: i64) -> Result<bool, StoreError> {
        let found: Option<i64> =
            sqlx::query_scalar("SELECT file_id FROM pinned_files WHERE file_id = ?")
                .bind(file_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(found.is_some())
    }
}
