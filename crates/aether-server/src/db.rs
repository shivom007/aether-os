//! Dual-backend SQLx control-plane repository (SQLite for local/embedded, PostgreSQL for cluster).

use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{PgPool, Row, SqlitePool};
use uuid::Uuid;

use crate::ApiError;

static SQLITE_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/sqlite");
static POSTGRES_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/postgres");

#[derive(Clone)]
enum Backend {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

/// Multi-tenant control-plane database pool supporting SQLite and PostgreSQL.
#[derive(Clone)]
pub struct ServerDb {
    backend: Backend,
}

macro_rules! map_one {
    ($self:expr, $pool:ident => $query:expr, $mapper:expr) => {
        match &$self.backend {
            Backend::Sqlite($pool) => {
                let r = $query.fetch_one($pool).await?;
                $mapper(&r)?
            }
            Backend::Postgres($pool) => {
                let r = $query.fetch_one($pool).await?;
                $mapper(&r)?
            }
        }
    };
}

macro_rules! map_opt {
    ($self:expr, $pool:ident => $query:expr, $mapper:expr) => {
        match &$self.backend {
            Backend::Sqlite($pool) => $query
                .fetch_optional($pool)
                .await?
                .map(|r| $mapper(&r))
                .transpose()?,
            Backend::Postgres($pool) => $query
                .fetch_optional($pool)
                .await?
                .map(|r| $mapper(&r))
                .transpose()?,
        }
    };
}

macro_rules! map_all {
    ($self:expr, $pool:ident => $query:expr, $mapper:expr) => {
        match &$self.backend {
            Backend::Sqlite($pool) => $query
                .fetch_all($pool)
                .await?
                .iter()
                .map($mapper)
                .collect::<Result<Vec<_>, _>>()?,
            Backend::Postgres($pool) => $query
                .fetch_all($pool)
                .await?
                .iter()
                .map($mapper)
                .collect::<Result<Vec<_>, _>>()?,
        }
    };
}

macro_rules! on_backend {
    ($self:expr, $pool:ident => $body:expr) => {
        match &$self.backend {
            Backend::Sqlite($pool) => $body,
            Backend::Postgres($pool) => $body,
        }
    };
}

/// User account row.
#[derive(Debug, Clone)]
pub struct UserRecord {
    /// Row id.
    pub id: i64,
    /// Username.
    pub username: String,
    /// Stored password verifier (bcrypt v2 or Argon2id v3).
    pub auth_hash: String,
    /// Verifier format version (`2` = bcrypt, `3` = Argon2id).
    pub auth_hash_version: i64,
    /// Revocable session generation counter.
    pub auth_version: i64,
}

/// Volume record matching OpenAPI `Volume` schema (`camelCase` JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiVolume {
    /// Volume id string / UUID.
    pub id: String,
    /// Owning user id.
    pub user_id: i64,
    /// Volume display name (plaintext or sealed v3 placeholder).
    pub name: String,
    /// Volume description.
    pub description: String,
    /// Base64 master key verification fingerprint.
    pub master_key_fingerprint: String,
    /// Base64 Argon2id salt.
    pub kdf_salt: String,
    /// Crypto envelope version (`1`, `2`, `3`).
    pub crypto_version: i64,
    /// Volume type (`standard` | `enterprise`).
    pub volume_type: String,
    /// Default RS data shards (`K`).
    pub default_data_shards: i64,
    /// Default RS parity shards (`M`).
    pub default_parity_shards: i64,
    /// Creation timestamp.
    pub created_at: String,
    /// Update timestamp.
    pub updated_at: String,
}

/// Folder record matching OpenAPI `Folder` schema (`camelCase` JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiFolder {
    /// Folder id.
    pub id: i64,
    /// Owning user id.
    pub user_id: i64,
    /// Volume id.
    pub volume_id: String,
    /// Parent folder id.
    pub parent_id: Option<i64>,
    /// Folder name.
    pub name: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Update timestamp.
    pub updated_at: String,
}

/// Shard record matching OpenAPI `Shard` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiShard {
    /// Shard id.
    pub id: i64,
    /// Chunk id.
    pub chunk_id: i64,
    /// Zero-based shard index.
    pub shard_index: i64,
    /// Provider label (`local`, `relay`, `s3`, etc.).
    pub provider: String,
    /// Remote/relay provider object key.
    pub provider_file_id: String,
    /// Lifecycle status (`pending` | `healthy`).
    pub status: String,
    /// Created timestamp.
    pub created_at: String,
    /// Updated timestamp.
    pub updated_at: String,
}

/// Chunk record matching OpenAPI `Chunk` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiChunk {
    /// Chunk id.
    pub id: i64,
    /// File version id.
    pub file_version_id: i64,
    /// Zero-based chunk index.
    pub chunk_index: i64,
    /// Exact chunk size.
    pub size: i64,
    /// RS data shard count.
    pub data_shards: i64,
    /// RS parity shard count.
    pub parity_shards: i64,
    /// Child shards.
    pub shards: Vec<ApiShard>,
}

/// FileVersion record matching OpenAPI `FileVersion` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiFileVersion {
    /// File version id.
    pub id: i64,
    /// Parent file id.
    pub file_id: i64,
    /// Version number.
    pub version: i64,
    /// File byte length.
    pub size: i64,
    /// Created timestamp.
    pub created_at: String,
    /// Child chunks.
    pub chunks: Vec<ApiChunk>,
}

