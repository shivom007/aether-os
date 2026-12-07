//! # aether-domain
//!
//! Canonical domain types, identifiers, errors, and policy enums for Aether-OS.
//!
//! This crate is intentionally dependency-light and contains **no** I/O, crypto,
//! or storage logic. Every other crate in the workspace builds on these types so
//! the desktop engine, optional remote server, and (during migration) the WASM
//! tooling all agree on one vocabulary.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Maximum serialized size of a `MediaMetadata` envelope (architecture §8.3).
pub const MEDIA_METADATA_MAX_BYTES: usize = 16 * 1024;

/// Domain-level errors shared across crates.
#[derive(Debug, thiserror::Error)]
pub enum DomainError {
    /// A value violated a domain invariant.
    #[error("invalid {field}: {reason}")]
    Invalid {
        /// The offending field.
        field: &'static str,
        /// Human-readable explanation.
        reason: String,
    },
    /// An identifier could not be parsed.
    #[error("invalid identifier: {0}")]
    InvalidId(String),
    /// A serialized envelope exceeded its size budget.
    #[error("{kind} envelope is {actual} bytes; limit is {limit} bytes")]
    EnvelopeTooLarge {
        /// Envelope kind (e.g. `MediaMetadata`).
        kind: &'static str,
        /// Actual serialized size.
        actual: usize,
        /// Allowed maximum.
        limit: usize,
    },
    /// JSON (de)serialization failed.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Stable identifier of a volume (`varchar(255)` in legacy DB; UUIDv4 for new volumes).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VolumeId(String);

impl VolumeId {
    /// Maximum byte length matching the legacy `varchar(255)` column.
    pub const MAX_LEN: usize = 255;

    /// Generate a fresh random UUIDv4 volume id.
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    /// Construct a `VolumeId` from an existing [`Uuid`].
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id.to_string())
    }

    /// Borrow the underlying volume identifier string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for VolumeId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for VolumeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl AsRef<str> for VolumeId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for VolumeId {
    type Error = DomainError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl std::str::FromStr for VolumeId {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            return Err(DomainError::InvalidId("volume id must not be empty".into()));
        }
        if s.len() > Self::MAX_LEN {
            return Err(DomainError::InvalidId(format!(
                "volume id exceeds {} bytes",
                Self::MAX_LEN
            )));
        }
        if s.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
            return Err(DomainError::InvalidId(
                "volume id contains control characters".into(),
            ));
        }
        Ok(Self(s.to_owned()))
    }
}

/// Stable UUID of a file (used in crypto v3 key scoping and AAD).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FileUuid(pub Uuid);

impl FileUuid {
    /// Generate a fresh random file uuid.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for FileUuid {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for FileUuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for FileUuid {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(
            Uuid::parse_str(s).map_err(|e| DomainError::InvalidId(e.to_string()))?,
        ))
    }
}

/// Encryption envelope version. New uploads always use [`CryptoVersion::V3`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
pub enum CryptoVersion {
    /// Legacy: random IV prepended, no AAD, chunk key from VMK.
    V1 = 1,
    /// Legacy: deterministic key+nonce from VMK (**nonce-reuse flaw**), AAD bound.
    V2 = 2,
    /// Default: per-file-version random DEK, file/version-scoped HKDF + AAD.
    V3 = 3,
}

impl CryptoVersion {
    /// The version used for all newly created volumes and uploads.
    pub const DEFAULT: Self = Self::V3;

    /// Whether this version is legacy (read-compatible, migration recommended).
    pub fn is_legacy(self) -> bool {
        matches!(self, Self::V1 | Self::V2)
    }
}

impl From<CryptoVersion> for u8 {
    fn from(v: CryptoVersion) -> Self {
        v as u8
    }
}

impl TryFrom<u8> for CryptoVersion {
    type Error = DomainError;

    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            1 => Ok(Self::V1),
            2 => Ok(Self::V2),
            3 => Ok(Self::V3),
            other => Err(DomainError::Invalid {
                field: "crypto_version",
                reason: format!("unknown version {other}"),
            }),
        }
    }
}

