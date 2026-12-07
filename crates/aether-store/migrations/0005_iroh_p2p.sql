-- Embedded iroh P2P transport: persistent sealed node SecretKey and peer endpoint metadata.

ALTER TABLE peer_config ADD COLUMN iroh_node_id TEXT;
ALTER TABLE peer_config ADD COLUMN iroh_relay_url TEXT;

CREATE TABLE IF NOT EXISTS local_node_iroh (
    id            INTEGER PRIMARY KEY CHECK (id = 1),
    encrypted_key BLOB NOT NULL
);
