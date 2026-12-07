//! Peer sync persistence, paired device registry, deletion tombstones, and
//! deterministic two-way SQLite catalog snapshot export & merge.

use std::collections::{HashMap, HashSet};

use aether_domain::{ProviderKind, UserProvider};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Sqlite, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::secrets::{open_provider_config, seal_provider_config};
use crate::{now_rfc3339, provider_kind_str, AetherStore, StoreError};

/// Summary record of a paired mobile/peer device stored on Desktop.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedDeviceRecord {
    /// Stable UUID assigned to the paired device.
    pub device_id: String,
    /// Human-readable device label (e.g. `"Pixel 9 Pro"`).
    pub device_name: String,
    /// RFC 3339 timestamp when paired.
    pub created_at: String,
    /// RFC 3339 timestamp of the last authenticated sync or blob request.
    pub last_seen_at: Option<String>,
    /// Whether this device has been revoked by the user.
    pub revoked: bool,
    /// Audit origin explaining how the device was paired (e.g. `"Paired via vivo I2401"`).
    #[serde(default)]
    pub paired_via: Option<String>,
}

/// Persisted Desktop peer connection stored on Android (or a client peer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerConfigRecord {
    /// Advertised peer base URL (e.g. `https://100.64.0.5:17443`).
    pub peer_url: String,
    /// Local client device UUID.
    pub device_id: String,
    /// Local client device name.
    pub device_name: String,
    /// Decrypted bearer device token.
    pub device_token: String,
    /// Dedicated transport key separate from `device_token` for AEAD peer payloads.
    #[serde(default)]
    pub transport_key: Option<String>,
    /// Pinned SHA-256 certificate fingerprint (base64url) of the peer TLS server.
    #[serde(default)]
    pub cert_sha256: Option<String>,
    /// Embedded `iroh` P2P endpoint ID (`EndpointId`) of the paired peer.
    #[serde(default)]
    pub iroh_node_id: Option<String>,
    /// Optional `iroh` home relay URL hint of the paired peer.
    #[serde(default)]
    pub iroh_relay_url: Option<String>,
    /// RFC 3339 timestamp of the last successful catalog sync.
    pub last_sync_at: Option<String>,
}

/// Portable device roster entry exchanged inside [`CatalogSnapshot`] so all
/// peers in a mesh see the full paired-device list without sharing bearer tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncPairedDeviceEntry {
    /// Stable UUID (or `desktop:<name>` identifier) of the paired peer.
    pub device_id: String,
    /// Human-readable device label.
    pub device_name: String,
    /// RFC 3339 timestamp when first paired.
    pub created_at: String,
    /// RFC 3339 timestamp of the last authenticated activity or revocation.
    pub last_seen_at: Option<String>,
    /// Whether access has been revoked anywhere in the mesh.
    pub revoked: bool,
    /// Provenance label explaining how this device joined the mesh.
    #[serde(default)]
    pub paired_via: Option<String>,
}

/// Portable encrypted-catalog snapshot exchanged between Desktop and Android peers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    /// Snapshot wire version (`1`).
    pub schema_version: u32,
    /// RFC 3339 timestamp when exported.
    pub exported_at: String,
    /// Volumes metadata (only sealed `encrypted_meta`, salts, fingerprints).
    pub volumes: Vec<SyncVolumeEntry>,
    /// Folder hierarchy keyed by `uuid`.
    pub folders: Vec<SyncFolderEntry>,
    /// Logical files with versions, chunks, and provider-mapped shards.
    pub files: Vec<SyncFileEntry>,
    /// Deletion tombstones (`volume`, `folder`, `file`).
    pub tombstones: Vec<SyncTombstoneEntry>,
    /// Paired-device roster synchronized across the mesh (tokens excluded).
    #[serde(default)]
    pub paired_devices: Vec<SyncPairedDeviceEntry>,
}

/// Portable encrypted recovery kit attached to a volume snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncRecoveryKitEntry {
    /// Base64 AES-GCM wrapped VMK.
    pub wrapped_vmk_b64: String,
    /// Base64 16-byte recovery salt.
    pub salt_b64: String,
    /// Creation timestamp (RFC 3339).
    pub created_at: String,
}

/// Sync representation of a [`Volumes`](crate) row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncVolumeEntry {
    /// Volume UUID.
    pub id: String,
    /// Display name (or sealed placeholder for v3).
    pub name: String,
    /// Description.
    pub description: String,
    /// Base64 SHA-256 fingerprint.
    pub master_key_fingerprint: String,
    /// Base64 KDF salt.
    pub kdf_salt: String,
    /// Crypto envelope version (`1`, `2`, `3`).
    pub crypto_version: i64,
    /// `"standard"` or `"enterprise"`.
    pub volume_type: String,
    /// Stable cross-device provider sync key (when Enterprise `1+0`).
    pub target_provider_sync_key: Option<String>,
    /// `K`.
    pub default_data_shards: i64,
    /// `M`.
    pub default_parity_shards: i64,
    /// Base64 v3 sealed volume metadata envelope.
    pub encrypted_meta_b64: Option<String>,
    /// Optional zero-knowledge recovery kit bound to this vault.
    #[serde(default)]
    pub recovery_kit: Option<SyncRecoveryKitEntry>,
    /// Creation timestamp (RFC 3339).
    pub created_at: String,
    /// Mutation timestamp (RFC 3339).
    pub updated_at: String,
}

/// Sync representation of a folder keyed by UUID.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncFolderEntry {
    /// Stable folder UUID.
    pub uuid: String,
    /// Owning volume id.
    pub volume_id: String,
    /// Parent folder UUID (`None` = root).
    pub parent_uuid: Option<String>,
    /// Display name (or placeholder for v3).
    pub name: String,
    /// Base64 v3 sealed folder envelope.
    pub encrypted_meta_b64: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Mutation timestamp.
    pub updated_at: String,
}

/// Sync representation of a logical file plus versions, chunks, and shards.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncFileEntry {
    /// Stable file UUID.
    pub uuid: String,
    /// Owning volume id.
    pub volume_id: String,
    /// Containing folder UUID (`None` = root).
    pub folder_uuid: Option<String>,
    /// Display name (or placeholder for v3).
    pub name: String,
    /// Plaintext byte size.
    pub size_bytes: i64,
    /// MIME type.
    pub mime_type: String,
    /// Thumbnail reference string.
    pub thumbnail_ref: Option<String>,
    /// Content fingerprint.
    pub fingerprint: Option<String>,
    /// Legacy plaintext JSON media metadata.
    pub media_metadata: Option<String>,
    /// Base64 v3 sealed `{ name, mime_type, media_metadata }` envelope.
    pub encrypted_meta_b64: Option<String>,
    /// Non-empty conflict label if this row preserves a conflicted edit.
    #[serde(default)]
    pub conflict_label: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Mutation timestamp.
    pub updated_at: String,
    /// File versions & chunk layouts.
    pub versions: Vec<SyncFileVersionEntry>,
}

/// Sync representation of a `file_versions` row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncFileVersionEntry {
    /// Monotonic version number.
    pub version: i64,
    /// Plaintext size in bytes.
    pub size_bytes: i64,
    /// Envelope version.
    pub crypto_version: i64,
    /// Base64 wrapped DEK.
    pub wrapped_dek_b64: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Chunks in this version.
    pub chunks: Vec<SyncChunkEntry>,
}

/// Sync representation of a `chunks` row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncChunkEntry {
    /// Zero-based chunk index.
    pub chunk_index: i64,
    /// Configured chunk size.
    pub chunk_size: i64,
    /// Plaintext byte length.
    pub plain_size: i64,
    /// Encrypted byte length.
    pub cipher_size: i64,
    /// `K`.
    pub data_shards: i64,
    /// `M`.
    pub parity_shards: i64,
    /// Codec tag (`leopard_simd` or `vandermonde_legacy`).
    pub rs_codec: String,
    /// Shard placements referencing `provider_sync_key`.
    pub shards: Vec<SyncShardEntry>,
}

/// Sync representation of a `shards` row using cross-device `provider_sync_key`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncShardEntry {
    /// Shard ordinal (`0..K+M`).
    pub shard_index: i64,
    /// Stable cross-device provider sync key.
    pub provider_sync_key: String,
    /// Provider-assigned file key/id.
    pub provider_file_id: String,
    /// Base64 32-byte BLAKE3 digest.
    pub blake3_hash_b64: Option<String>,
    /// Shard status (`pending`, `healthy`, `missing`, `corrupted`).
    pub status: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Update timestamp.
    pub updated_at: String,
}

/// Sync tombstone marking an entity deletion across peers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncTombstoneEntry {
    /// `"volume"`, `"folder"`, or `"file"`.
    pub entity_type: String,
    /// Volume id, folder UUID, or file UUID.
    pub entity_uuid: String,
    /// Deletion timestamp (RFC 3339).
    pub deleted_at: String,
}

/// Counts returned after merging an incoming [`CatalogSnapshot`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogMergeStats {
    /// Volumes inserted or updated.
    pub volumes_upserted: usize,
    /// Folders inserted or updated.
    pub folders_upserted: usize,
    /// Files inserted or updated.
    pub files_upserted: usize,
    /// Entities deleted from incoming tombstones.
    pub tombstones_applied: usize,
    /// Divergent edits preserved as sibling conflict copies.
    #[serde(default)]
    pub conflicts_created: usize,
}

fn opt_b64_encode(bytes: Option<&[u8]>) -> Option<String> {
    bytes.map(|b| B64.encode(b))
}

