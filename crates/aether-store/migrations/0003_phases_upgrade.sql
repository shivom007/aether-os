-- Phase 1-4 extensions: pairing audit trail, conflict copy labels, offline pins, recovery kits.

ALTER TABLE paired_devices ADD COLUMN paired_via TEXT;
ALTER TABLE files ADD COLUMN conflict_label TEXT;

CREATE TABLE IF NOT EXISTS pinned_files (
    file_id   INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    pinned_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS recovery_kits (
    volume_id   TEXT PRIMARY KEY REFERENCES volumes(id) ON DELETE CASCADE,
    wrapped_vmk BLOB NOT NULL,
    salt        BLOB NOT NULL,
    created_at  TEXT NOT NULL
);
