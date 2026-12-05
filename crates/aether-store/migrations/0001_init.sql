-- Embedded SQLite WAL schema for Aether-OS (architecture §9.1).

CREATE TABLE IF NOT EXISTS user_providers (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_kind    TEXT NOT NULL,
    display_name     TEXT NOT NULL,
    encrypted_config BLOB NOT NULL,
    status           TEXT NOT NULL DEFAULT 'unknown',
    ewma_latency_ms  INTEGER,
    last_checked_at  TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS volumes (
    id                      TEXT PRIMARY KEY,
    name                    TEXT NOT NULL,
    description             TEXT NOT NULL DEFAULT '',
    master_key_fingerprint  TEXT NOT NULL,
    kdf_salt                TEXT NOT NULL,
    crypto_version          INTEGER NOT NULL DEFAULT 3,
    volume_type             TEXT NOT NULL DEFAULT 'standard',
    target_provider_id      INTEGER REFERENCES user_providers(id),
    default_data_shards     INTEGER NOT NULL DEFAULT 10,
    default_parity_shards   INTEGER NOT NULL DEFAULT 4,
    encrypted_meta          BLOB,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS folders (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    uuid            TEXT NOT NULL UNIQUE,
    volume_id       TEXT NOT NULL REFERENCES volumes(id),
    parent_id       INTEGER REFERENCES folders(id),
    name            TEXT NOT NULL,
    encrypted_meta  BLOB,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_folders_volume_parent
    ON folders(volume_id, parent_id);

CREATE TABLE IF NOT EXISTS files (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    uuid            TEXT NOT NULL UNIQUE,
    volume_id       TEXT NOT NULL REFERENCES volumes(id),
    folder_id       INTEGER REFERENCES folders(id),
    name            TEXT NOT NULL,
    size_bytes      INTEGER NOT NULL,
    mime_type       TEXT NOT NULL DEFAULT 'application/octet-stream',
    thumbnail_ref   TEXT,
    fingerprint     TEXT,
    media_metadata  TEXT,
    encrypted_meta  BLOB,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_files_volume_folder
    ON files(volume_id, folder_id);

CREATE INDEX IF NOT EXISTS idx_files_fingerprint
    ON files(volume_id, fingerprint)
    WHERE fingerprint IS NOT NULL;

CREATE TABLE IF NOT EXISTS file_versions (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    file_id         INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    version         INTEGER NOT NULL,
    size_bytes      INTEGER NOT NULL,
    crypto_version  INTEGER NOT NULL DEFAULT 3,
    wrapped_dek     BLOB,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_file_versions_file
    ON file_versions(file_id, version);

CREATE TABLE IF NOT EXISTS chunks (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    file_version_id INTEGER NOT NULL REFERENCES file_versions(id) ON DELETE CASCADE,
    chunk_index     INTEGER NOT NULL,
    chunk_size      INTEGER NOT NULL,
    plain_size      INTEGER NOT NULL,
    cipher_size     INTEGER NOT NULL,
    data_shards     INTEGER NOT NULL,
    parity_shards   INTEGER NOT NULL,
    rs_codec        TEXT NOT NULL DEFAULT 'leopard_simd',
    UNIQUE(file_version_id, chunk_index)
);

CREATE INDEX IF NOT EXISTS idx_chunks_version
    ON chunks(file_version_id, chunk_index);

CREATE TABLE IF NOT EXISTS shards (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    chunk_id          INTEGER NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
    shard_index       INTEGER NOT NULL,
    provider_id       INTEGER NOT NULL REFERENCES user_providers(id),
    provider_file_id  TEXT NOT NULL,
    blake3_hash       BLOB,
    status            TEXT NOT NULL DEFAULT 'pending',
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    UNIQUE(chunk_id, shard_index)
);

CREATE INDEX IF NOT EXISTS idx_shards_chunk_status
    ON shards(chunk_id, status);

CREATE INDEX IF NOT EXISTS idx_shards_status_created
    ON shards(status, created_at);

CREATE TABLE IF NOT EXISTS shard_backups (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    shard_id    INTEGER NOT NULL UNIQUE REFERENCES shards(id) ON DELETE CASCADE,
    provider_id INTEGER NOT NULL REFERENCES user_providers(id),
    object_key  TEXT NOT NULL,
    created_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS jobs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    job_type     TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'queued',
    attempts     INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 10,
    next_run_at  TEXT NOT NULL,
    locked_by    TEXT,
    last_error   TEXT,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_jobs_status_next_run
    ON jobs(status, next_run_at);
