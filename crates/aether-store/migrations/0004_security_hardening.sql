-- Security hardening: separated transport keys, pinned TLS identity, and provider ownership provenance.

ALTER TABLE paired_devices ADD COLUMN sealed_transport_key BLOB;
ALTER TABLE peer_config ADD COLUMN encrypted_transport_key BLOB;
ALTER TABLE peer_config ADD COLUMN cert_sha256 TEXT;
ALTER TABLE user_providers ADD COLUMN origin_device_id TEXT;

CREATE TABLE IF NOT EXISTS local_node_tls (
    id                 INTEGER PRIMARY KEY CHECK (id = 1),
    encrypted_identity BLOB NOT NULL
);