/// File record matching OpenAPI `File` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiFile {
    /// File id.
    pub id: i64,
    /// Owning user id.
    pub user_id: i64,
    /// Volume id.
    pub volume_id: String,
    /// Parent folder id.
    pub folder_id: Option<i64>,
    /// File name.
    pub name: String,
    /// Size in bytes.
    pub size: i64,
    /// MIME type.
    pub mime_type: String,
    /// Encrypted thumbnail envelope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    /// Resumable fingerprint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// JSON `MediaMetadata` v1 (`<=16 KiB`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_metadata: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Update timestamp.
    pub updated_at: String,
    /// Populated on `GET /fs/file/{id}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<ApiFileVersion>,
}

/// Linked provider view matching OpenAPI `Provider` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProvider {
    /// Provider row id.
    pub id: i64,
    /// Provider label.
    pub provider: String,
    /// Provider type (`s3`, `r2`, `b2`, etc.).
    pub provider_type: String,
    /// Endpoint URL.
    pub endpoint_url: String,
    /// Bucket name.
    pub bucket: String,
    /// Region.
    pub region: String,
    /// Health status.
    pub status: String,
    /// Measured latency in ms.
    #[serde(skip_serializing)]
    pub latency_ms: i64,
    /// Last health probe timestamp.
    pub last_checked_at: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
}

/// Incremental delta sync log event returned by `/api/v2/sync/delta`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncEventRecord {
    /// Monotonic server cursor sequence.
    pub seq: i64,
    /// `volume` | `folder` | `file`.
    pub entity_type: String,
    /// Primary identifier.
    pub entity_id: String,
    /// `upsert` | `delete`.
    pub op: String,
    /// JSON snapshot of the changed entity.
    pub payload: serde_json::Value,
    /// Event timestamp.
    pub created_at: String,
}

struct ChunkSummary {
    id: i64,
    chunk_index: i64,
    chunk_size: i64,
    data_shards: i64,
    parity_shards: i64,
}

struct VersionSummary {
    id: i64,
    version: i64,
    size_bytes: i64,
    created_at: String,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

fn is_unique_err(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .is_some_and(|dbe| dbe.is_unique_violation())
}

impl ServerDb {
    /// Open and migrate either `sqlite://...` (or `:memory:`) or `postgres://...` database.
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, ApiError> {
        if database_url.starts_with("postgres://") || database_url.starts_with("postgresql://") {
            let opts = PgConnectOptions::from_str(database_url)?;
            let pool = PgPoolOptions::new().max_connections(16).connect_with(opts).await?;
            POSTGRES_MIGRATOR
                .run(&pool)
                .await
                .map_err(|e| ApiError::Internal(format!("postgres migrate failed: {e}")))?;
            return Ok(Self {
                backend: Backend::Postgres(pool),
            });
        }

        let clean_url = if database_url == ":memory:" {
            "sqlite::memory:".to_owned()
        } else if database_url.starts_with("sqlite:") {
            database_url.to_owned()
        } else {
            if let Some(parent) = std::path::Path::new(database_url).parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            format!("sqlite:{database_url}")
        };

        let opts = SqliteConnectOptions::from_str(&clean_url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await?;
        SQLITE_MIGRATOR
            .run(&pool)
            .await
            .map_err(|e| ApiError::Internal(format!("sqlite migrate failed: {e}")))?;
        Ok(Self {
            backend: Backend::Sqlite(pool),
        })
    }

    /// Create a user account with explicit hash version (`2` = bcrypt, `3` = argon2id).
    pub async fn create_user(
        &self,
        username: &str,
        auth_hash: &str,
        hash_version: i64,
    ) -> Result<UserRecord, ApiError> {
        let now = now_iso();
        let res: Result<UserRecord, sqlx::Error> = async {
            let user = map_one!(
                self,
                _p => sqlx::query(
                    "INSERT INTO users (username, auth_hash, auth_hash_version, auth_version, created_at)
                     VALUES ($1, $2, $3, 1, $4)
                     RETURNING id, username, auth_hash, auth_hash_version, auth_version",
                )
                .bind(username)
                .bind(auth_hash)
                .bind(hash_version)
                .bind(&now),
                row_to_user
            );
            Ok(user)
        }
        .await;

        match res {
            Ok(u) => Ok(u),
            Err(e) if is_unique_err(&e) => Err(ApiError::Conflict(format!(
                "username '{username}' already exists"
            ))),
            Err(e) => Err(e.into()),
        }
    }

    /// Look up user by username.
    pub async fn get_user_by_username(&self, username: &str) -> Result<Option<UserRecord>, ApiError> {
        Ok(map_opt!(
            self,
            _p => sqlx::query(
                "SELECT id, username, auth_hash, auth_hash_version, auth_version
                 FROM users WHERE username = $1",
            )
            .bind(username),
            row_to_user
        ))
    }

    /// Look up user by numeric id.
    pub async fn get_user_by_id(&self, user_id: i64) -> Result<Option<UserRecord>, ApiError> {
        Ok(map_opt!(
            self,
            _p => sqlx::query(
                "SELECT id, username, auth_hash, auth_hash_version, auth_version
                 FROM users WHERE id = $1",
            )
            .bind(user_id),
            row_to_user
        ))
    }

    /// Upgrade a user's password verifier transparently (e.g., bcrypt v2 -> Argon2id v3).
    pub async fn upgrade_user_hash(
        &self,
        user_id: i64,
        new_hash: &str,
        new_version: i64,
    ) -> Result<(), ApiError> {
        on_backend!(self, pool => {
            sqlx::query("UPDATE users SET auth_hash = $1, auth_hash_version = $2 WHERE id = $3")
                .bind(new_hash)
                .bind(new_version)
                .bind(user_id)
                .execute(pool)
                .await?;
        });
        Ok(())
    }

    /// Increment `users.auth_version` to revoke every issued session JWT immediately.
    pub async fn bump_auth_version(&self, user_id: i64) -> Result<i64, ApiError> {
        let next_ver: i64 = on_backend!(self, pool => {
            sqlx::query_scalar(
                "UPDATE users SET auth_version = auth_version + 1 WHERE id = $1 RETURNING auth_version",
            )
            .bind(user_id)
            .fetch_one(pool)
            .await?
        });
        Ok(next_ver)
    }

    /// List volumes owned by `user_id`.
    pub async fn list_volumes(&self, user_id: i64) -> Result<Vec<ApiVolume>, ApiError> {
        Ok(map_all!(
            self,
            _p => sqlx::query("SELECT * FROM volumes WHERE user_id = $1 ORDER BY created_at DESC")
                .bind(user_id),
            row_to_volume
        ))
    }

    /// Create or upsert a volume and record a delta sync event.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_volume(
        &self,
        user_id: i64,
        id: &str,
        name: &str,
        description: &str,
        fingerprint: &str,
        kdf_salt: &str,
        crypto_version: i64,
        volume_type: &str,
        default_data_shards: i64,
        default_parity_shards: i64,
    ) -> Result<ApiVolume, ApiError> {
        let now = now_iso();
        let vol = map_one!(
            self,
            _p => sqlx::query(
                "INSERT INTO volumes (
                    id, user_id, name, description, master_key_fingerprint, kdf_salt,
                    crypto_version, volume_type, default_data_shards, default_parity_shards,
                    created_at, updated_at
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)
                 ON CONFLICT (id) DO UPDATE SET
                    name = excluded.name,
                    description = excluded.description,
                    updated_at = excluded.updated_at
                 RETURNING *",
            )
            .bind(id)
            .bind(user_id)
            .bind(name)
            .bind(description)
            .bind(fingerprint)
            .bind(kdf_salt)
            .bind(crypto_version)
            .bind(volume_type)
            .bind(default_data_shards)
            .bind(default_parity_shards)
            .bind(&now),
            row_to_volume
        );
        self.append_sync_event(
            user_id,
            "volume",
            &vol.id,
            "upsert",
            serde_json::to_value(&vol).unwrap_or_default(),
        )
        .await?;
        Ok(vol)
    }

