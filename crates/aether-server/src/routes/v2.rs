//! Phase 6 v2 control-plane routes: incremental delta sync & transfer leases (architecture §10).

use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::auth::AuthUser;
use crate::db::SyncEventRecord;
use crate::{ApiError, AppState};

/// Mount `/api/v2/*` endpoints.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/sync/delta", get(sync_delta))
        .route("/sync/push", post(sync_push))
        .route("/transfers/leases", post(issue_transfer_lease))
}

#[derive(Deserialize)]
struct DeltaQuery {
    #[serde(default)]
    cursor: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn default_limit() -> i64 {
    100
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeltaResponse {
    next_cursor: i64,
    has_more: bool,
    events: Vec<SyncEventRecord>,
}

async fn sync_delta(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(q): Query<DeltaQuery>,
) -> Result<Json<DeltaResponse>, ApiError> {
    let clamped = q.limit.clamp(1, 500);
    let mut events = state
        .db
        .list_sync_events(auth.user_id, q.cursor, clamped + 1)
        .await?;
    let has_more = events.len() > usize::try_from(clamped).unwrap_or(100);
    if has_more {
        events.pop();
    }
    let next_cursor = events.last().map(|e| e.seq).unwrap_or(q.cursor);
    Ok(Json(DeltaResponse {
        next_cursor,
        has_more,
        events,
    }))
}

/// Upsert item pushed from desktop Mode B client (`aether-sync`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncPushItem {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    master_key_fingerprint: String,
    kdf_salt: String,
    #[serde(default = "default_v3")]
    crypto_version: i64,
    #[serde(default = "default_std")]
    volume_type: String,
    #[serde(default = "default_10")]
    default_data_shards: i64,
    #[serde(default = "default_4")]
    default_parity_shards: i64,
}

fn default_v3() -> i64 {
    3
}
fn default_std() -> String {
    "standard".into()
}
fn default_10() -> i64 {
    10
}
fn default_4() -> i64 {
    4
}

#[derive(Deserialize)]
struct SyncPushRequest {
    volumes: Vec<SyncPushItem>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncPushResponse {
    applied: usize,
    latest_cursor: i64,
}

async fn sync_push(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<SyncPushRequest>,
) -> Result<Json<SyncPushResponse>, ApiError> {
    let mut applied = 0usize;
    for v in req.volumes {
        state
            .db
            .create_volume(
                auth.user_id,
                &v.id,
                &v.name,
                &v.description,
                &v.master_key_fingerprint,
                &v.kdf_salt,
                v.crypto_version,
                &v.volume_type,
                v.default_data_shards.max(1),
                v.default_parity_shards.max(0),
            )
            .await?;
        applied += 1;
    }

    let tail = state.db.list_sync_events(auth.user_id, 0, 10_000).await?;
    let latest_cursor = tail.last().map(|e| e.seq).unwrap_or(0);
    Ok(Json(SyncPushResponse {
        applied,
        latest_cursor,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TransferLeaseRequest {
    volume_id: String,
    file_id: Option<i64>,
    #[serde(default)]
    relay: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TransferLeaseResponse {
    lease_id: String,
    mode: &'static str,
    expires_at: String,
    relay_upload_url: Option<&'static str>,
    relay_download_url: Option<&'static str>,
}

async fn issue_transfer_lease(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<TransferLeaseRequest>,
) -> Result<Json<TransferLeaseResponse>, ApiError> {
    let mode = if req.relay { "relay" } else { "direct" };
    let expires_at = (Utc::now() + chrono::Duration::minutes(15)).to_rfc3339();
    let lease_id = state
        .db
        .create_transfer_lease(
            auth.user_id,
            &req.volume_id,
            req.file_id,
            mode,
            &expires_at,
        )
        .await?;
    Ok(Json(TransferLeaseResponse {
        lease_id,
        mode,
        expires_at,
        relay_upload_url: if req.relay {
            Some("/api/v1/shards/upload")
        } else {
            None
        },
        relay_download_url: if req.relay {
            Some("/api/v1/shards/download/{id}")
        } else {
            None
        },
    }))
}