/// Reed-Solomon codec tag persisted per chunk (architecture §6.1).
///
/// Legacy chunks encoded by `packages/wasm-erasure` use Vandermonde matrices
/// (`reed-solomon-erasure`); new chunks use Leopard/FFT (`reed-solomon-simd`).
/// The two are **not** wire-compatible, so the tag must travel with the chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RsCodec {
    /// `reed-solomon-erasure` 6.x, GF(2^8) Vandermonde. Legacy decode only.
    #[serde(rename = "vandermonde_legacy")]
    VandermondeLegacy,
    /// `reed-solomon-simd` 3.x, Leopard/FFT. Active default for new chunks.
    #[serde(rename = "leopard_simd")]
    LeopardSimd,
}

impl RsCodec {
    /// Codec used for all newly encoded chunks.
    pub const DEFAULT: Self = Self::LeopardSimd;
}

/// Volume topology: multi-provider erasure-coded vs single-provider passthrough.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VolumeKind {
    /// Multi-provider `K+M` erasure-coded volume (default `10+4`).
    Standard,
    /// Single-provider `1+0` passthrough vault.
    Enterprise,
}

/// Storage provider families understood by `aether-providers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// AWS S3.
    S3,
    /// Cloudflare R2 (S3-compatible).
    R2,
    /// Backblaze B2 (S3-compatible).
    B2,
    /// Google Drive v3.
    Gdrive,
    /// Dropbox v2.
    Dropbox,
    /// Azure Blob Storage.
    Azure,
    /// Local / NAS directory adapter.
    Local,
    /// Desktop/LAN/Tailscale peer blob store (`aether-desktop` HTTP/Range bridge).
    Peer,
}

/// Health of a persisted shard replica.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShardStatus {
    /// Allocated but not yet confirmed uploaded.
    Pending,
    /// Uploaded and (optionally) BLAKE3-verified.
    Healthy,
    /// Provider reports the object missing.
    Missing,
    /// BLAKE3 digest mismatch detected by scrubbing.
    Corrupted,
}

/// Durable outbox job types (architecture §9.2–9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobType {
    /// Physically delete a shard object on its provider.
    DeleteShard,
    /// Replicate a healthy shard to the backup bucket.
    BackupShard,
    /// Verify shard existence + BLAKE3 digests; self-heal if possible.
    ScrubChunk,
    /// Purge stale pending shards and orphaned backup objects.
    GcSweep,
}

/// Lifecycle state of a durable job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    /// Waiting to be picked up.
    Queued,
    /// Currently leased by a worker.
    Running,
    /// Finished successfully.
    Completed,
    /// Exhausted retries; visible in the Workers UI.
    Failed,
    /// Pool paused by the user.
    Paused,
}

/// A storage volume (Standard `K+M` or Enterprise `1+0`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volume {
    /// Stable UUID.
    pub id: VolumeId,
    /// Human-readable name (sealed in `encrypted_meta` for v3).
    pub name: String,
    /// Optional description.
    pub description: String,
    /// Base64 SHA-256 of the Volume Master Key; detects wrong passphrases.
    pub master_key_fingerprint: String,
    /// Base64 KDF salt.
    pub kdf_salt: String,
    /// Envelope version for this volume.
    pub crypto_version: CryptoVersion,
    /// Standard vs Enterprise topology.
    pub volume_kind: VolumeKind,
    /// Enterprise vaults pin all shards to this provider.
    pub target_provider_id: Option<i64>,
    /// `K` — data shards per chunk.
    pub default_data_shards: u16,
    /// `M` — parity shards per chunk.
    pub default_parity_shards: u16,
    /// v3 sealed volume metadata envelope.
    pub encrypted_meta: Option<Vec<u8>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp.
    pub updated_at: DateTime<Utc>,
}

