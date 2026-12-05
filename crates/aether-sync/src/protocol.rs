//! Wire JSON contracts matching `aether-server` `/api/v1/auth/*` and `/api/v2/*`.

use serde::{Deserialize, Serialize};

/// Health response from `GET /api/v1/health`.
#[derive(Debug, Clone, Deserialize)]
pub struct HealthResponse {
    /// Status text (`"ok"`).
    pub status: String,
    /// Diagnostic message.
    pub message: String,
}

/// Login/refresh token response from `/api/v1/auth/login` or `/refresh`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthTokenResponse {
    /// Bearer JWT.
    pub token: String,
    /// Expiration UNIX timestamp in seconds.
    pub expires_at: i64,
}

/// Volume upsert item pushed via `POST /api/v2/sync/push`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPushVolume {
    /// Volume id.
    pub id: String,
    /// Display name (or sealed placeholder).
    pub name: String,
    /// Description.
    pub description: String,
    /// Master key fingerprint.
    pub master_key_fingerprint: String,
    /// Base64 Argon2id salt.
    pub kdf_salt: String,
    /// Crypto envelope version.
    pub crypto_version: i64,
    /// Volume type (`"standard"` | `"enterprise"`).
    pub volume_type: String,
    /// Default data shards (`K`).
    pub default_data_shards: i64,
    /// Default parity shards (`M`).
    pub default_parity_shards: i64,
}

/// Response returned by `POST /api/v2/sync/push`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPushResponse {
    /// Number of items applied on the control plane.
    pub applied: usize,
    /// Latest monotonic sequence number on the control plane.
    pub latest_cursor: i64,
}

/// Incremental delta event returned by `GET /api/v2/sync/delta`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncDeltaEvent {
    /// Monotonic cursor sequence number.
    pub seq: i64,
    /// Entity type (`volume` | `folder` | `file`).
    pub entity_type: String,
    /// Entity primary id.
    pub entity_id: String,
    /// Operation (`upsert` | `delete`).
    pub op: String,
    /// JSON snapshot payload.
    pub payload: serde_json::Value,
    /// Event creation timestamp.
    pub created_at: String,
}

/// Response returned by `GET /api/v2/sync/delta`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncDeltaResponse {
    /// Updated cursor to pass on next poll.
    pub next_cursor: i64,
    /// `true` if more events remain beyond this page.
    pub has_more: bool,
    /// Delta events ordered ascending by `seq`.
    pub events: Vec<SyncDeltaEvent>,
}

/// Transfer lease request (`POST /api/v2/transfers/leases`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferLeaseRequest {
    /// Target volume id.
    pub volume_id: String,
    /// Optional file row id.
    pub file_id: Option<i64>,
    /// `true` to request control-plane relay endpoints.
    pub relay: bool,
}

/// Transfer lease response from `POST /api/v2/transfers/leases`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferLeaseResponse {
    /// Lease id.
    pub lease_id: String,
    /// `"direct"` or `"relay"`.
    pub mode: String,
    /// Expiration RFC3339 timestamp.
    pub expires_at: String,
    /// Optional relay upload endpoint path.
    pub relay_upload_url: Option<String>,
    /// Optional relay download template path.
    pub relay_download_url: Option<String>,
}

/// Persisted cursor checkpoint saved between desktop sessions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCheckpoint {
    /// Last applied monotonic sequence cursor.
    pub last_seq: i64,
}