fn opt_b64_decode(s: Option<&str>) -> Result<Option<Vec<u8>>, StoreError> {
    match s {
        Some(raw) => B64
            .decode(raw)
            .map(Some)
            .map_err(|e| StoreError::CorruptData(format!("invalid sync base64 blob: {e}"))),
        None => Ok(None),
    }
}

fn dt_is_newer(incoming: &str, existing: &str) -> bool {
    match (
        chrono::DateTime::parse_from_rfc3339(incoming),
        chrono::DateTime::parse_from_rfc3339(existing),
    ) {
        (Ok(a), Ok(b)) => a > b,
        _ => incoming > existing,
    }
}

impl AetherStore {
    // ---------------------------------------------------------------------
    // Paired device registry (used by Desktop Peer Server)
    // ---------------------------------------------------------------------

    /// Register or re-pair an authenticated peer device using SHA-256 hex `token_hash`.
    pub async fn register_paired_device(
        &self,
        device_id: &str,
        device_name: &str,
        token_hash: &str,
    ) -> Result<PairedDeviceRecord, StoreError> {
        self.register_paired_device_with_via(device_id, device_name, token_hash, None)
            .await
    }

    /// Register or re-pair an authenticated peer device while recording its pairing origin (`paired_via`).
    pub async fn register_paired_device_with_via(
        &self,
        device_id: &str,
        device_name: &str,
        token_hash: &str,
        paired_via: Option<&str>,
    ) -> Result<PairedDeviceRecord, StoreError> {
        self.register_paired_device_full(device_id, device_name, token_hash, paired_via, None)
            .await
    }

    /// Register or re-pair an authenticated peer device with a separate sealed transport key.
    pub async fn register_paired_device_full(
        &self,
        device_id: &str,
        device_name: &str,
        token_hash: &str,
        paired_via: Option<&str>,
        transport_key: Option<&str>,
    ) -> Result<PairedDeviceRecord, StoreError> {
        let now = now_rfc3339();
        let sealed_tk = match transport_key.filter(|k| !k.trim().is_empty()) {
            Some(tk) => Some(seal_provider_config(self.wrapping_key(), tk.as_bytes())?),
            None => None,
        };
        sqlx::query(
            "INSERT INTO paired_devices (device_id, device_name, token_hash, created_at, last_seen_at, revoked, paired_via, sealed_transport_key)
             VALUES (?, ?, ?, ?, ?, 0, ?, ?)
             ON CONFLICT(device_id) DO UPDATE SET
                 device_name = excluded.device_name,
                 token_hash = excluded.token_hash,
                 last_seen_at = excluded.last_seen_at,
                 revoked = 0,
                 paired_via = COALESCE(excluded.paired_via, paired_devices.paired_via),
                 sealed_transport_key = COALESCE(excluded.sealed_transport_key, paired_devices.sealed_transport_key)",
        )
        .bind(device_id)
        .bind(device_name)
        .bind(token_hash)
        .bind(&now)
        .bind(&now)
        .bind(paired_via)
        .bind(sealed_tk)
        .execute(&self.pool)
        .await?;
        Ok(PairedDeviceRecord {
            device_id: device_id.to_owned(),
            device_name: device_name.to_owned(),
            created_at: now.clone(),
            last_seen_at: Some(now),
            revoked: false,
            paired_via: paired_via.map(ToOwned::to_owned),
        })
    }

    /// Verify a bearer token SHA-256 hash against active (non-revoked) paired devices.
    pub async fn verify_paired_device_token(
        &self,
        token_hash: &str,
    ) -> Result<Option<PairedDeviceRecord>, StoreError> {
        Ok(self
            .verify_paired_device_token_with_key(token_hash)
            .await?
            .map(|(rec, _)| rec))
    }