/// A folder inside a volume.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Folder {
    /// Local row id.
    pub id: i64,
    /// Stable UUID.
    pub uuid: Uuid,
    /// Owning volume.
    pub volume_id: VolumeId,
    /// Parent folder (`None` = volume root).
    pub parent_id: Option<i64>,
    /// Plaintext name (v1/v2) or opaque placeholder (v3).
    pub name: String,
    /// v3 sealed `{ name }` envelope.
    pub encrypted_meta: Option<Vec<u8>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp.
    pub updated_at: DateTime<Utc>,
}

/// A logical file inside a volume.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct File {
    /// Local row id.
    pub id: i64,
    /// Stable UUID (crypto v3 scoping).
    pub uuid: FileUuid,
    /// Owning volume.
    pub volume_id: VolumeId,
    /// Containing folder (`None` = volume root).
    pub folder_id: Option<i64>,
    /// Display name (sealed for v3).
    pub name: String,
    /// Total plaintext size in bytes.
    pub size_bytes: u64,
    /// MIME type (sealed for v3).
    pub mime_type: String,
    /// Local cache key / R2 key / inline sealed blob for the thumbnail.
    pub thumbnail_ref: Option<String>,
    /// Resumable-upload SHA-256 fingerprint.
    pub fingerprint: Option<String>,
    /// Plaintext `MediaMetadata` v1 (legacy; sealed for v3).
    pub media_metadata: Option<MediaMetadata>,
    /// v3 sealed `{ name, mime_type, media_metadata }` envelope.
    pub encrypted_meta: Option<Vec<u8>>,
    /// Non-empty when this row was preserved as an offline sync conflict copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_label: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp.
    pub updated_at: DateTime<Utc>,
}

/// Per-provider shard placement summary for a vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeProviderUsage {
    /// Provider row id (`user_providers.id`).
    pub provider_id: i64,
    /// Friendly provider display name (or fallback `"Provider #<id>"`).
    pub display_name: String,
    /// Provider family (`Local`, `Peer`, `Gdrive`, `S3`, etc.), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<ProviderKind>,
    /// Last known provider health status (`healthy`, `unhealthy`, `unknown`).
    pub provider_status: String,
    /// Last measured EWMA latency in milliseconds, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
    /// Total shards stored on this provider for the vault.
    pub total_shards: usize,
    /// Healthy shards stored on this provider.
    pub healthy_shards: usize,
    /// Missing shards on this provider.
    pub missing_shards: usize,
    /// Corrupted shards on this provider.
    pub corrupted_shards: usize,
    /// Pending shards on this provider.
    pub pending_shards: usize,
}

/// Aggregated chunk & shard health summary for a vault.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeHealthSummary {
    /// Total chunks across all files in the vault.
    pub total_chunks: usize,
    /// Chunks with fewer healthy shards than required `K`.
    pub at_risk_chunks: usize,
    /// Total shard pointers tracked.
    pub total_shards: usize,
    /// Healthy shards verified uploaded.
    pub healthy_shards: usize,
    /// Shards currently missing on providers.
    pub missing_shards: usize,
    /// Shards failing BLAKE3 verification.
    pub corrupted_shards: usize,
    /// Shards awaiting upload completion or GC.
    pub pending_shards: usize,
    /// Per-provider breakdown of shards stored for this vault (ordered by shard count desc, then id asc).
    #[serde(default)]
    pub providers: Vec<VolumeProviderUsage>,
}

/// An immutable version of a file's content.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileVersion {
    /// Local row id.
    pub id: i64,
    /// Owning file row id.
    pub file_id: i64,
    /// Monotonic version number (1-based).
    pub version: u32,
    /// Plaintext size of this version.
    pub size_bytes: u64,
    /// Envelope version used by this version's chunks.
    pub crypto_version: CryptoVersion,
    /// v3: 32-byte FileDEK wrapped by the Volume Master Key.
    pub wrapped_dek: Option<Vec<u8>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// One erasure-coded chunk of a file version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    /// Local row id.
    pub id: i64,
    /// Owning file version row id.
    pub file_version_id: i64,
    /// Zero-based chunk index.
    pub chunk_index: u32,
    /// Exact configured chunk boundary for this version (never guess!).
    pub chunk_size: u64,
    /// Unencrypted plaintext byte count of this chunk.
    pub plain_size: u64,
    /// Encrypted payload size before RS padding.
    pub cipher_size: u64,
    /// `K`.
    pub data_shards: u16,
    /// `M`.
    pub parity_shards: u16,
    /// Codec tag — legacy Vandermonde vs new Leopard SIMD.
    pub rs_codec: RsCodec,
}