    /// Update a volume name/description.
    pub async fn update_volume(
        &self,
        user_id: i64,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<ApiVolume, ApiError> {
        let cur_vol = map_opt!(
            self,
            _p => sqlx::query("SELECT * FROM volumes WHERE id = $1 AND user_id = $2")
                .bind(id)
                .bind(user_id),
            row_to_volume
        )
        .ok_or_else(|| ApiError::NotFound(format!("volume {id} not found")))?;

        let next_name = name.unwrap_or(&cur_vol.name);
        let next_desc = description.unwrap_or(&cur_vol.description);
        let now = now_iso();

        let vol = map_one!(
            self,
            _p => sqlx::query(
                "UPDATE volumes SET name = $1, description = $2, updated_at = $3
                 WHERE id = $4 AND user_id = $5 RETURNING *",
            )
            .bind(next_name)
            .bind(next_desc)
            .bind(&now)
            .bind(id)
            .bind(user_id),
            row_to_volume
        );
        self.append_sync_event(
            user_id,
            "volume",
            &vol.id,
            "upsert",
            serde_json::to_value(&vol).unwrap_or_default(),
        )
        .await?;
        Ok(vol)
    }

    /// Delete an empty volume owned by `user_id`.
    pub async fn delete_volume(&self, user_id: i64, id: &str) -> Result<(), ApiError> {
        let folder_cnt: i64 = on_backend!(self, pool => {
            sqlx::query_scalar("SELECT COUNT(*) FROM folders WHERE volume_id = $1 AND user_id = $2")
                .bind(id)
                .bind(user_id)
                .fetch_one(pool)
                .await?
        });
        let file_cnt: i64 = on_backend!(self, pool => {
            sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE volume_id = $1 AND user_id = $2")
                .bind(id)
                .bind(user_id)
                .fetch_one(pool)
                .await?
        });
        if folder_cnt > 0 || file_cnt > 0 {
            return Err(ApiError::Conflict("volume is not empty".into()));
        }
        let affected = on_backend!(self, pool => {
            sqlx::query("DELETE FROM volumes WHERE id = $1 AND user_id = $2")
                .bind(id)
                .bind(user_id)
                .execute(pool)
                .await?
                .rows_affected()
        });
        if affected == 0 {
            return Err(ApiError::NotFound(format!("volume {id} not found")));
        }
        self.append_sync_event(user_id, "volume", id, "delete", serde_json::json!({ "id": id }))
            .await?;
        Ok(())
    }

    /// List folders and files in `volume_id` under optional `parent_id`.
    pub async fn list_fs(
        &self,
        user_id: i64,
        volume_id: &str,
        parent_id: Option<i64>,
    ) -> Result<(Vec<ApiFolder>, Vec<ApiFile>), ApiError> {
        let folders = match parent_id {
            Some(pid) => map_all!(
                self,
                _p => sqlx::query(
                    "SELECT * FROM folders WHERE user_id = $1 AND volume_id = $2 AND parent_id = $3 ORDER BY name ASC",
                )
                .bind(user_id)
                .bind(volume_id)
                .bind(pid),
                row_to_folder
            ),
            None => map_all!(
                self,
                _p => sqlx::query(
                    "SELECT * FROM folders WHERE user_id = $1 AND volume_id = $2 AND parent_id IS NULL ORDER BY name ASC",
                )
                .bind(user_id)
                .bind(volume_id),
                row_to_folder
            ),
        };

        let files = match parent_id {
            Some(pid) => map_all!(
                self,
                _p => sqlx::query(
                    "SELECT * FROM files WHERE user_id = $1 AND volume_id = $2 AND folder_id = $3 ORDER BY name ASC",
                )
                .bind(user_id)
                .bind(volume_id)
                .bind(pid),
                row_to_file
            ),
            None => map_all!(
                self,
                _p => sqlx::query(
                    "SELECT * FROM files WHERE user_id = $1 AND volume_id = $2 AND folder_id IS NULL ORDER BY name ASC",
                )
                .bind(user_id)
                .bind(volume_id),
                row_to_file
            ),
        };

        Ok((folders, files))
    }

    /// Create a folder inside a user-owned volume.
    pub async fn create_folder(
        &self,
        user_id: i64,
        volume_id: &str,
        parent_id: Option<i64>,
        name: &str,
    ) -> Result<ApiFolder, ApiError> {
        let owns_vol: Option<String> = on_backend!(self, pool => {
            sqlx::query_scalar("SELECT id FROM volumes WHERE id = $1 AND user_id = $2")
                .bind(volume_id)
                .bind(user_id)
                .fetch_optional(pool)
                .await?
        });
        if owns_vol.is_none() {
            return Err(ApiError::NotFound(format!("volume {volume_id} not found")));
        }

        let now = now_iso();
        let folder = map_one!(
            self,
            _p => sqlx::query(
                "INSERT INTO folders (user_id, volume_id, parent_id, name, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $5) RETURNING *",
            )
            .bind(user_id)
            .bind(volume_id)
            .bind(parent_id)
            .bind(name)
            .bind(&now),
            row_to_folder
        );
        self.append_sync_event(
            user_id,
            "folder",
            &folder.id.to_string(),
            "upsert",
            serde_json::to_value(&folder).unwrap_or_default(),
        )
        .await?;
        Ok(folder)
    }

    /// Delete an empty folder owned by `user_id`.
    pub async fn delete_folder(&self, user_id: i64, folder_id: i64) -> Result<(), ApiError> {
        let sub_cnt: i64 = on_backend!(self, pool => {
            sqlx::query_scalar("SELECT COUNT(*) FROM folders WHERE parent_id = $1 AND user_id = $2")
                .bind(folder_id)
                .bind(user_id)
                .fetch_one(pool)
                .await?
        });
        let file_cnt: i64 = on_backend!(self, pool => {
            sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE folder_id = $1 AND user_id = $2")
                .bind(folder_id)
                .bind(user_id)
                .fetch_one(pool)
                .await?
        });
        if sub_cnt > 0 || file_cnt > 0 {
            return Err(ApiError::Conflict("folder is not empty".into()));
        }
        let affected = on_backend!(self, pool => {
            sqlx::query("DELETE FROM folders WHERE id = $1 AND user_id = $2")
                .bind(folder_id)
                .bind(user_id)
                .execute(pool)
                .await?
                .rows_affected()
        });
        if affected == 0 {
            return Err(ApiError::NotFound(format!("folder {folder_id} not found")));
        }
        self.append_sync_event(
            user_id,
            "folder",
            &folder_id.to_string(),
            "delete",
            serde_json::json!({ "id": folder_id }),
        )
        .await?;
        Ok(())
    }

    /// Register or resume a file by `(user_id, volume_id, fingerprint)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_file(
        &self,
        user_id: i64,
        volume_id: &str,
        folder_id: Option<i64>,
        name: &str,
        size: i64,
        mime_type: &str,
        thumbnail: Option<&str>,
        fingerprint: Option<&str>,
        media_metadata: Option<&str>,
    ) -> Result<(ApiFile, i64, Vec<i64>, bool), ApiError> {
        let owns_vol: Option<String> = on_backend!(self, pool => {
            sqlx::query_scalar("SELECT id FROM volumes WHERE id = $1 AND user_id = $2")
                .bind(volume_id)
                .bind(user_id)
                .fetch_optional(pool)
                .await?
        });
        if owns_vol.is_none() {
            return Err(ApiError::NotFound(format!("volume {volume_id} not found")));
        }

        if let Some(fp) = fingerprint {
            if !fp.is_empty() {
                let existing = map_opt!(
                    self,
                    _p => sqlx::query(
                        "SELECT * FROM files WHERE user_id = $1 AND volume_id = $2 AND fingerprint = $3 LIMIT 1",
                    )
                    .bind(user_id)
                    .bind(volume_id)
                    .bind(fp),
                    row_to_file
                );
                if let Some(file) = existing {
                    let ver_id: i64 = on_backend!(self, pool => {
                        sqlx::query_scalar(
                            "SELECT id FROM file_versions WHERE file_id = $1 ORDER BY version DESC LIMIT 1",
                        )
                        .bind(file.id)
                        .fetch_one(pool)
                        .await?
                    });
                    let completed: Vec<i64> = on_backend!(self, pool => {
                        sqlx::query_scalar(
                            "SELECT c.chunk_index FROM chunks c
                             WHERE c.file_version_id = $1
                               AND (SELECT COUNT(*) FROM shards s WHERE s.chunk_id = c.id AND s.status = 'healthy')
                                   >= (c.data_shards + c.parity_shards)
                             ORDER BY c.chunk_index ASC",
                        )
                        .bind(ver_id)
                        .fetch_all(pool)
                        .await?
                    });
                    return Ok((file, ver_id, completed, true));
                }
            }
        }

        let now = now_iso();
        let file = map_one!(
            self,
            _p => sqlx::query(
                "INSERT INTO files (
                    user_id, volume_id, folder_id, name, size_bytes, mime_type,
                    thumbnail, fingerprint, media_metadata, created_at, updated_at
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10) RETURNING *",
            )
            .bind(user_id)
            .bind(volume_id)
            .bind(folder_id)
            .bind(name)
            .bind(size)
            .bind(mime_type)
            .bind(thumbnail)
            .bind(fingerprint)
            .bind(media_metadata)
            .bind(&now),
            row_to_file
        );

