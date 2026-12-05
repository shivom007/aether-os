-- Control-plane SQLite schema (OpenAPI v1 parity + v2 delta sync & transfer leases)

CREATE TABLE IF NOT EXISTS users (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    username          TEXT NOT NULL UNIQUE,
    auth_hash         TEXT NOT NULL,
    auth_hash_version INTEGER NOT NULL DEFAULT 3, -- 2 = bcrypt, 3 = argon2id
    auth_version      INTEGER NOT NULL DEFAULT 1, -- incremented on /auth/logout
    created_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS volumes (
    id                      TEXT PRIMARY KEY,
    user_id                 INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name                    TEXT NOT NULL,
    description             TEXT NOT NULL DEFAULT '',
    master_key_fingerprint  TEXT NOT NULL,
    kdf_salt                TEXT NOT NULL,
    crypto_version          INTEGER NOT NULL DEFAULT 3,
    volume_type             TEXT NOT NULL DEFAULT 'standard',
    default_data_shards     INTEGER NOT NULL DEFAULT 10,
    default_parity_shards   INTEGER NOT NULL DEFAULT 4,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS folders (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    volume_id   TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    parent_id   INTEGER REFERENCES folders(id),
    name        TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS files (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id        INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    volume_id      TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    folder_id      INTEGER REFERENCES folders(id),
    name           TEXT NOT NULL,
    size_bytes     INTEGER NOT NULL,
    mime_type      TEXT NOT NULL DEFAULT 'application/octet-stream',
    thumbnail      TEXT,
    fingerprint    TEXT,
    media_metadata TEXT,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS file_versions (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    file_id    INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    version    INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chunks (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    file_version_id INTEGER NOT NULL REFERENCES file_versions(id) ON DELETE CASCADE,
    chunk_index     INTEGER NOT NULL,
    chunk_size      INTEGER NOT NULL,
    data_shards     INTEGER NOT NULL DEFAULT 10,
    parity_shards   INTEGER NOT NULL DEFAULT 4,
    UNIQUE(file_version_id, chunk_index)
);

CREATE TABLE IF NOT EXISTS shards (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    chunk_id         INTEGER NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
    shard_index      INTEGER NOT NULL,
    provider         TEXT NOT NULL,
    provider_file_id TEXT NOT NULL,
    status           TEXT NOT NULL DEFAULT 'pending',
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL,
    UNIQUE(chunk_id, shard_index)
);

CREATE TABLE IF NOT EXISTS user_providers (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider        TEXT NOT NULL,
    provider_type   TEXT NOT NULL,
    endpoint_url    TEXT NOT NULL,
    bucket          TEXT NOT NULL,
    region          TEXT NOT NULL,
    credentials_enc TEXT NOT NULL DEFAULT '',
    status          TEXT NOT NULL DEFAULT 'healthy',
    latency_ms      INTEGER NOT NULL DEFAULT 12,
    last_checked_at TEXT,
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS oauth_sessions (
    id         TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider   TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_events (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    op          TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS transfer_leases (
    id         TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    volume_id  TEXT NOT NULL,
    file_id    INTEGER,
    mode       TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);