    /// Verify a bearer token SHA-256 hash and also unwrap the device's separate transport key if present.
    pub async fn verify_paired_device_token_with_key(
        &self,
        token_hash: &str,
    ) -> Result<Option<(PairedDeviceRecord, Option<Zeroizing<String>>)>, StoreError> {
        if token_hash.trim().is_empty() || token_hash.starts_with("__roster__:") {
            return Ok(None);
        }
        let row = sqlx::query(
            "SELECT device_id, device_name, created_at, last_seen_at, revoked, paired_via, sealed_transport_key
             FROM paired_devices
             WHERE token_hash = ? AND token_hash != '' AND token_hash NOT LIKE '__roster__:%' AND revoked = 0",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(r) => {
                let revoked_int: i64 = r.try_get("revoked")?;
                let sealed_tk: Option<Vec<u8>> = r.try_get("sealed_transport_key").ok().flatten();
                let transport_key = match sealed_tk {
                    Some(blob) if !blob.is_empty() => {
                        let raw = open_provider_config(self.wrapping_key(), &blob)?;
                        let s = String::from_utf8(raw.to_vec()).map_err(|e| {
                            StoreError::CorruptData(format!("invalid peer transport key utf8: {e}"))
                        })?;
                        Some(Zeroizing::new(s))
                    }
                    _ => None,
                };
                Ok(Some((
                    PairedDeviceRecord {
                        device_id: r.try_get("device_id")?,
                        device_name: r.try_get("device_name")?,
                        created_at: r.try_get("created_at")?,
                        last_seen_at: r.try_get("last_seen_at")?,
                        revoked: revoked_int != 0,
                        paired_via: r.try_get("paired_via").ok().flatten(),
                    },
                    transport_key,
                )))
            }
            None => Ok(None),
        }
    }

    /// Update `last_seen_at` for an active paired device.
    pub async fn touch_paired_device(&self, device_id: &str) -> Result<(), StoreError> {
        let now = now_rfc3339();
        sqlx::query("UPDATE paired_devices SET last_seen_at = ? WHERE device_id = ?")
            .bind(&now)
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// List all paired devices (newest first).
    pub async fn list_paired_devices(&self) -> Result<Vec<PairedDeviceRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT device_id, device_name, created_at, last_seen_at, revoked, paired_via
             FROM paired_devices
             ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let revoked_int: i64 = r.try_get("revoked")?;
            out.push(PairedDeviceRecord {
                device_id: r.try_get("device_id")?,
                device_name: r.try_get("device_name")?,
                created_at: r.try_get("created_at")?,
                last_seen_at: r.try_get("last_seen_at")?,
                revoked: revoked_int != 0,
                paired_via: r.try_get("paired_via").ok().flatten(),
            });
        }
        Ok(out)
    }

    /// Revoke a paired device so future requests using its token are rejected.
    pub async fn revoke_paired_device(&self, device_id: &str) -> Result<(), StoreError> {
        let now = now_rfc3339();
        sqlx::query("UPDATE paired_devices SET revoked = 1, last_seen_at = ? WHERE device_id = ?")
            .bind(&now)
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Android / client peer_config persistence
    // ---------------------------------------------------------------------

    /// Persist the paired Desktop URL, sealed bearer token, transport key, and TLS pin on the client device.
    pub async fn save_peer_config(&self, cfg: &PeerConfigRecord) -> Result<(), StoreError> {
        let sealed = seal_provider_config(self.wrapping_key(), cfg.device_token.as_bytes())?;
        let sealed_tk = match cfg.transport_key.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(tk) => Some(seal_provider_config(self.wrapping_key(), tk.as_bytes())?),
            None => None,
        };
        sqlx::query(
            "INSERT INTO peer_config (id, peer_url, device_id, device_name, encrypted_token, encrypted_transport_key, cert_sha256, iroh_node_id, iroh_relay_url, last_sync_at)
             VALUES (1, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 peer_url = excluded.peer_url,
                 device_id = excluded.device_id,
                 device_name = excluded.device_name,
                 encrypted_token = excluded.encrypted_token,
                 encrypted_transport_key = COALESCE(excluded.encrypted_transport_key, peer_config.encrypted_transport_key),
                 cert_sha256 = COALESCE(excluded.cert_sha256, peer_config.cert_sha256),
                 iroh_node_id = COALESCE(excluded.iroh_node_id, peer_config.iroh_node_id),
                 iroh_relay_url = COALESCE(excluded.iroh_relay_url, peer_config.iroh_relay_url),
                 last_sync_at = excluded.last_sync_at",
        )
        .bind(&cfg.peer_url)
        .bind(&cfg.device_id)
        .bind(&cfg.device_name)
        .bind(sealed)
        .bind(sealed_tk)
        .bind(&cfg.cert_sha256)
        .bind(&cfg.iroh_node_id)
        .bind(&cfg.iroh_relay_url)
        .bind(&cfg.last_sync_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Load the persisted Desktop peer connection, if paired.
    pub async fn load_peer_config(&self) -> Result<Option<PeerConfigRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT peer_url, device_id, device_name, encrypted_token, encrypted_transport_key, cert_sha256, iroh_node_id, iroh_relay_url, last_sync_at
             FROM peer_config
             WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let sealed: Vec<u8> = r.try_get("encrypted_token")?;
        let token_bytes = open_provider_config(self.wrapping_key(), &sealed)?;
        let device_token = String::from_utf8(token_bytes.to_vec())
            .map_err(|e| StoreError::CorruptData(format!("invalid peer token utf8: {e}")))?;
        let sealed_tk: Option<Vec<u8>> = r
            .try_get("encrypted_transport_key")
            .ok()
            .flatten();
        let transport_key = match sealed_tk {
            Some(blob) if !blob.is_empty() => {
                let raw = open_provider_config(self.wrapping_key(), &blob)?;
                Some(String::from_utf8(raw.to_vec()).map_err(|e| {
                    StoreError::CorruptData(format!("invalid peer transport key utf8: {e}"))
                })?)
            }
            _ => None,
        };
        Ok(Some(PeerConfigRecord {
            peer_url: r.try_get("peer_url")?,
            device_id: r.try_get("device_id")?,
            device_name: r.try_get("device_name")?,
            device_token,
            transport_key,
            cert_sha256: r.try_get("cert_sha256").ok().flatten(),
            iroh_node_id: r.try_get("iroh_node_id").ok().flatten(),
            iroh_relay_url: r.try_get("iroh_relay_url").ok().flatten(),
            last_sync_at: r.try_get("last_sync_at")?,
        }))
    }

    /// Load the encrypted serialized TLS identity blob for this node, if initialized.
    pub async fn load_sealed_node_tls(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
        let row = sqlx::query("SELECT encrypted_identity FROM local_node_tls WHERE id = 1")
            .fetch_optional(&self.pool)
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let sealed: Vec<u8> = r.try_get("encrypted_identity")?;
        let plain = open_provider_config(self.wrapping_key(), &sealed)?;
        Ok(Some(plain))
    }

    /// Persist the encrypted serialized TLS identity blob for this node.
    pub async fn save_sealed_node_tls(&self, plain_json: &[u8]) -> Result<(), StoreError> {
        let sealed = seal_provider_config(self.wrapping_key(), plain_json)?;
        sqlx::query(
            "INSERT INTO local_node_tls (id, encrypted_identity)
             VALUES (1, ?)
             ON CONFLICT(id) DO UPDATE SET encrypted_identity = excluded.encrypted_identity",
        )
        .bind(sealed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Load the sealed 32-byte `iroh` node secret key, if initialized.
    pub async fn load_sealed_iroh_secret_key(&self) -> Result<Option<[u8; 32]>, StoreError> {
        let row = sqlx::query("SELECT encrypted_key FROM local_node_iroh WHERE id = 1")
            .fetch_optional(&self.pool)
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let sealed: Vec<u8> = r.try_get("encrypted_key")?;
        let plain = open_provider_config(self.wrapping_key(), &sealed)?;
        let key: [u8; 32] = plain.as_slice().try_into().map_err(|_| {
            StoreError::CorruptData("sealed iroh secret key must be 32 bytes".into())
        })?;
        Ok(Some(key))
    }

    /// Persist the sealed 32-byte `iroh` node secret key for this device.
    pub async fn save_sealed_iroh_secret_key(&self, secret: &[u8; 32]) -> Result<(), StoreError> {
        let sealed = seal_provider_config(self.wrapping_key(), secret)?;
        sqlx::query(
            "INSERT INTO local_node_iroh (id, encrypted_key)
             VALUES (1, ?)
             ON CONFLICT(id) DO UPDATE SET encrypted_key = excluded.encrypted_key",
        )
        .bind(sealed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Update `last_sync_at` on `peer_config`.
    pub async fn update_peer_last_sync(&self, timestamp: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE peer_config SET last_sync_at = ? WHERE id = 1")
            .bind(timestamp)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Backfill or refresh `iroh_node_id` / `iroh_relay_url` on `peer_config`.
    pub async fn update_peer_iroh(
        &self,
        iroh_node_id: Option<&str>,
        iroh_relay_url: Option<&str>,
    ) -> Result<(), StoreError> {
        let nid = iroh_node_id.map(str::trim).filter(|s| !s.is_empty());
        let rurl = iroh_relay_url.map(str::trim).filter(|s| !s.is_empty());
        if nid.is_none() && rurl.is_none() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE peer_config
             SET iroh_node_id = COALESCE(?, iroh_node_id),
                 iroh_relay_url = COALESCE(?, iroh_relay_url)
             WHERE id = 1",
        )
        .bind(nid)
        .bind(rurl)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Clear `peer_config` (unpair client from Desktop).
    pub async fn clear_peer_config(&self) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM peer_config WHERE id = 1")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Provider sync keys & synced provider upsert
    // ---------------------------------------------------------------------

    /// Ensure every row in `user_providers` has a stable non-null `sync_key` and return `id -> sync_key`.
    pub async fn ensure_provider_sync_keys(&self) -> Result<HashMap<i64, String>, StoreError> {
        let rows = sqlx::query("SELECT id, sync_key FROM user_providers ORDER BY id ASC")
            .fetch_all(&self.pool)
            .await?;
        let mut map = HashMap::with_capacity(rows.len());
        for r in rows {
            let id: i64 = r.try_get("id")?;
            let existing: Option<String> = r.try_get("sync_key")?;
            let key = match existing.filter(|s| !s.is_empty()) {
                Some(k) => k,
                None => {
                    let generated = Uuid::new_v4().to_string();
                    sqlx::query("UPDATE user_providers SET sync_key = ? WHERE id = ?")
                        .bind(&generated)
                        .bind(id)
                        .execute(&self.pool)
                        .await?;
                    generated
                }
            };
            map.insert(id, key);
        }
        Ok(map)
    }

    /// Export all local providers paired with their stable `sync_key` and decrypted config JSON.
    pub async fn export_providers_with_sync_keys(
        &self,
    ) -> Result<Vec<(UserProvider, String, Zeroizing<Vec<u8>>)>, StoreError> {
        let sync_map = self.ensure_provider_sync_keys().await?;
        let providers = self.list_providers().await?;
        let mut out = Vec::with_capacity(providers.len());
        for p in providers {
            let sync_key = sync_map
                .get(&p.id)
                .cloned()
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let plain = open_provider_config(self.wrapping_key(), &p.encrypted_config)?;
            out.push((p, sync_key, plain));
        }
        Ok(out)
    }

    /// Insert or update a synced provider keyed by its stable `sync_key`.
    pub async fn upsert_synced_provider(
        &self,
        sync_key: &str,
        kind: ProviderKind,
        display_name: &str,
        config_json: &[u8],
    ) -> Result<i64, StoreError> {
        self.upsert_synced_provider_scoped(None, sync_key, kind, display_name, config_json)
            .await
    }

    /// Insert or update a synced provider with provenance validation and kind/endpoint immutability.
    ///
    /// When `caller_origin` is `Some(device_id)` (authenticated peer sync):
    /// - Rejects `Local` providers or switching `provider_kind`.
    /// - Prevents overriding existing locally-created providers or providers owned by another peer
    ///   with modified credentials/endpoints (`RemotePeer.base_url`, `cert_sha256`, or S3/OAuth).
    pub async fn upsert_synced_provider_scoped(
        &self,
        caller_origin: Option<&str>,
        sync_key: &str,
        kind: ProviderKind,
        display_name: &str,
        config_json: &[u8],
    ) -> Result<i64, StoreError> {
        if sync_key.trim().is_empty() {
            return Err(StoreError::Conflict("sync_key must not be empty".into()));
        }
        let incoming_val: serde_json::Value = serde_json::from_slice(config_json)?;
        let incoming_type = incoming_val
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if incoming_type == "local" || kind == ProviderKind::Local {
            return Err(StoreError::Conflict(
                "cannot inject Local filesystem provider over peer sync".into(),
            ));
        }

        let incoming_base_url = incoming_val
            .get("base_url")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_end_matches('/').to_owned());
        let incoming_cert_sha = incoming_val
            .get("cert_sha256")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_owned());
        let incoming_iroh_node_id = incoming_val
            .get("iroh_node_id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_owned());

        let sealed = seal_provider_config(self.wrapping_key(), config_json)?;
        let now = now_rfc3339();
        let existing: Option<(i64, String, Vec<u8>, Option<String>)> = sqlx::query_as(
            "SELECT id, provider_kind, encrypted_config, origin_device_id
             FROM user_providers
             WHERE sync_key = ?",
        )
        .bind(sync_key)
        .fetch_optional(&self.pool)
        .await?;

        if let Some((id, existing_kind, existing_enc, existing_origin)) = existing {
            if existing_kind == "local" {
                return Ok(id);
            }
            let want_kind = provider_kind_str(kind);
            if existing_kind != want_kind {
                return Err(StoreError::Conflict(format!(
                    "peer sync cannot change provider kind of {sync_key} from {existing_kind} to {want_kind}"
                )));
            }

            if let Some(caller) = caller_origin {
                let existing_plain = open_provider_config(self.wrapping_key(), &existing_enc)?;
                let existing_val: serde_json::Value =
                    serde_json::from_slice(&existing_plain).unwrap_or(serde_json::Value::Null);

                // Locally owned cloud/S3 providers (`origin_device_id IS NULL`) cannot be hijacked by peers.
                let is_owner = existing_origin.as_deref() == Some(caller);
                if !is_owner {
                    if kind != ProviderKind::Peer {
                        // Do not allow a non-owner peer to overwrite cloud credentials or custom endpoints.
                        if existing_val != incoming_val {
                            return Err(StoreError::Conflict(format!(
                                "peer {caller} is not owner of cloud provider {sync_key}"
                            )));
                        }
                        return Ok(id);
                    }
                    let existing_base = existing_val
                        .get("base_url")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().trim_end_matches('/'));
                    let existing_cert = existing_val
                        .get("cert_sha256")
                        .and_then(|v| v.as_str())
                        .map(str::trim);
                    let existing_iroh = existing_val
                        .get("iroh_node_id")
                        .and_then(|v| v.as_str())
                        .map(str::trim);
                    if existing_base != incoming_base_url.as_deref() {
                        return Err(StoreError::Conflict(format!(
                            "peer {caller} cannot redirect RemotePeer base_url for {sync_key}"
                        )));
                    }
                    if existing_cert.is_some() && existing_cert != incoming_cert_sha.as_deref() {
                        return Err(StoreError::Conflict(format!(
                            "peer {caller} cannot alter pinned TLS certificate for {sync_key}"
                        )));
                    }
                    if existing_iroh.is_some() && existing_iroh != incoming_iroh_node_id.as_deref() {
                        return Err(StoreError::Conflict(format!(
                            "peer {caller} cannot alter iroh_node_id for {sync_key}"
                        )));
                    }
                }
            }

            sqlx::query(
                "UPDATE user_providers
                 SET provider_kind = ?, display_name = ?, encrypted_config = ?, updated_at = ?,
                     origin_device_id = COALESCE(origin_device_id, ?)
                 WHERE id = ?",
            )
            .bind(want_kind)
            .bind(display_name)
            .bind(sealed)
            .bind(&now)
            .bind(caller_origin)
            .bind(id)
            .execute(&self.pool)
            .await?;
            Ok(id)
        } else {
            let res = sqlx::query(
                "INSERT INTO user_providers (
                    provider_kind, display_name, encrypted_config, status,
                    ewma_latency_ms, last_checked_at, created_at, updated_at, sync_key, origin_device_id
                 ) VALUES (?, ?, ?, 'unknown', NULL, NULL, ?, ?, ?, ?)",
            )
            .bind(provider_kind_str(kind))
            .bind(display_name)
            .bind(sealed)
            .bind(&now)
            .bind(&now)
            .bind(sync_key)
            .bind(caller_origin)
            .execute(&self.pool)
            .await?;
            Ok(res.last_insert_rowid())
        }
    }

    // ---------------------------------------------------------------------
    // Full encrypted catalog snapshot export & transactional merge
    // ---------------------------------------------------------------------

    /// Export all encrypted catalog metadata, chunk/shard pointers, and tombstones.
    pub async fn export_catalog_snapshot(&self) -> Result<CatalogSnapshot, StoreError> {
        let provider_keys = self.ensure_provider_sync_keys().await?;

        let kit_rows = sqlx::query("SELECT volume_id, wrapped_vmk, salt, created_at FROM recovery_kits")
            .fetch_all(&self.pool)
            .await?;
        let mut recovery_kits_map: HashMap<String, SyncRecoveryKitEntry> =
            HashMap::with_capacity(kit_rows.len());
        for kr in kit_rows {
            let vol_id: String = kr.try_get("volume_id")?;
            let wrapped: Vec<u8> = kr.try_get("wrapped_vmk")?;
            let salt: Vec<u8> = kr.try_get("salt")?;
            let created_at: String = kr.try_get("created_at")?;
            recovery_kits_map.insert(
                vol_id,
                SyncRecoveryKitEntry {
                    wrapped_vmk_b64: B64.encode(wrapped),
                    salt_b64: B64.encode(salt),
                    created_at,
                },
            );
        }

        let volume_rows = sqlx::query("SELECT * FROM volumes ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await?;
        let mut volumes = Vec::with_capacity(volume_rows.len());
        for r in volume_rows {
            let id: String = r.try_get("id")?;
            let target_id: Option<i64> = r.try_get("target_provider_id")?;
            let meta: Option<Vec<u8>> = r.try_get("encrypted_meta")?;
            volumes.push(SyncVolumeEntry {
                id: id.clone(),
                name: r.try_get("name")?,
                description: r.try_get("description")?,
                master_key_fingerprint: r.try_get("master_key_fingerprint")?,
                kdf_salt: r.try_get("kdf_salt")?,
                crypto_version: r.try_get("crypto_version")?,
                volume_type: r.try_get("volume_type")?,
                target_provider_sync_key: target_id.and_then(|pid| provider_keys.get(&pid).cloned()),
                default_data_shards: r.try_get("default_data_shards")?,
                default_parity_shards: r.try_get("default_parity_shards")?,
                encrypted_meta_b64: opt_b64_encode(meta.as_deref()),
                recovery_kit: recovery_kits_map.remove(&id),
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
            });
        }

        let folder_rows = sqlx::query("SELECT * FROM folders ORDER BY id ASC")
            .fetch_all(&self.pool)
            .await?;
        let mut folder_id_to_uuid = HashMap::with_capacity(folder_rows.len());
        for r in &folder_rows {
            let id: i64 = r.try_get("id")?;
            let uuid: String = r.try_get("uuid")?;
            folder_id_to_uuid.insert(id, uuid);
        }
        let mut folders = Vec::with_capacity(folder_rows.len());
        for r in folder_rows {
            let parent_id: Option<i64> = r.try_get("parent_id")?;
            let meta: Option<Vec<u8>> = r.try_get("encrypted_meta")?;
            folders.push(SyncFolderEntry {
                uuid: r.try_get("uuid")?,
                volume_id: r.try_get("volume_id")?,
                parent_uuid: parent_id.and_then(|pid| folder_id_to_uuid.get(&pid).cloned()),
                name: r.try_get("name")?,
                encrypted_meta_b64: opt_b64_encode(meta.as_deref()),
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
            });
        }

        let file_rows = sqlx::query("SELECT * FROM files ORDER BY id ASC")
            .fetch_all(&self.pool)
            .await?;
        let version_rows =
            sqlx::query("SELECT * FROM file_versions ORDER BY file_id ASC, version ASC")
                .fetch_all(&self.pool)
                .await?;
        let chunk_rows =
            sqlx::query("SELECT * FROM chunks ORDER BY file_version_id ASC, chunk_index ASC")
                .fetch_all(&self.pool)
                .await?;
        let shard_rows = sqlx::query(
            "SELECT * FROM shards
             WHERE status != 'pending' AND provider_file_id != 'pending'
             ORDER BY chunk_id ASC, shard_index ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        let mut shards_by_chunk: HashMap<i64, Vec<SyncShardEntry>> = HashMap::new();
        for r in shard_rows {
            let chunk_id: i64 = r.try_get("chunk_id")?;
            let provider_id: i64 = r.try_get("provider_id")?;
            let Some(provider_sync_key) = provider_keys.get(&provider_id).cloned() else {
                continue;
            };
            let hash: Option<Vec<u8>> = r.try_get("blake3_hash")?;
            shards_by_chunk.entry(chunk_id).or_default().push(SyncShardEntry {
                shard_index: r.try_get("shard_index")?,
                provider_sync_key,
                provider_file_id: r.try_get("provider_file_id")?,
                blake3_hash_b64: opt_b64_encode(hash.as_deref()),
                status: r.try_get("status")?,
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
            });
        }

        let mut chunks_by_version: HashMap<i64, Vec<SyncChunkEntry>> = HashMap::new();
        for r in chunk_rows {
            let chunk_id: i64 = r.try_get("id")?;
            let file_version_id: i64 = r.try_get("file_version_id")?;
            chunks_by_version
                .entry(file_version_id)
                .or_default()
                .push(SyncChunkEntry {
                    chunk_index: r.try_get("chunk_index")?,
                    chunk_size: r.try_get("chunk_size")?,
                    plain_size: r.try_get("plain_size")?,
                    cipher_size: r.try_get("cipher_size")?,
                    data_shards: r.try_get("data_shards")?,
                    parity_shards: r.try_get("parity_shards")?,
                    rs_codec: r.try_get("rs_codec")?,
                    shards: shards_by_chunk.remove(&chunk_id).unwrap_or_default(),
                });
        }

        let mut versions_by_file: HashMap<i64, Vec<SyncFileVersionEntry>> = HashMap::new();
        for r in version_rows {
            let version_id: i64 = r.try_get("id")?;
            let file_id: i64 = r.try_get("file_id")?;
            let wrapped_dek: Option<Vec<u8>> = r.try_get("wrapped_dek")?;
            versions_by_file
                .entry(file_id)
                .or_default()
                .push(SyncFileVersionEntry {
                    version: r.try_get("version")?,
                    size_bytes: r.try_get("size_bytes")?,
                    crypto_version: r.try_get("crypto_version")?,
                    wrapped_dek_b64: opt_b64_encode(wrapped_dek.as_deref()),
                    created_at: r.try_get("created_at")?,
                    chunks: chunks_by_version.remove(&version_id).unwrap_or_default(),
                });
        }

        let mut files = Vec::with_capacity(file_rows.len());
        for r in file_rows {
            let file_id: i64 = r.try_get("id")?;
            let folder_id: Option<i64> = r.try_get("folder_id")?;
            let meta: Option<Vec<u8>> = r.try_get("encrypted_meta")?;
            files.push(SyncFileEntry {
                uuid: r.try_get("uuid")?,
                volume_id: r.try_get("volume_id")?,
                folder_uuid: folder_id.and_then(|fid| folder_id_to_uuid.get(&fid).cloned()),
                name: r.try_get("name")?,
                size_bytes: r.try_get("size_bytes")?,
                mime_type: r.try_get("mime_type")?,
                thumbnail_ref: r.try_get("thumbnail_ref")?,
                fingerprint: r.try_get("fingerprint")?,
                media_metadata: r.try_get("media_metadata")?,
                encrypted_meta_b64: opt_b64_encode(meta.as_deref()),
                conflict_label: r.try_get("conflict_label").ok().flatten(),
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
                versions: versions_by_file.remove(&file_id).unwrap_or_default(),
            });
        }

        let tomb_rows = sqlx::query(
            "SELECT entity_type, entity_uuid, deleted_at FROM sync_tombstones ORDER BY deleted_at ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut tombstones = Vec::with_capacity(tomb_rows.len());
        for r in tomb_rows {
            tombstones.push(SyncTombstoneEntry {
                entity_type: r.try_get("entity_type")?,
                entity_uuid: r.try_get("entity_uuid")?,
                deleted_at: r.try_get("deleted_at")?,
            });
        }

        let peer_rows = sqlx::query(
            "SELECT device_id, device_name, created_at, last_seen_at, revoked, paired_via
             FROM paired_devices
             ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut paired_devices = Vec::with_capacity(peer_rows.len());
        for r in peer_rows {
            let revoked_int: i64 = r.try_get("revoked")?;
            paired_devices.push(SyncPairedDeviceEntry {
                device_id: r.try_get("device_id")?,
                device_name: r.try_get("device_name")?,
                created_at: r.try_get("created_at")?,
                last_seen_at: r.try_get("last_seen_at")?,
                revoked: revoked_int != 0,
                paired_via: r.try_get("paired_via").ok().flatten(),
            });
        }

        Ok(CatalogSnapshot {
            schema_version: 1,
            exported_at: now_rfc3339(),
            volumes,
            folders,
            files,
            tombstones,
            paired_devices,
        })
    }

    /// Merge an incoming [`CatalogSnapshot`] idempotently inside a single SQLite transaction.
    pub async fn merge_catalog_snapshot(
        &self,
        snapshot: &CatalogSnapshot,
    ) -> Result<CatalogMergeStats, StoreError> {
        let mut stats = CatalogMergeStats::default();
        let provider_sync_to_id: HashMap<String, i64> = self
            .ensure_provider_sync_keys()
            .await?
            .into_iter()
            .map(|(id, k)| (k, id))
            .collect();

        let mut tx = self.pool.begin().await?;

        // 1. Merge incoming tombstones and remove locally superseded entities.
        for t in &snapshot.tombstones {
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT deleted_at FROM sync_tombstones WHERE entity_type = ? AND entity_uuid = ?",
            )
            .bind(&t.entity_type)
            .bind(&t.entity_uuid)
            .fetch_optional(&mut *tx)
            .await?;

            if existing
                .as_deref()
                .map(|cur| dt_is_newer(&t.deleted_at, cur))
                .unwrap_or(true)
            {
                sqlx::query(
                    "INSERT INTO sync_tombstones (entity_type, entity_uuid, deleted_at)
                     VALUES (?, ?, ?)
                     ON CONFLICT(entity_type, entity_uuid) DO UPDATE SET deleted_at = excluded.deleted_at",
                )
                .bind(&t.entity_type)
                .bind(&t.entity_uuid)
                .bind(&t.deleted_at)
                .execute(&mut *tx)
                .await?;
            }

            match t.entity_type.as_str() {
                "file" => {
                    let row = sqlx::query("SELECT id, updated_at FROM files WHERE uuid = ?")
                        .bind(&t.entity_uuid)
                        .fetch_optional(&mut *tx)
                        .await?;
                    if let Some(r) = row {
                        let updated: String = r.try_get("updated_at")?;
                        if !dt_is_newer(&updated, &t.deleted_at) {
                            let id: i64 = r.try_get("id")?;
                            sqlx::query("DELETE FROM files WHERE id = ?")
                                .bind(id)
                                .execute(&mut *tx)
                                .await?;
                            stats.tombstones_applied += 1;
                        }
                    }
                }
                "folder" => {
                    let row = sqlx::query("SELECT id, updated_at FROM folders WHERE uuid = ?")
                        .bind(&t.entity_uuid)
                        .fetch_optional(&mut *tx)
                        .await?;
                    if let Some(r) = row {
                        let updated: String = r.try_get("updated_at")?;
                        if !dt_is_newer(&updated, &t.deleted_at) {
                            let id: i64 = r.try_get("id")?;
                            let deleted = delete_folder_subtree_tx(&mut tx, id).await?;
                            if deleted {
                                stats.tombstones_applied += 1;
                            }
                        }
                    }
                }
                "volume" => {
                    let row = sqlx::query("SELECT updated_at FROM volumes WHERE id = ?")
                        .bind(&t.entity_uuid)
                        .fetch_optional(&mut *tx)
                        .await?;
                    if let Some(r) = row {
                        let updated: String = r.try_get("updated_at")?;
                        if !dt_is_newer(&updated, &t.deleted_at) {
                            sqlx::query("DELETE FROM files WHERE volume_id = ?")
                                .bind(&t.entity_uuid)
                                .execute(&mut *tx)
                                .await?;
                            sqlx::query("UPDATE folders SET parent_id = NULL WHERE volume_id = ?")
                                .bind(&t.entity_uuid)
                                .execute(&mut *tx)
                                .await?;
                            sqlx::query("DELETE FROM folders WHERE volume_id = ?")
                                .bind(&t.entity_uuid)
                                .execute(&mut *tx)
                                .await?;
                            sqlx::query("DELETE FROM volumes WHERE id = ?")
                                .bind(&t.entity_uuid)
                                .execute(&mut *tx)
                                .await?;
                            stats.tombstones_applied += 1;
                        }
                    }
                }
                _ => {}
            }
        }

        // Load full tombstone lookup map after merging tombstones.
        let tomb_rows =
            sqlx::query("SELECT entity_type, entity_uuid, deleted_at FROM sync_tombstones")
                .fetch_all(&mut *tx)
                .await?;
        let mut tombstones_map: HashMap<(String, String), String> = HashMap::new();
        for r in tomb_rows {
            let et: String = r.try_get("entity_type")?;
            let eu: String = r.try_get("entity_uuid")?;
            let da: String = r.try_get("deleted_at")?;
            tombstones_map.insert((et, eu), da);
        }

        // 2. Merge volumes.
        for v in &snapshot.volumes {
            if let Some(del_at) = tombstones_map.get(&("volume".into(), v.id.clone())) {
                if !dt_is_newer(&v.updated_at, del_at) {
                    continue;
                }
            }
            let target_provider_id = v
                .target_provider_sync_key
                .as_deref()
                .and_then(|k| provider_sync_to_id.get(k).copied());
            let meta_bytes = opt_b64_decode(v.encrypted_meta_b64.as_deref())?;

            let existing = sqlx::query("SELECT updated_at, target_provider_id FROM volumes WHERE id = ?")
                .bind(&v.id)
                .fetch_optional(&mut *tx)
                .await?;

            match existing {
                Some(r) => {
                    let cur_updated: String = r.try_get("updated_at")?;
                    let cur_target: Option<i64> = r.try_get("target_provider_id")?;
                    if dt_is_newer(&v.updated_at, &cur_updated)
                        || (cur_target.is_none() && target_provider_id.is_some())
                    {
                        sqlx::query(
                            "UPDATE volumes
                             SET name = ?, description = ?, volume_type = ?,
                                 target_provider_id = COALESCE(?, target_provider_id),
                                 default_data_shards = ?, default_parity_shards = ?,
                                 encrypted_meta = ?, updated_at = ?
                             WHERE id = ?",
                        )
                        .bind(&v.name)
                        .bind(&v.description)
                        .bind(&v.volume_type)
                        .bind(target_provider_id)
                        .bind(v.default_data_shards)
                        .bind(v.default_parity_shards)
                        .bind(&meta_bytes)
                        .bind(&v.updated_at)
                        .bind(&v.id)
                        .execute(&mut *tx)
                        .await?;
                        stats.volumes_upserted += 1;
                    }
                }
                None => {
                    sqlx::query(
                        "INSERT INTO volumes (
                            id, name, description, master_key_fingerprint, kdf_salt,
                            crypto_version, volume_type, target_provider_id,
                            default_data_shards, default_parity_shards, encrypted_meta,
                            created_at, updated_at
                         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(&v.id)
                    .bind(&v.name)
                    .bind(&v.description)
                    .bind(&v.master_key_fingerprint)
                    .bind(&v.kdf_salt)
                    .bind(v.crypto_version)
                    .bind(&v.volume_type)
                    .bind(target_provider_id)
                    .bind(v.default_data_shards)
                    .bind(v.default_parity_shards)
                    .bind(&meta_bytes)
                    .bind(&v.created_at)
                    .bind(&v.updated_at)
                    .execute(&mut *tx)
                    .await?;
                    stats.volumes_upserted += 1;
                }
            }

            if let Some(ref kit) = v.recovery_kit {
                let wrapped = B64.decode(&kit.wrapped_vmk_b64).map_err(|e| {
                    StoreError::CorruptData(format!("invalid recovery wrapped_vmk b64: {e}"))
                })?;
                let salt = B64.decode(&kit.salt_b64).map_err(|e| {
                    StoreError::CorruptData(format!("invalid recovery salt b64: {e}"))
                })?;
                let existing_kit: Option<String> =
                    sqlx::query_scalar("SELECT created_at FROM recovery_kits WHERE volume_id = ?")
                        .bind(&v.id)
                        .fetch_optional(&mut *tx)
                        .await?;
                if existing_kit
                    .as_deref()
                    .map(|cur| dt_is_newer(&kit.created_at, cur))
                    .unwrap_or(true)
                {
                    sqlx::query(
                        "INSERT INTO recovery_kits (volume_id, wrapped_vmk, salt, created_at)
                         VALUES (?, ?, ?, ?)
                         ON CONFLICT(volume_id) DO UPDATE SET
                             wrapped_vmk = excluded.wrapped_vmk,
                             salt = excluded.salt,
                             created_at = excluded.created_at",
                    )
                    .bind(&v.id)
                    .bind(wrapped)
                    .bind(salt)
                    .bind(&kit.created_at)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }

        // Cache existing folder UUID -> local id.
        let mut folder_uuid_to_id: HashMap<String, i64> = HashMap::new();
        for r in sqlx::query("SELECT id, uuid FROM folders")
            .fetch_all(&mut *tx)
            .await?
        {
            folder_uuid_to_id.insert(r.try_get("uuid")?, r.try_get("id")?);
        }

        // 3. Merge folders in topological waves (parents first).
        let mut pending_folders: Vec<&SyncFolderEntry> = snapshot.folders.iter().collect();
        let mut merged_uuids: HashSet<String> = HashSet::new();
        loop {
            let mut progressed = false;
            let mut next_pending = Vec::new();
            for f in pending_folders {
                if let Some(del_at) = tombstones_map.get(&("folder".into(), f.uuid.clone())) {
                    if !dt_is_newer(&f.updated_at, del_at) {
                        continue;
                    }
                }
                let parent_id = match &f.parent_uuid {
                    Some(pu) => match folder_uuid_to_id.get(pu) {
                        Some(pid) => Some(*pid),
                        None => {
                            next_pending.push(f);
                            continue;
                        }
                    },
                    None => None,
                };
                // Skip orphaned folder if volume doesn't exist locally.
                let vol_exists: Option<String> =
                    sqlx::query_scalar("SELECT id FROM volumes WHERE id = ?")
                        .bind(&f.volume_id)
                        .fetch_optional(&mut *tx)
                        .await?;
                if vol_exists.is_none() {
                    continue;
                }

                let meta_bytes = opt_b64_decode(f.encrypted_meta_b64.as_deref())?;
                if let Some(&existing_id) = folder_uuid_to_id.get(&f.uuid) {
                    let cur_updated: String =
                        sqlx::query_scalar("SELECT updated_at FROM folders WHERE id = ?")
                            .bind(existing_id)
                            .fetch_one(&mut *tx)
                            .await?;
                    if dt_is_newer(&f.updated_at, &cur_updated) {
                        sqlx::query(
                            "UPDATE folders SET parent_id = ?, name = ?, encrypted_meta = ?, updated_at = ?
                             WHERE id = ?",
                        )
                        .bind(parent_id)
                        .bind(&f.name)
                        .bind(&meta_bytes)
                        .bind(&f.updated_at)
                        .bind(existing_id)
                        .execute(&mut *tx)
                        .await?;
                        stats.folders_upserted += 1;
                    }
                } else {
                    let res = sqlx::query(
                        "INSERT INTO folders (uuid, volume_id, parent_id, name, encrypted_meta, created_at, updated_at)
                         VALUES (?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(&f.uuid)
                    .bind(&f.volume_id)
                    .bind(parent_id)
                    .bind(&f.name)
                    .bind(&meta_bytes)
                    .bind(&f.created_at)
                    .bind(&f.updated_at)
                    .execute(&mut *tx)
                    .await?;
                    folder_uuid_to_id.insert(f.uuid.clone(), res.last_insert_rowid());
                    stats.folders_upserted += 1;
                }
                merged_uuids.insert(f.uuid.clone());
                progressed = true;
            }
            pending_folders = next_pending;
            if pending_folders.is_empty() || !progressed {
                break;
            }
        }

        // 4. Merge files, file_versions, chunks, and shards.
        for file in &snapshot.files {
            if let Some(del_at) = tombstones_map.get(&("file".into(), file.uuid.clone())) {
                if !dt_is_newer(&file.updated_at, del_at) {
                    continue;
                }
            }
            let vol_exists: Option<String> =
                sqlx::query_scalar("SELECT id FROM volumes WHERE id = ?")
                    .bind(&file.volume_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if vol_exists.is_none() {
                continue;
            }

            let folder_id = file
                .folder_uuid
                .as_deref()
                .and_then(|u| folder_uuid_to_id.get(u).copied());
            let meta_bytes = opt_b64_decode(file.encrypted_meta_b64.as_deref())?;

            let existing_file = sqlx::query(
                "SELECT id, updated_at, fingerprint FROM files WHERE uuid = ?",
            )
            .bind(&file.uuid)
            .fetch_optional(&mut *tx)
            .await?;

            let file_id = match existing_file {
                Some(r) => {
                    let fid: i64 = r.try_get("id")?;
                    let cur_updated: String = r.try_get("updated_at")?;
                    let cur_fp: Option<String> = r.try_get("fingerprint").ok().flatten();
                    if dt_is_newer(&file.updated_at, &cur_updated) {
                        if let (Some(cfp), Some(ifp)) = (&cur_fp, &file.fingerprint) {
                            if !cfp.is_empty()
                                && !ifp.is_empty()
                                && cfp != ifp
                                && preserve_conflict_copy_tx(&mut tx, fid, &cur_updated).await?
                            {
                                stats.conflicts_created += 1;
                            }
                        }
                        sqlx::query(
                            "UPDATE files
                             SET folder_id = ?, name = ?, size_bytes = ?, mime_type = ?,
                                 thumbnail_ref = ?, fingerprint = ?, media_metadata = ?,
                                 encrypted_meta = ?, conflict_label = COALESCE(?, conflict_label),
                                 updated_at = ?
                             WHERE id = ?",
                        )
                        .bind(folder_id)
                        .bind(&file.name)
                        .bind(file.size_bytes)
                        .bind(&file.mime_type)
                        .bind(&file.thumbnail_ref)
                        .bind(&file.fingerprint)
                        .bind(&file.media_metadata)
                        .bind(&meta_bytes)
                        .bind(&file.conflict_label)
                        .bind(&file.updated_at)
                        .bind(fid)
                        .execute(&mut *tx)
                        .await?;
                        stats.files_upserted += 1;
                    }
                    fid
                }
                None => {
                    let res = sqlx::query(
                        "INSERT INTO files (
                            uuid, volume_id, folder_id, name, size_bytes, mime_type,
                            thumbnail_ref, fingerprint, media_metadata, encrypted_meta,
                            conflict_label, created_at, updated_at
                         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(&file.uuid)
                    .bind(&file.volume_id)
                    .bind(folder_id)
                    .bind(&file.name)
                    .bind(file.size_bytes)
                    .bind(&file.mime_type)
                    .bind(&file.thumbnail_ref)
                    .bind(&file.fingerprint)
                    .bind(&file.media_metadata)
                    .bind(&meta_bytes)
                    .bind(&file.conflict_label)
                    .bind(&file.created_at)
                    .bind(&file.updated_at)
                    .execute(&mut *tx)
                    .await?;
                    stats.files_upserted += 1;
                    res.last_insert_rowid()
                }
            };

            for ver in &file.versions {
                let dek = opt_b64_decode(ver.wrapped_dek_b64.as_deref())?;
                let existing_ver: Option<i64> = sqlx::query_scalar(
                    "SELECT id FROM file_versions WHERE file_id = ? AND version = ?",
                )
                .bind(file_id)
                .bind(ver.version)
                .fetch_optional(&mut *tx)
                .await?;

                let version_id = match existing_ver {
                    Some(vid) => vid,
                    None => sqlx::query(
                        "INSERT INTO file_versions (file_id, version, size_bytes, crypto_version, wrapped_dek, created_at)
                         VALUES (?, ?, ?, ?, ?, ?)",
                    )
                    .bind(file_id)
                    .bind(ver.version)
                    .bind(ver.size_bytes)
                    .bind(ver.crypto_version)
                    .bind(&dek)
                    .bind(&ver.created_at)
                    .execute(&mut *tx)
                    .await?
                    .last_insert_rowid(),
                };

                for chunk in &ver.chunks {
                    let existing_chunk: Option<i64> = sqlx::query_scalar(
                        "SELECT id FROM chunks WHERE file_version_id = ? AND chunk_index = ?",
                    )
                    .bind(version_id)
                    .bind(chunk.chunk_index)
                    .fetch_optional(&mut *tx)
                    .await?;

                    let chunk_id = match existing_chunk {
                        Some(cid) => cid,
                        None => sqlx::query(
                            "INSERT INTO chunks (
                                file_version_id, chunk_index, chunk_size, plain_size,
                                cipher_size, data_shards, parity_shards, rs_codec
                             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                        )
                        .bind(version_id)
                        .bind(chunk.chunk_index)
                        .bind(chunk.chunk_size)
                        .bind(chunk.plain_size)
                        .bind(chunk.cipher_size)
                        .bind(chunk.data_shards)
                        .bind(chunk.parity_shards)
                        .bind(&chunk.rs_codec)
                        .execute(&mut *tx)
                        .await?
                        .last_insert_rowid(),
                    };

                    for shard in &chunk.shards {
                        if shard.status == "pending" || shard.provider_file_id == "pending" {
                            continue;
                        }
                        let Some(&local_provider_id) =
                            provider_sync_to_id.get(&shard.provider_sync_key)
                        else {
                            continue;
                        };
                        let blake3_hash = opt_b64_decode(shard.blake3_hash_b64.as_deref())?;
                        let existing_shard: Option<(i64, String, String, String)> =
                            sqlx::query_as(
                                "SELECT id, status, provider_file_id, updated_at
                                 FROM shards
                                 WHERE chunk_id = ? AND shard_index = ?",
                            )
                            .bind(chunk_id)
                            .bind(shard.shard_index)
                            .fetch_optional(&mut *tx)
                            .await?;

                        if let Some((sid, cur_status, cur_pfid, cur_updated_at)) = existing_shard {
                            let existing_is_healthy =
                                cur_status == "healthy" && cur_pfid != "pending";
                            let incoming_is_healthy =
                                shard.status == "healthy" && shard.provider_file_id != "pending";
                            if existing_is_healthy && !incoming_is_healthy {
                                continue;
                            }
                            let should_update = if !existing_is_healthy && incoming_is_healthy {
                                true
                            } else {
                                shard.updated_at > cur_updated_at
                                    || (shard.updated_at == cur_updated_at
                                        && shard.provider_file_id > cur_pfid)
                            };
                            if !should_update {
                                continue;
                            }
                            sqlx::query(
                                "UPDATE shards
                                 SET provider_id = ?, provider_file_id = ?, blake3_hash = ?,
                                     status = ?, updated_at = ?
                                 WHERE id = ?",
                            )
                            .bind(local_provider_id)
                            .bind(&shard.provider_file_id)
                            .bind(&blake3_hash)
                            .bind(&shard.status)
                            .bind(&shard.updated_at)
                            .bind(sid)
                            .execute(&mut *tx)
                            .await?;
                        } else {
                            sqlx::query(
                                "INSERT INTO shards (
                                    chunk_id, shard_index, provider_id, provider_file_id,
                                    blake3_hash, status, created_at, updated_at
                                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                            )
                            .bind(chunk_id)
                            .bind(shard.shard_index)
                            .bind(local_provider_id)
                            .bind(&shard.provider_file_id)
                            .bind(&blake3_hash)
                            .bind(&shard.status)
                            .bind(&shard.created_at)
                            .bind(&shard.updated_at)
                            .execute(&mut *tx)
                            .await?;
                        }
                    }
                }
            }
        }

        // Merge synced paired-device roster entries (without overwriting token_hash).
        for dev in &snapshot.paired_devices {
            if dev.device_id.trim().is_empty() {
                continue;
            }
            let existing = sqlx::query(
                "SELECT device_name, created_at, last_seen_at, revoked, paired_via
                 FROM paired_devices
                 WHERE device_id = ?",
            )
            .bind(&dev.device_id)
            .fetch_optional(&mut *tx)
            .await?;

            if let Some(r) = existing {
                let cur_created_at: String = r.try_get("created_at")?;
                let cur_last_seen: Option<String> = r.try_get("last_seen_at").ok().flatten();
                let cur_revoked: i64 = r.try_get("revoked")?;
                let cur_paired_via: Option<String> = r.try_get("paired_via").ok().flatten();

                let incoming_ts = dev.last_seen_at.as_deref().unwrap_or(&dev.created_at);
                let existing_ts = cur_last_seen.as_deref().unwrap_or(&cur_created_at);
                let incoming_newer = dt_is_newer(incoming_ts, existing_ts);
                let revoked_tie = incoming_ts == existing_ts && dev.revoked && cur_revoked == 0;
                let backfill_via = cur_paired_via.is_none() && dev.paired_via.is_some();

                if incoming_newer {
                    let rev_i64: i64 = if dev.revoked { 1 } else { 0 };
                    sqlx::query(
                        "UPDATE paired_devices
                         SET device_name = ?,
                             last_seen_at = COALESCE(?, last_seen_at),
                             revoked = ?,
                             paired_via = COALESCE(?, paired_via)
                         WHERE device_id = ?",
                    )
                    .bind(&dev.device_name)
                    .bind(&dev.last_seen_at)
                    .bind(rev_i64)
                    .bind(&dev.paired_via)
                    .bind(&dev.device_id)
                    .execute(&mut *tx)
                    .await?;
                } else if revoked_tie || backfill_via {
                    let rev_flag: i64 = if revoked_tie { 1 } else { 0 };
                    sqlx::query(
                        "UPDATE paired_devices
                         SET revoked = CASE WHEN ? != 0 THEN 1 ELSE revoked END,
                             paired_via = COALESCE(paired_via, ?)
                         WHERE device_id = ?",
                    )
                    .bind(rev_flag)
                    .bind(&dev.paired_via)
                    .bind(&dev.device_id)
                    .execute(&mut *tx)
                    .await?;
                }
            } else {
                let rev_i64: i64 = if dev.revoked { 1 } else { 0 };
                let roster_sentinel = format!("__roster__:{}", dev.device_id);
                sqlx::query(
                    "INSERT INTO paired_devices (
                        device_id, device_name, token_hash, created_at, last_seen_at, revoked, paired_via
                     ) VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&dev.device_id)
                .bind(&dev.device_name)
                .bind(&roster_sentinel)
                .bind(&dev.created_at)
                .bind(&dev.last_seen_at)
                .bind(rev_i64)
                .bind(&dev.paired_via)
                .execute(&mut *tx)
                .await?;
            }
        }

        tx.commit().await?;
        Ok(stats)
    }
}

async fn preserve_conflict_copy_tx(
    tx: &mut Transaction<'_, Sqlite>,
    orig_file_id: i64,
    prev_updated_at: &str,
) -> Result<bool, StoreError> {
    let row = sqlx::query("SELECT * FROM files WHERE id = ?")
        .bind(orig_file_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(r) = row else {
        return Ok(false);
    };
    let stamped: String = prev_updated_at
        .chars()
        .take(16)
        .collect::<String>()
        .replace('T', " ");
    let conflict_label = format!("conflict copy {stamped}");
    let conflict_uuid = Uuid::new_v4().to_string();
    let volume_id: String = r.try_get("volume_id")?;
    let folder_id: Option<i64> = r.try_get("folder_id")?;
    let name: String = r.try_get("name")?;
    let size_bytes: i64 = r.try_get("size_bytes")?;
    let mime_type: String = r.try_get("mime_type")?;
    let thumbnail_ref: Option<String> = r.try_get("thumbnail_ref")?;
    let fingerprint: Option<String> = r.try_get("fingerprint")?;
    let media_metadata: Option<String> = r.try_get("media_metadata")?;
    let encrypted_meta: Option<Vec<u8>> = r.try_get("encrypted_meta")?;
    let created_at: String = r.try_get("created_at")?;

    let copy_res = sqlx::query(
        "INSERT INTO files (
            uuid, volume_id, folder_id, name, size_bytes, mime_type,
            thumbnail_ref, fingerprint, media_metadata, encrypted_meta,
            conflict_label, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&conflict_uuid)
    .bind(&volume_id)
    .bind(folder_id)
    .bind(&name)
    .bind(size_bytes)
    .bind(&mime_type)
    .bind(&thumbnail_ref)
    .bind(&fingerprint)
    .bind(&media_metadata)
    .bind(&encrypted_meta)
    .bind(&conflict_label)
    .bind(&created_at)
    .bind(prev_updated_at)
    .execute(&mut **tx)
    .await?;
    let copy_file_id = copy_res.last_insert_rowid();

    let latest_ver = sqlx::query(
        "SELECT * FROM file_versions WHERE file_id = ? ORDER BY version DESC LIMIT 1",
    )
    .bind(orig_file_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(vr) = latest_ver {
        let orig_ver_id: i64 = vr.try_get("id")?;
        let ver_num: i64 = vr.try_get("version")?;
        let v_size: i64 = vr.try_get("size_bytes")?;
        let cv: i64 = vr.try_get("crypto_version")?;
        let wrapped_dek: Option<Vec<u8>> = vr.try_get("wrapped_dek")?;
        let v_created: String = vr.try_get("created_at")?;

        let copy_ver_id = sqlx::query(
            "INSERT INTO file_versions (file_id, version, size_bytes, crypto_version, wrapped_dek, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(copy_file_id)
        .bind(ver_num)
        .bind(v_size)
        .bind(cv)
        .bind(&wrapped_dek)
        .bind(&v_created)
        .execute(&mut **tx)
        .await?
        .last_insert_rowid();

        let chunks = sqlx::query("SELECT * FROM chunks WHERE file_version_id = ? ORDER BY chunk_index ASC")
            .bind(orig_ver_id)
            .fetch_all(&mut **tx)
            .await?;
        for cr in chunks {
            let orig_cid: i64 = cr.try_get("id")?;
            let copy_cid = sqlx::query(
                "INSERT INTO chunks (file_version_id, chunk_index, chunk_size, plain_size, cipher_size, data_shards, parity_shards, rs_codec)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(copy_ver_id)
            .bind(cr.try_get::<i64, _>("chunk_index")?)
            .bind(cr.try_get::<i64, _>("chunk_size")?)
            .bind(cr.try_get::<i64, _>("plain_size")?)
            .bind(cr.try_get::<i64, _>("cipher_size")?)
            .bind(cr.try_get::<i64, _>("data_shards")?)
            .bind(cr.try_get::<i64, _>("parity_shards")?)
            .bind(cr.try_get::<String, _>("rs_codec")?)
            .execute(&mut **tx)
            .await?
            .last_insert_rowid();

            let shards = sqlx::query("SELECT * FROM shards WHERE chunk_id = ? ORDER BY shard_index ASC")
                .bind(orig_cid)
                .fetch_all(&mut **tx)
                .await?;
            for sr in shards {
                sqlx::query(
                    "INSERT INTO shards (chunk_id, shard_index, provider_id, provider_file_id, blake3_hash, status, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(copy_cid)
                .bind(sr.try_get::<i64, _>("shard_index")?)
                .bind(sr.try_get::<i64, _>("provider_id")?)
                .bind(sr.try_get::<String, _>("provider_file_id")?)
                .bind(sr.try_get::<Option<Vec<u8>>, _>("blake3_hash")?)
                .bind(sr.try_get::<String, _>("status")?)
                .bind(sr.try_get::<String, _>("created_at")?)
                .bind(sr.try_get::<String, _>("updated_at")?)
                .execute(&mut **tx)
                .await?;
            }
        }
    }
    Ok(true)
}

async fn delete_folder_subtree_tx(
    tx: &mut Transaction<'_, Sqlite>,
    folder_id: i64,
) -> Result<bool, StoreError> {
    let children: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM folders WHERE parent_id = ?")
            .bind(folder_id)
            .fetch_all(&mut **tx)
            .await?;
    for child in children {
        Box::pin(delete_folder_subtree_tx(tx, child)).await?;
    }
    sqlx::query("DELETE FROM files WHERE folder_id = ?")
        .bind(folder_id)
        .execute(&mut **tx)
        .await?;
    let res = sqlx::query("DELETE FROM folders WHERE id = ?")
        .bind(folder_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aether_domain::{CryptoVersion, FileUuid, RsCodec, VolumeId, VolumeKind};

    use super::*;
    use crate::{AllocateChunkInput, CreateVolumeInput, MemorySecretStore, RegisterFileInput};

    fn mem_store() -> Arc<MemorySecretStore> {
        Arc::new(MemorySecretStore::from_bytes([0x55u8; 32]))
    }

    #[tokio::test]
    async fn catalog_two_way_merge_and_tombstone_propagation() {
        let desktop = AetherStore::open_in_memory(mem_store()).await.unwrap();
        let android = AetherStore::open_in_memory(mem_store()).await.unwrap();

        let p_desk = desktop
            .create_provider(ProviderKind::Local, "PC Disk", br#"{"type":"local","root_dir":"/pc"}"#)
            .await
            .unwrap();
        let desk_sync_key = desktop
            .ensure_provider_sync_keys()
            .await
            .unwrap()
            .get(&p_desk.id)
            .cloned()
            .unwrap();

        // Simulate QR pairing transferring provider sync_key onto Android as RemotePeer.
        android
            .upsert_synced_provider(
                &desk_sync_key,
                ProviderKind::Peer,
                "PC Disk",
                br#"{"type":"remote_peer","base_url":"http://100.64.0.2:17443","remote_provider_id":1,"auth_token":"tok"}"#,
            )
            .await
            .unwrap();

        let vol_id = VolumeId::new();
        desktop
            .create_volume(CreateVolumeInput {
                id: vol_id.clone(),
                name: "Shared".into(),
                description: String::new(),
                master_key_fingerprint: "fp".into(),
                kdf_salt: "c2FsdA==".into(),
                crypto_version: CryptoVersion::V3,
                volume_kind: VolumeKind::Enterprise,
                target_provider_id: Some(p_desk.id),
                default_data_shards: 1,
                default_parity_shards: 0,
                encrypted_meta: Some(vec![1, 2, 3]),
            })
            .await
            .unwrap();

        let folder = desktop
            .create_folder(&vol_id, None, "Docs", Some(b"meta"))
            .await
            .unwrap();

        let reg = desktop
            .register_file(RegisterFileInput {
                uuid: FileUuid::new(),
                volume_id: vol_id.clone(),
                folder_id: Some(folder.id),
                name: "report.pdf".into(),
                size_bytes: 512,
                mime_type: "application/pdf".into(),
                thumbnail_ref: None,
                fingerprint: None,
                media_metadata: None,
                encrypted_meta: Some(vec![4, 5, 6]),
                crypto_version: CryptoVersion::V3,
                wrapped_dek: Some(vec![7; 48]),
            })
            .await
            .unwrap();

        let alloc = desktop
            .allocate_chunk_and_shards(AllocateChunkInput {
                file_version_id: reg.version.id,
                chunk_index: 0,
                chunk_size: 1024,
                plain_size: 512,
                cipher_size: 528,
                data_shards: 1,
                parity_shards: 0,
                rs_codec: RsCodec::LeopardSimd,
                provider_ids: vec![p_desk.id],
            })
            .await
            .unwrap();
        desktop
            .mark_shard_healthy(alloc.shards[0].id, "shard_0.bin".into(), Some([0x22; 32]))
            .await
            .unwrap();

        // Export from Desktop -> Merge into Android
        let snap1 = desktop.export_catalog_snapshot().await.unwrap();
        let stats1 = android.merge_catalog_snapshot(&snap1).await.unwrap();
        assert_eq!(stats1.volumes_upserted, 1);
        assert_eq!(stats1.folders_upserted, 1);
        assert_eq!(stats1.files_upserted, 1);

        let android_vols = android.list_volumes().await.unwrap();
        assert_eq!(android_vols.len(), 1);
        let android_listing = android.list_directory(&vol_id, None).await.unwrap();
        assert_eq!(android_listing.folders.len(), 1);
        let android_sub = android
            .list_directory(&vol_id, Some(android_listing.folders[0].id))
            .await
            .unwrap();
        assert_eq!(android_sub.files.len(), 1);

        // Delete file on Android, export Android -> Merge into Desktop
        android
            .delete_file_transactional(android_sub.files[0].id)
            .await
            .unwrap();
        let snap2 = android.export_catalog_snapshot().await.unwrap();
        let stats2 = desktop.merge_catalog_snapshot(&snap2).await.unwrap();
        assert_eq!(stats2.tombstones_applied, 1);
        assert!(desktop.get_file_details(reg.file.id).await.is_err());
    }

    #[tokio::test]
    async fn pending_shard_never_exported_or_overwrites_healthy_shard() {
        let desktop = AetherStore::open_in_memory(mem_store()).await.unwrap();
        let android = AetherStore::open_in_memory(mem_store()).await.unwrap();

        let p_desk = desktop
            .create_provider(ProviderKind::Local, "PC Disk", br#"{"type":"local","root_dir":"/pc"}"#)
            .await
            .unwrap();
        let desk_sync_key = desktop
            .ensure_provider_sync_keys()
            .await
            .unwrap()
            .get(&p_desk.id)
            .cloned()
            .unwrap();
        android
            .upsert_synced_provider(
                &desk_sync_key,
                ProviderKind::Peer,
                "PC Disk",
                br#"{"type":"remote_peer","base_url":"https://100.64.0.2:17443","remote_provider_id":1,"auth_token":"tok"}"#,
            )
            .await
            .unwrap();

        let vol_id = VolumeId::new();
        desktop
            .create_volume(CreateVolumeInput {
                id: vol_id.clone(),
                name: "Vault".into(),
                description: "".into(),
                master_key_fingerprint: "fp1".into(),
                kdf_salt: "c2FsdA==".into(),
                crypto_version: CryptoVersion::V3,
                volume_kind: VolumeKind::Enterprise,
                target_provider_id: Some(p_desk.id),
                default_data_shards: 1,
                default_parity_shards: 0,
                encrypted_meta: None,
            })
            .await
            .unwrap();

        let reg = desktop
            .register_file(RegisterFileInput {
                uuid: FileUuid::new(),
                volume_id: vol_id.clone(),
                folder_id: None,
                name: "video.mp4".into(),
                size_bytes: 1024,
                mime_type: "video/mp4".into(),
                thumbnail_ref: None,
                fingerprint: None,
                media_metadata: None,
                encrypted_meta: None,
                crypto_version: CryptoVersion::V3,
                wrapped_dek: Some(vec![7u8; 60]),
            })
            .await
            .unwrap();

        // Allocate an in-flight chunk (`status = 'pending'`, `provider_file_id = 'pending'`).
        let alloc = desktop
            .allocate_chunk_and_shards(AllocateChunkInput {
                file_version_id: reg.version.id,
                chunk_index: 0,
                chunk_size: 1024,
                plain_size: 1024,
                cipher_size: 1040,
                data_shards: 1,
                parity_shards: 0,
                rs_codec: RsCodec::LeopardSimd,
                provider_ids: vec![p_desk.id],
            })
            .await
            .unwrap();

        // 1. Export while pending must omit the in-flight pending shard.
        let mid_snap = desktop.export_catalog_snapshot().await.unwrap();
        assert_eq!(mid_snap.files.len(), 1);
        assert!(mid_snap.files[0].versions[0].chunks[0].shards.is_empty());

        // Upload finishes -> shard becomes healthy with real key `10_1_0`.
        desktop
            .mark_shard_healthy(alloc.shards[0].id, "10_1_0".into(), Some([0x33; 32]))
            .await
            .unwrap();
        let healthy_snap = desktop.export_catalog_snapshot().await.unwrap();
        assert_eq!(
            healthy_snap.files[0].versions[0].chunks[0].shards[0].provider_file_id,
            "10_1_0"
        );
        android.merge_catalog_snapshot(&healthy_snap).await.unwrap();

        // 2. Hand-crafted snapshot containing a stale 'pending' shard with a newer timestamp
        // must NOT overwrite either store's healthy `10_1_0` shard.
        let mut poison_snap = healthy_snap.clone();
        poison_snap.files[0].versions[0].chunks[0].shards[0].provider_file_id = "pending".into();
        poison_snap.files[0].versions[0].chunks[0].shards[0].status = "pending".into();
        poison_snap.files[0].versions[0].chunks[0].shards[0].updated_at =
            "2099-01-01T00:00:00Z".into();

        desktop.merge_catalog_snapshot(&poison_snap).await.unwrap();
        android.merge_catalog_snapshot(&poison_snap).await.unwrap();

        let desk_details = desktop.get_file_details(reg.file.id).await.unwrap();
        assert_eq!(
            desk_details.chunks[0].shards[0].provider_file_id,
            "10_1_0"
        );
        assert_eq!(
            desk_details.chunks[0].shards[0].status,
            aether_domain::ShardStatus::Healthy
        );

        // 3. Merging an older healthy shard must NOT overwrite a newer healthy shard.
        let mut older_healthy = healthy_snap;
        older_healthy.files[0].versions[0].chunks[0].shards[0].provider_file_id = "10_1_old".into();
        older_healthy.files[0].versions[0].chunks[0].shards[0].updated_at =
            "2000-01-01T00:00:00Z".into();
        desktop.merge_catalog_snapshot(&older_healthy).await.unwrap();
        let desk_details2 = desktop.get_file_details(reg.file.id).await.unwrap();
        assert_eq!(
            desk_details2.chunks[0].shards[0].provider_file_id,
            "10_1_0"
        );
    }
}
