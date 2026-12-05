-- Peer sync, Tailscale paired devices, provider sync keys, and deletion tombstones.

ALTER TABLE user_providers ADD COLUMN sync_key TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_user_providers_sync_key
    ON user_providers(sync_key)
    WHERE sync_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS paired_devices (
    device_id    TEXT PRIMARY KEY,
    device_name  TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    created_at   TEXT NOT NULL,
    last_seen_at TEXT,
    revoked      INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS sync_tombstones (
    entity_type TEXT NOT NULL,
    entity_uuid TEXT NOT NULL,
    deleted_at  TEXT NOT NULL,
    PRIMARY KEY (entity_type, entity_uuid)
);

CREATE TABLE IF NOT EXISTS peer_config (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    peer_url        TEXT NOT NULL,
    device_id       TEXT NOT NULL,
    device_name     TEXT NOT NULL,
    encrypted_token BLOB NOT NULL,
    last_sync_at    TEXT
);