impl Chunk {
    /// Resumable-upload completion check (fixes the hardcoded `14` bug).
    ///
    /// A chunk is complete iff every one of its `K + M` shards is healthy,
    /// regardless of the specific `K+M` profile.
    pub fn is_complete(&self, healthy_shards: usize) -> bool {
        healthy_shards == self.data_shards as usize + self.parity_shards as usize
    }
}

/// A physical shard replica stored on one provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shard {
    /// Local row id.
    pub id: i64,
    /// Owning chunk row id.
    pub chunk_id: i64,
    /// Zero-based shard index (`0..K-1` data, `K..K+M-1` parity).
    pub shard_index: u16,
    /// Provider holding this shard.
    pub provider_id: i64,
    /// Provider-side object id / key.
    pub provider_file_id: String,
    /// 32-byte BLAKE3 integrity digest (v3).
    pub blake3_hash: Option<[u8; 32]>,
    /// Replica health.
    pub status: ShardStatus,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp.
    pub updated_at: DateTime<Utc>,
}

/// A linked storage provider account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProvider {
    /// Local row id.
    pub id: i64,
    /// Provider family.
    pub provider_kind: ProviderKind,
    /// Human-readable label.
    pub display_name: String,
    /// Sealed provider credentials/config.
    pub encrypted_config: Vec<u8>,
    /// Last known health status string.
    pub status: String,
    /// EWMA round-trip latency in milliseconds.
    pub ewma_latency_ms: Option<u32>,
    /// Last health probe timestamp.
    pub last_checked_at: Option<DateTime<Utc>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp.
    pub updated_at: DateTime<Utc>,
}

/// A durable outbox job row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    /// Local row id.
    pub id: i64,
    /// Job discriminator.
    pub job_type: JobType,
    /// JSON payload.
    pub payload_json: String,
    /// Lifecycle state.
    pub status: JobStatus,
    /// Attempts so far.
    pub attempts: u32,
    /// Retry budget.
    pub max_attempts: u32,
    /// Earliest next execution time.
    pub next_run_at: DateTime<Utc>,
    /// Worker lease owner.
    pub locked_by: Option<String>,
    /// Last failure message.
    pub last_error: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp.
    pub updated_at: DateTime<Utc>,
}

/// Media probe metadata, schema version 1 (architecture §8.3, `apps/web/lib/media/metadata.ts`).
///
/// Serialized envelopes are capped at [`MEDIA_METADATA_MAX_BYTES`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaMetadata {
    /// Always `1` for this schema.
    pub schema_version: u8,
    /// Container identifier (e.g. `matroska`, `mp4`, `flac`), nullable in legacy TS schema.
    pub container: Option<String>,
    /// Duration in seconds, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    /// Track list.
    pub tracks: Vec<MediaTrack>,
}

impl MediaMetadata {
    /// Serialize and enforce the 16 KiB envelope budget.
    pub fn to_json_bounded(&self) -> Result<String, DomainError> {
        let json = serde_json::to_string(self)?;
        if json.len() > MEDIA_METADATA_MAX_BYTES {
            return Err(DomainError::EnvelopeTooLarge {
                kind: "MediaMetadata",
                actual: json.len(),
                limit: MEDIA_METADATA_MAX_BYTES,
            });
        }
        Ok(json)
    }
}