        let ver_id: i64 = on_backend!(self, pool => {
            sqlx::query_scalar(
                "INSERT INTO file_versions (file_id, version, size_bytes, created_at)
                 VALUES ($1, 1, $2, $3) RETURNING id",
            )
            .bind(file.id)
            .bind(size)
            .bind(&now)
            .fetch_one(pool)
            .await?
        });

        self.append_sync_event(
            user_id,
            "file",
            &file.id.to_string(),
            "upsert",
            serde_json::to_value(&file).unwrap_or_default(),
        )
        .await?;

        Ok((file, ver_id, Vec::new(), false))
    }

    /// Fetch full file hierarchy (`versions` -> `chunks` -> `shards`) for `file_id`.
    pub async fn get_file_details(&self, user_id: i64, file_id: i64) -> Result<ApiFile, ApiError> {
        let mut file = map_opt!(
            self,
            _p => sqlx::query("SELECT * FROM files WHERE id = $1 AND user_id = $2")
                .bind(file_id)
                .bind(user_id),
            row_to_file
        )
        .ok_or_else(|| ApiError::NotFound(format!("file {file_id} not found")))?;

        let vrows = map_all!(
            self,
            _p => sqlx::query("SELECT * FROM file_versions WHERE file_id = $1 ORDER BY version DESC")
                .bind(file_id),
            row_to_version_summary
        );

        let mut versions = Vec::with_capacity(vrows.len());
        for vr in vrows {
            let crows = map_all!(
                self,
                _p => sqlx::query("SELECT * FROM chunks WHERE file_version_id = $1 ORDER BY chunk_index ASC")
                    .bind(vr.id),
                row_to_chunk_summary
            );
            let mut chunks = Vec::with_capacity(crows.len());
            for cr in crows {
                let shards = map_all!(
                    self,
                    _p => sqlx::query("SELECT * FROM shards WHERE chunk_id = $1 ORDER BY shard_index ASC")
                        .bind(cr.id),
                    row_to_shard
                );
                chunks.push(ApiChunk {
                    id: cr.id,
                    file_version_id: vr.id,
                    chunk_index: cr.chunk_index,
                    size: cr.chunk_size,
                    data_shards: cr.data_shards,
                    parity_shards: cr.parity_shards,
                    shards,
                });
            }
            versions.push(ApiFileVersion {
                id: vr.id,
                file_id,
                version: vr.version,
                size: vr.size_bytes,
                created_at: vr.created_at,
                chunks,
            });
        }

        file.versions = versions;
        Ok(file)
    }

    /// Update `media_metadata` JSON on a file row.
    pub async fn update_file_media_metadata(
        &self,
        user_id: i64,
        file_id: i64,
        media_metadata: &str,
    ) -> Result<ApiFile, ApiError> {
        let now = now_iso();
        map_opt!(
            self,
            _p => sqlx::query(
                "UPDATE files SET media_metadata = $1, updated_at = $2
                 WHERE id = $3 AND user_id = $4 RETURNING *",
            )
            .bind(media_metadata)
            .bind(&now)
            .bind(file_id)
            .bind(user_id),
            row_to_file
        )
        .ok_or_else(|| ApiError::NotFound(format!("file {file_id} not found")))
    }

    /// Delete a file owned by `user_id` and return all relay shard keys needing physical cleanup.
    pub async fn delete_file(&self, user_id: i64, file_id: i64) -> Result<Vec<String>, ApiError> {
        let keys: Vec<String> = on_backend!(self, pool => {
            sqlx::query_scalar(
                "SELECT s.provider_file_id FROM shards s
                 JOIN chunks c ON c.id = s.chunk_id
                 JOIN file_versions fv ON fv.id = c.file_version_id
                 JOIN files f ON f.id = fv.file_id
                 WHERE f.id = $1 AND f.user_id = $2",
            )
            .bind(file_id)
            .bind(user_id)
            .fetch_all(pool)
            .await?
        });

        let affected = on_backend!(self, pool => {
            sqlx::query("DELETE FROM files WHERE id = $1 AND user_id = $2")
                .bind(file_id)
                .bind(user_id)
                .execute(pool)
                .await?
                .rows_affected()
        });
        if affected == 0 {
            return Err(ApiError::NotFound(format!("file {file_id} not found")));
        }
        self.append_sync_event(
            user_id,
            "file",
            &file_id.to_string(),
            "delete",
            serde_json::json!({ "id": file_id }),
        )
        .await?;
        Ok(keys)
    }

    /// List linked storage providers for `user_id`.
    pub async fn list_providers(&self, user_id: i64) -> Result<Vec<ApiProvider>, ApiError> {
        Ok(map_all!(
            self,
            _p => sqlx::query("SELECT * FROM user_providers WHERE user_id = $1 ORDER BY id ASC")
                .bind(user_id),
            row_to_provider
        ))
    }

    /// Link an S3-compatible provider record.
    #[allow(clippy::too_many_arguments)]
    pub async fn link_provider(
        &self,
        user_id: i64,
        provider_type: &str,
        endpoint_url: &str,
        bucket: &str,
        region: &str,
        credentials_enc: &str,
    ) -> Result<i64, ApiError> {
        let now = now_iso();
        let id: i64 = on_backend!(self, pool => {
            sqlx::query_scalar(
                "INSERT INTO user_providers (
                    user_id, provider, provider_type, endpoint_url, bucket, region,
                    credentials_enc, status, latency_ms, last_checked_at, created_at
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'healthy', 12, $8, $8) RETURNING id",
            )
            .bind(user_id)
            .bind(provider_type)
            .bind(provider_type)
            .bind(endpoint_url)
            .bind(bucket)
            .bind(region)
            .bind(credentials_enc)
            .bind(&now)
            .fetch_one(pool)
            .await?
        });
        Ok(id)
    }

    /// Delete a linked provider owned by `user_id`.
    pub async fn delete_provider(&self, user_id: i64, provider_id: i64) -> Result<(), ApiError> {
        let affected = on_backend!(self, pool => {
            sqlx::query("DELETE FROM user_providers WHERE id = $1 AND user_id = $2")
                .bind(provider_id)
                .bind(user_id)
                .execute(pool)
                .await?
                .rows_affected()
        });
        if affected == 0 {
            return Err(ApiError::NotFound(format!("provider {provider_id} not found")));
        }
        Ok(())
    }

    /// Record a provider health check result.
    pub async fn check_provider_health(
        &self,
        user_id: i64,
        provider_id: i64,
    ) -> Result<(String, i64), ApiError> {
        let now = now_iso();
        let opt = map_opt!(
            self,
            _p => sqlx::query(
                "UPDATE user_providers SET status = 'healthy', last_checked_at = $1
                 WHERE id = $2 AND user_id = $3 RETURNING status, latency_ms",
            )
            .bind(&now)
            .bind(provider_id)
            .bind(user_id),
            row_to_health_pair
        );
        opt.ok_or_else(|| ApiError::NotFound(format!("provider {provider_id} not found")))
    }

    /// Create an OAuth link session record and return `session_id`.
    pub async fn create_oauth_session(&self, user_id: i64, provider: &str) -> Result<String, ApiError> {
        let sid = Uuid::new_v4().to_string();
        let now = now_iso();
        on_backend!(self, pool => {
            sqlx::query(
                "INSERT INTO oauth_sessions (id, user_id, provider, created_at) VALUES ($1, $2, $3, $4)",
            )
            .bind(&sid)
            .bind(user_id)
            .bind(provider)
            .bind(&now)
            .execute(pool)
            .await?;
        });
        Ok(sid)
    }

    /// Allocate `(data_shards + parity_shards)` shard rows for a file chunk.
    pub async fn allocate_shards(
        &self,
        user_id: i64,
        file_version_id: i64,
        chunk_index: i64,
        chunk_size: i64,
    ) -> Result<(i64, i64, Vec<(i64, i64, String)>), ApiError> {
        let (data_shards, parity_shards) = map_opt!(
            self,
            _p => sqlx::query(
                "SELECT v.default_data_shards, v.default_parity_shards
                 FROM volumes v
                 JOIN files f ON f.volume_id = v.id
                 JOIN file_versions fv ON fv.file_id = f.id
                 WHERE fv.id = $1 AND f.user_id = $2",
            )
            .bind(file_version_id)
            .bind(user_id),
            row_to_rs_pair
        )
        .ok_or_else(|| ApiError::NotFound(format!("fileVersion {file_version_id} not found")))?;

        let total = data_shards + parity_shards;
        let providers = self.list_providers(user_id).await?;
        let provider_names: Vec<String> = if providers.is_empty() {
            vec!["relay".to_owned()]
        } else {
            providers.into_iter().map(|p| p.provider).collect()
        };

        let chunk_id: i64 = on_backend!(self, pool => {
            sqlx::query_scalar(
                "INSERT INTO chunks (file_version_id, chunk_index, chunk_size, data_shards, parity_shards)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (file_version_id, chunk_index) DO UPDATE SET chunk_size = excluded.chunk_size
                 RETURNING id",
            )
            .bind(file_version_id)
            .bind(chunk_index)
            .bind(chunk_size)
            .bind(data_shards)
            .bind(parity_shards)
            .fetch_one(pool)
            .await?
        });

        let now = now_iso();
        let mut allocations = Vec::with_capacity(usize::try_from(total).unwrap_or(0));
        for s_idx in 0..total {
            let prov = provider_names[usize::try_from(s_idx).unwrap_or(0) % provider_names.len()].clone();
            let shard_id: i64 = on_backend!(self, pool => {
                sqlx::query_scalar(
                    "INSERT INTO shards (chunk_id, shard_index, provider, provider_file_id, status, created_at, updated_at)
                     VALUES ($1, $2, $3, 'pending', 'pending', $4, $4)
                     ON CONFLICT (chunk_id, shard_index) DO UPDATE SET updated_at = excluded.updated_at
                     RETURNING id",
                )
                .bind(chunk_id)
                .bind(s_idx)
                .bind(&prov)
                .bind(&now)
                .fetch_one(pool)
                .await?
            });
            allocations.push((shard_id, s_idx, prov));
        }

        Ok((data_shards, parity_shards, allocations))
    }

    /// Mark an allocated shard as `healthy` with its `provider_file_id`.
    pub async fn mark_shard_uploaded(
        &self,
        user_id: i64,
        shard_id: i64,
        provider_file_id: &str,
    ) -> Result<(), ApiError> {
        let owns: Option<i64> = on_backend!(self, pool => {
            sqlx::query_scalar(
                "SELECT s.id FROM shards s
                 JOIN chunks c ON c.id = s.chunk_id
                 JOIN file_versions fv ON fv.id = c.file_version_id
                 JOIN files f ON f.id = fv.file_id
                 WHERE s.id = $1 AND f.user_id = $2",
            )
            .bind(shard_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?
        });
        if owns.is_none() {
            return Err(ApiError::NotFound(format!("shard {shard_id} not found")));
        }
        let now = now_iso();
        on_backend!(self, pool => {
            sqlx::query(
                "UPDATE shards SET provider_file_id = $1, status = 'healthy', updated_at = $2 WHERE id = $3",
            )
            .bind(provider_file_id)
            .bind(&now)
            .bind(shard_id)
            .execute(pool)
            .await?;
        });
        Ok(())
    }

    /// Look up `provider_file_id` for a user-owned shard id.
    pub async fn get_shard_key(&self, user_id: i64, shard_id: i64) -> Result<String, ApiError> {
        let opt: Option<String> = on_backend!(self, pool => {
            sqlx::query_scalar(
                "SELECT s.provider_file_id FROM shards s
                 JOIN chunks c ON c.id = s.chunk_id
                 JOIN file_versions fv ON fv.id = c.file_version_id
                 JOIN files f ON f.id = fv.file_id
                 WHERE s.id = $1 AND f.user_id = $2",
            )
            .bind(shard_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?
        });
        opt.ok_or_else(|| ApiError::NotFound(format!("shard {shard_id} not found")))
    }

    /// Purge pending shards older than `cutoff` and return deleted relay keys.
    pub async fn gc_pending_shards(&self, cutoff: DateTime<Utc>) -> Result<Vec<String>, ApiError> {
        let cutoff_iso = cutoff.to_rfc3339();
        let keys: Vec<String> = on_backend!(self, pool => {
            sqlx::query_scalar(
                "SELECT provider_file_id FROM shards WHERE status = 'pending' AND created_at < $1",
            )
            .bind(&cutoff_iso)
            .fetch_all(pool)
            .await?
        });
        on_backend!(self, pool => {
            sqlx::query("DELETE FROM shards WHERE status = 'pending' AND created_at < $1")
                .bind(&cutoff_iso)
                .execute(pool)
                .await?;
        });
        Ok(keys)
    }

    /// Append a delta sync event to the monotonic log and return its sequence number.
    pub async fn append_sync_event(
        &self,
        user_id: i64,
        entity_type: &str,
        entity_id: &str,
        op: &str,
        payload: serde_json::Value,
    ) -> Result<i64, ApiError> {
        let now = now_iso();
        let payload_json = serde_json::to_string(&payload)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        let seq: i64 = on_backend!(self, pool => {
            sqlx::query_scalar(
                "INSERT INTO sync_events (user_id, entity_type, entity_id, op, payload_json, created_at)
                 VALUES ($1, $2, $3, $4, $5, $6) RETURNING seq",
            )
            .bind(user_id)
            .bind(entity_type)
            .bind(entity_id)
            .bind(op)
            .bind(payload_json)
            .bind(&now)
            .fetch_one(pool)
            .await?
        });
        Ok(seq)
    }

    /// List delta sync events strictly after `cursor` for `user_id`.
    pub async fn list_sync_events(
        &self,
        user_id: i64,
        after_cursor: i64,
        limit: i64,
    ) -> Result<Vec<SyncEventRecord>, ApiError> {
        Ok(map_all!(
            self,
            _p => sqlx::query(
                "SELECT seq, entity_type, entity_id, op, payload_json, created_at
                 FROM sync_events
                 WHERE user_id = $1 AND seq > $2
                 ORDER BY seq ASC
                 LIMIT $3",
            )
            .bind(user_id)
            .bind(after_cursor)
            .bind(limit),
            row_to_sync_event
        ))
    }

    /// Persist a direct or relay transfer lease.
    pub async fn create_transfer_lease(
        &self,
        user_id: i64,
        volume_id: &str,
        file_id: Option<i64>,
        mode: &str,
        expires_at: &str,
    ) -> Result<String, ApiError> {
        let owns_vol: Option<String> = on_backend!(self, pool => {
            sqlx::query_scalar("SELECT id FROM volumes WHERE id = $1 AND user_id = $2")
                .bind(volume_id)
                .bind(user_id)
                .fetch_optional(pool)
                .await?
        });
        if owns_vol.is_none() {
            return Err(ApiError::NotFound(format!("volume {volume_id} not found")));
        }

        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        on_backend!(self, pool => {
            sqlx::query(
                "INSERT INTO transfer_leases (id, user_id, volume_id, file_id, mode, expires_at, created_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(&id)
            .bind(user_id)
            .bind(volume_id)
            .bind(file_id)
            .bind(mode)
            .bind(expires_at)
            .bind(&now)
            .execute(pool)
            .await?;
        });
        Ok(id)
    }
}

fn row_to_user<R: Row>(r: &R) -> Result<UserRecord, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(UserRecord {
        id: r.try_get("id")?,
        username: r.try_get("username")?,
        auth_hash: r.try_get("auth_hash")?,
        auth_hash_version: r.try_get("auth_hash_version")?,
        auth_version: r.try_get("auth_version")?,
    })
}

fn row_to_volume<R: Row>(r: &R) -> Result<ApiVolume, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(ApiVolume {
        id: r.try_get("id")?,
        user_id: r.try_get("user_id")?,
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        master_key_fingerprint: r.try_get("master_key_fingerprint")?,
        kdf_salt: r.try_get("kdf_salt")?,
        crypto_version: r.try_get("crypto_version")?,
        volume_type: r.try_get("volume_type")?,
        default_data_shards: r.try_get("default_data_shards")?,
        default_parity_shards: r.try_get("default_parity_shards")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_folder<R: Row>(r: &R) -> Result<ApiFolder, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(ApiFolder {
        id: r.try_get("id")?,
        user_id: r.try_get("user_id")?,
        volume_id: r.try_get("volume_id")?,
        parent_id: r.try_get("parent_id")?,
        name: r.try_get("name")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_file<R: Row>(r: &R) -> Result<ApiFile, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<String>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(ApiFile {
        id: r.try_get("id")?,
        user_id: r.try_get("user_id")?,
        volume_id: r.try_get("volume_id")?,
        folder_id: r.try_get("folder_id")?,
        name: r.try_get("name")?,
        size: r.try_get("size_bytes")?,
        mime_type: r.try_get("mime_type")?,
        thumbnail: r.try_get("thumbnail")?,
        fingerprint: r.try_get("fingerprint")?,
        media_metadata: r.try_get("media_metadata")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        versions: Vec::new(),
    })
}

fn row_to_version_summary<R: Row>(r: &R) -> Result<VersionSummary, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(VersionSummary {
        id: r.try_get("id")?,
        version: r.try_get("version")?,
        size_bytes: r.try_get("size_bytes")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_chunk_summary<R: Row>(r: &R) -> Result<ChunkSummary, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(ChunkSummary {
        id: r.try_get("id")?,
        chunk_index: r.try_get("chunk_index")?,
        chunk_size: r.try_get("chunk_size")?,
        data_shards: r.try_get("data_shards")?,
        parity_shards: r.try_get("parity_shards")?,
    })
}

fn row_to_shard<R: Row>(r: &R) -> Result<ApiShard, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(ApiShard {
        id: r.try_get("id")?,
        chunk_id: r.try_get("chunk_id")?,
        shard_index: r.try_get("shard_index")?,
        provider: r.try_get("provider")?,
        provider_file_id: r.try_get("provider_file_id")?,
        status: r.try_get("status")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_provider<R: Row>(r: &R) -> Result<ApiProvider, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<String>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok(ApiProvider {
        id: r.try_get("id")?,
        provider: r.try_get("provider")?,
        provider_type: r.try_get("provider_type")?,
        endpoint_url: r.try_get("endpoint_url")?,
        bucket: r.try_get("bucket")?,
        region: r.try_get("region")?,
        status: r.try_get("status")?,
        latency_ms: r.try_get("latency_ms")?,
        last_checked_at: r.try_get("last_checked_at")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_health_pair<R: Row>(r: &R) -> Result<(String, i64), sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok((r.try_get("status")?, r.try_get("latency_ms")?))
}

fn row_to_rs_pair<R: Row>(r: &R) -> Result<(i64, i64), sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    Ok((r.try_get("default_data_shards")?, r.try_get("default_parity_shards")?))
}

fn row_to_sync_event<R: Row>(r: &R) -> Result<SyncEventRecord, sqlx::Error>
where
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> &'r str: sqlx::ColumnIndex<R>,
{
    let pj: String = r.try_get("payload_json")?;
    let payload: serde_json::Value = serde_json::from_str(&pj).unwrap_or_default();
    Ok(SyncEventRecord {
        seq: r.try_get("seq")?,
        entity_type: r.try_get("entity_type")?,
        entity_id: r.try_get("entity_id")?,
        op: r.try_get("op")?,
        payload,
        created_at: r.try_get("created_at")?,
    })
}