/// One audio/video/text/image track inside a media container.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaTrack {
    /// Optional zero-based track index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    /// `video` | `audio` | `text` | `image` | `other`.
    pub kind: String,
    /// Codec name (e.g. `hevc`, `aac`, `ac3`).
    pub codec: String,
    /// Container codec id (e.g. `V_MPEGH/ISO/HEVC`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec_id: Option<String>,
    /// Web/MSE codec token (e.g. `avc1.640028`, `mp4a.40.2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec_token: Option<String>,
    /// Codec profile (e.g. `High`, `Main 10`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// BCP-47 language tag, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Audio channel count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u16>,
    /// Audio channel layout (e.g. `5.1(side)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_layout: Option<String>,
    /// Audio sample rate in Hz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<f64>,
    /// Video width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Video height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Video frame rate in FPS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_id_supports_legacy_and_uuid() {
        let legacy: VolumeId = "default".parse().unwrap();
        assert_eq!(legacy.as_str(), "default");

        let uuid_vol = VolumeId::new();
        let parsed: VolumeId = uuid_vol.as_str().parse().unwrap();
        assert_eq!(parsed, uuid_vol);

        assert!("".parse::<VolumeId>().is_err());
        assert!("x".repeat(256).parse::<VolumeId>().is_err());
        assert!("bad\0id".parse::<VolumeId>().is_err());
    }

    #[test]
    fn crypto_version_roundtrip() {
        for v in [CryptoVersion::V1, CryptoVersion::V2, CryptoVersion::V3] {
            let n: u8 = v.into();
            assert_eq!(CryptoVersion::try_from(n).unwrap(), v);
        }
        assert!(CryptoVersion::try_from(9).is_err());
    }

    #[test]
    fn chunk_completion_is_profile_agnostic() {
        let mut chunk = Chunk {
            id: 1,
            file_version_id: 1,
            chunk_index: 0,
            chunk_size: 10 * 1024 * 1024,
            plain_size: 10 * 1024 * 1024,
            cipher_size: 10 * 1024 * 1024 + 16,
            data_shards: 10,
            parity_shards: 4,
            rs_codec: RsCodec::LeopardSimd,
        };
        assert!(chunk.is_complete(14));
        assert!(!chunk.is_complete(13));
        chunk.data_shards = 1;
        chunk.parity_shards = 0;
        assert!(chunk.is_complete(1));
        assert!(!chunk.is_complete(14));
    }

    #[test]
    fn media_metadata_budget_and_legacy_ts_schema_parity() {
        let legacy_json = r#"{
            "schema_version": 1,
            "container": null,
            "duration_seconds": 120.5,
            "tracks": [
                {
                    "kind": "video",
                    "codec": "AVC",
                    "codec_id": "V_MPEG4/ISO/AVC",
                    "codec_token": "avc1.640028",
                    "profile": "High",
                    "width": 1920,
                    "height": 1080,
                    "frame_rate": 23.976
                },
                {
                    "kind": "audio",
                    "codec": "AAC",
                    "codec_token": "mp4a.40.2",
                    "language": "en",
                    "channels": 2,
                    "channel_layout": "L R",
                    "sample_rate": 48000.0
                }
            ]
        }"#;
        let parsed: MediaMetadata = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.container, None);
        assert_eq!(parsed.tracks.len(), 2);
        assert_eq!(parsed.tracks[0].codec_token.as_deref(), Some("avc1.640028"));
        assert_eq!(parsed.tracks[1].sample_rate, Some(48000.0));
        assert!(parsed.to_json_bounded().is_ok());

        let mut huge = parsed.clone();
        huge.container = Some("x".repeat(MEDIA_METADATA_MAX_BYTES));
        assert!(matches!(
            huge.to_json_bounded(),
            Err(DomainError::EnvelopeTooLarge { .. })
        ));
    }

    #[test]
    fn rs_codec_serde_tags() {
        assert_eq!(
            serde_json::to_string(&RsCodec::VandermondeLegacy).unwrap(),
            "\"vandermonde_legacy\""
        );
        assert_eq!(
            serde_json::to_string(&RsCodec::LeopardSimd).unwrap(),
            "\"leopard_simd\""
        );
    }
}
