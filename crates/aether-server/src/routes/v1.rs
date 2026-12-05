//! OpenAPI v1 parity routes (`/api/v1/*`, `packages/contracts/openapi/aether-api.yaml`).

use std::collections::HashMap;

use aether_domain::MEDIA_METADATA_MAX_BYTES;
use axum::body::Body;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::auth::{hash_auth_v3, issue_jwt, verify_auth_hash, AuthUser};
use crate::db::{ApiFile, ApiFolder, ApiProvider, ApiVolume};
use crate::{ApiError, AppState};

const SESSION_TTL_SECS: i64 = 7 * 24 * 3600;

/// Mount all `/api/v1/*` endpoints.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/auth/register", post(auth_register))
        .route("/auth/verify", post(auth_verify))
        .route("/auth/login", post(auth_login))
        .route("/auth/refresh", post(auth_refresh))
        .route("/auth/logout", post(auth_logout))
        .route("/volumes", get(list_volumes).post(create_volume))
        .route("/volumes/{id}", patch(update_volume).delete(delete_volume))
        .route("/fs", get(list_fs))
        .route("/fs/folder", post(create_folder))
        .route("/fs/folder/{id}", delete(delete_folder))
        .route("/fs/file", post(register_file))
        .route("/fs/file/{id}", get(get_file_details).delete(delete_file))
        .route("/fs/file/{id}/media-metadata", patch(update_media_metadata))
        .route("/providers", get(list_providers))
        .route("/providers/aws", post(link_provider))
        .route("/providers/{id}", delete(delete_provider))
        .route("/providers/{id}/health", post(check_provider_health))
        .route("/providers/latency", get(providers_latency))
        .route("/providers/oauth/session", post(oauth_session))
        .route("/shards/allocate", post(allocate_shards))
        .route("/shards/upload", post(upload_shard))
        .route("/shards/download/{id}", get(download_shard))
        .route("/admin/gc", post(admin_gc))
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    message: &'static str,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        message: "aether-server pure-rust control plane healthy",
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthCredentialsRequest {
    username: String,
    auth_hash: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RegisterResponse {
    message: String,
    user_id: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginResponse {
    token: String,
    expires_at: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyResponse {
    user_id: i64,
    username: String,
}

#[derive(Serialize)]
struct MessageResponse {
    message: String,
}

async fn auth_register(
    State(state): State<AppState>,
    Json(req): Json<AuthCredentialsRequest>,
) -> Result<(StatusCode, Json<RegisterResponse>), ApiError> {
    let uname = req.username.trim();
    if uname.is_empty() || req.auth_hash.is_empty() {
        return Err(ApiError::BadRequest("username and authHash are required".into()));
    }
    let stored = hash_auth_v3(&req.auth_hash)?;
    let user = state.db.create_user(uname, &stored, 3).await?;
    Ok((
        StatusCode::CREATED,
        Json(RegisterResponse {
            message: "User registered".into(),
            user_id: user.id,
        }),
    ))
}

async fn verify_and_upgrade_if_v2(
    state: &AppState,
    username: &str,
    auth_hash: &str,
) -> Result<crate::db::UserRecord, ApiError> {
    let user = state
        .db
        .get_user_by_username(username.trim())
        .await?
        .ok_or_else(|| ApiError::Unauthorized("invalid username or authHash".into()))?;
    if !verify_auth_hash(auth_hash, &user.auth_hash, user.auth_hash_version)? {
        return Err(ApiError::Unauthorized("invalid username or authHash".into()));
    }
    // Seamless bcrypt v2 -> Argon2id v3 upgrade upon verified sign-in (architecture §10).
    if user.auth_hash_version < 3 {
        if let Ok(upgraded) = hash_auth_v3(auth_hash) {
            let _ = state.db.upgrade_user_hash(user.id, &upgraded, 3).await;
        }
    }
    Ok(user)
}

async fn auth_verify(
    State(state): State<AppState>,
    Json(req): Json<AuthCredentialsRequest>,
) -> Result<Json<VerifyResponse>, ApiError> {
    let user = verify_and_upgrade_if_v2(&state, &req.username, &req.auth_hash).await?;
    Ok(Json(VerifyResponse {
        user_id: user.id,
        username: user.username,
    }))
}

async fn auth_login(
    State(state): State<AppState>,
    Json(req): Json<AuthCredentialsRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    let user = verify_and_upgrade_if_v2(&state, &req.username, &req.auth_hash).await?;
    let (token, expires_at) = issue_jwt(
        &state.jwt_secret,
        user.id,
        &user.username,
        user.auth_version,
        SESSION_TTL_SECS,
    )?;
    Ok(Json(LoginResponse { token, expires_at }))
}

async fn auth_refresh(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<LoginResponse>, ApiError> {
    let user = state
        .db
        .get_user_by_id(auth.user_id)
        .await?
        .ok_or_else(|| ApiError::Unauthorized("account not found".into()))?;
    let (token, expires_at) = issue_jwt(
        &state.jwt_secret,
        user.id,
        &user.username,
        user.auth_version,
        SESSION_TTL_SECS,
    )?;
    Ok(Json(LoginResponse { token, expires_at }))
}

async fn auth_logout(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<MessageResponse>, ApiError> {
    state.db.bump_auth_version(auth.user_id).await?;
    Ok(Json(MessageResponse {
        message: "Logged out and existing session tokens revoked".into(),
    }))
}

#[derive(Deserialize)]
struct CreateVolumeRequest {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(alias = "masterKeyFingerprint")]
    master_key_fingerprint: String,
    #[serde(alias = "kdfSalt")]
    kdf_salt: String,
    #[serde(default = "default_crypto_v3", alias = "cryptoVersion")]
    crypto_version: i64,
    #[serde(default = "default_standard", alias = "volumeType")]
    volume_type: String,
    #[serde(default = "default_k", alias = "defaultDataShards")]
    default_data_shards: i64,
    #[serde(default = "default_m", alias = "defaultParityShards")]
    default_parity_shards: i64,
}

fn default_crypto_v3() -> i64 {
    3
}
fn default_standard() -> String {
    "standard".into()
}
fn default_k() -> i64 {
    10
}
fn default_m() -> i64 {
    4
}

#[derive(Deserialize)]
struct UpdateVolumeRequest {
    name: Option<String>,
    description: Option<String>,
}

#[derive(Serialize)]
struct DeleteVolumeResponse {
    deleted: String,
}

async fn list_volumes(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<ApiVolume>>, ApiError> {
    Ok(Json(state.db.list_volumes(auth.user_id).await?))
}

async fn create_volume(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<CreateVolumeRequest>,
) -> Result<(StatusCode, Json<ApiVolume>), ApiError> {
    if req.id.trim().is_empty() || req.name.trim().is_empty() {
        return Err(ApiError::BadRequest("volume id and name are required".into()));
    }
    let vol = state
        .db
        .create_volume(
            auth.user_id,
            req.id.trim(),
            req.name.trim(),
            &req.description,
            &req.master_key_fingerprint,
            &req.kdf_salt,
            req.crypto_version,
            &req.volume_type,
            req.default_data_shards.max(1),
            req.default_parity_shards.max(0),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(vol)))
}

async fn update_volume(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(req): Json<UpdateVolumeRequest>,
) -> Result<Json<ApiVolume>, ApiError> {
    let vol = state
        .db
        .update_volume(
            auth.user_id,
            &id,
            req.name.as_deref(),
            req.description.as_deref(),
        )
        .await?;
    Ok(Json(vol))
}

async fn delete_volume(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<DeleteVolumeResponse>, ApiError> {
    state.db.delete_volume(auth.user_id, &id).await?;
    Ok(Json(DeleteVolumeResponse { deleted: id }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListFsQuery {
    volume_id: String,
    parent_id: Option<i64>,
}

#[derive(Serialize)]
struct ListFilesResponse {
    folders: Vec<ApiFolder>,
    files: Vec<ApiFile>,
}

async fn list_fs(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(q): Query<ListFsQuery>,
) -> Result<Json<ListFilesResponse>, ApiError> {
    let (folders, files) = state
        .db
        .list_fs(auth.user_id, &q.volume_id, q.parent_id)
        .await?;
    Ok(Json(ListFilesResponse { folders, files }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateFolderRequest {
    name: String,
    parent_id: Option<i64>,
    volume_id: String,
}

async fn create_folder(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<CreateFolderRequest>,
) -> Result<(StatusCode, Json<ApiFolder>), ApiError> {
    let folder = state
        .db
        .create_folder(auth.user_id, &req.volume_id, req.parent_id, req.name.trim())
        .await?;
    Ok((StatusCode::CREATED, Json(folder)))
}

async fn delete_folder(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<i64>,
) -> Result<Json<MessageResponse>, ApiError> {
    state.db.delete_folder(auth.user_id, id).await?;
    Ok(Json(MessageResponse {
        message: "Folder deleted".into(),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateFileRequest {
    name: String,
    folder_id: Option<i64>,
    volume_id: String,
    size: i64,
    mime_type: String,
    thumbnail: Option<String>,
    fingerprint: Option<String>,
    media_metadata: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateFileResponse {
    file: ApiFile,
    version_id: i64,
    completed_chunks: Vec<i64>,
}

async fn register_file(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<CreateFileRequest>,
) -> Result<(StatusCode, Json<CreateFileResponse>), ApiError> {
    if let Some(ref mm) = req.media_metadata {
        if mm.len() > MEDIA_METADATA_MAX_BYTES {
            return Err(ApiError::BadRequest(format!(
                "mediaMetadata exceeds {MEDIA_METADATA_MAX_BYTES} bytes"
            )));
        }
    }
    let (file, version_id, completed_chunks, resumed) = state
        .db
        .register_file(
            auth.user_id,
            &req.volume_id,
            req.folder_id,
            req.name.trim(),
            req.size.max(0),
            &req.mime_type,
            req.thumbnail.as_deref(),
            req.fingerprint.as_deref(),
            req.media_metadata.as_deref(),
        )
        .await?;
    let status = if resumed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(CreateFileResponse {
            file,
            version_id,
            completed_chunks,
        }),
    ))
}

async fn get_file_details(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<i64>,
) -> Result<Json<ApiFile>, ApiError> {
    Ok(Json(state.db.get_file_details(auth.user_id, id).await?))
}

async fn delete_file(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<i64>,
) -> Result<Json<MessageResponse>, ApiError> {
    let keys = state.db.delete_file(auth.user_id, id).await?;
    for k in keys {
        if k != "pending" {
            state.relay.delete_shard(&k);
        }
    }
    Ok(Json(MessageResponse {
        message: "File deleted".into(),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateMediaMetadataRequest {
    media_metadata: String,
}

async fn update_media_metadata(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<i64>,
    Json(req): Json<UpdateMediaMetadataRequest>,
) -> Result<Json<ApiFile>, ApiError> {
    if req.media_metadata.len() > MEDIA_METADATA_MAX_BYTES {
        return Err(ApiError::BadRequest(format!(
            "mediaMetadata exceeds {MEDIA_METADATA_MAX_BYTES} bytes"
        )));
    }
    Ok(Json(
        state
            .db
            .update_file_media_metadata(auth.user_id, id, &req.media_metadata)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkProviderRequest {
    access_key: String,
    secret_key: String,
    region: String,
    bucket: String,
    endpoint_url: String,
    provider_type: String,
}

#[derive(Serialize)]
struct LinkProviderResponse {
    message: String,
    id: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderHealthResponse {
    status: String,
    latency_ms: i64,
}

#[derive(Deserialize)]
struct OAuthSessionRequest {
    provider: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OAuthSessionResponse {
    session_id: String,
}

async fn list_providers(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<ApiProvider>>, ApiError> {
    Ok(Json(state.db.list_providers(auth.user_id).await?))
}

async fn link_provider(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<LinkProviderRequest>,
) -> Result<(StatusCode, Json<LinkProviderResponse>), ApiError> {
    let enc_stub = serde_json::json!({
        "accessKeyLen": req.access_key.len(),
        "secretKeyLen": req.secret_key.len(),
    })
    .to_string();
    let id = state
        .db
        .link_provider(
            auth.user_id,
            &req.provider_type,
            &req.endpoint_url,
            &req.bucket,
            &req.region,
            &enc_stub,
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(LinkProviderResponse {
            message: "Provider linked".into(),
            id,
        }),
    ))
}

async fn delete_provider(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<i64>,
) -> Result<Json<MessageResponse>, ApiError> {
    state.db.delete_provider(auth.user_id, id).await?;
    Ok(Json(MessageResponse {
        message: "Provider unlinked".into(),
    }))
}

async fn check_provider_health(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<i64>,
) -> Result<Json<ProviderHealthResponse>, ApiError> {
    let (status, latency_ms) = state.db.check_provider_health(auth.user_id, id).await?;
    Ok(Json(ProviderHealthResponse { status, latency_ms }))
}

async fn providers_latency(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<HashMap<String, ProviderHealthResponse>>, ApiError> {
    let list = state.db.list_providers(auth.user_id).await?;
    let mut map = HashMap::with_capacity(list.len());
    for p in list {
        map.insert(
            p.id.to_string(),
            ProviderHealthResponse {
                status: p.status,
                latency_ms: p.latency_ms,
            },
        );
    }
    Ok(Json(map))
}

async fn oauth_session(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<OAuthSessionRequest>,
) -> Result<Json<OAuthSessionResponse>, ApiError> {
    let session_id = state
        .db
        .create_oauth_session(auth.user_id, &req.provider)
        .await?;
    Ok(Json(OAuthSessionResponse { session_id }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AllocateShardRequest {
    file_version_id: i64,
    chunk_index: i64,
    chunk_size: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShardAllocation {
    shard_id: i64,
    shard_index: i64,
    provider: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChunkAllocation {
    data_shards: i64,
    parity_shards: i64,
    allocations: Vec<ShardAllocation>,
}

#[derive(Serialize)]
struct AllocateShardResponse {
    allocation: ChunkAllocation,
}

async fn allocate_shards(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<AllocateShardRequest>,
) -> Result<Json<AllocateShardResponse>, ApiError> {
    let (data_shards, parity_shards, rows) = state
        .db
        .allocate_shards(
            auth.user_id,
            req.file_version_id,
            req.chunk_index,
            req.chunk_size,
        )
        .await?;
    let allocations = rows
        .into_iter()
        .map(|(shard_id, shard_index, provider)| ShardAllocation {
            shard_id,
            shard_index,
            provider,
        })
        .collect();
    Ok(Json(AllocateShardResponse {
        allocation: ChunkAllocation {
            data_shards,
            parity_shards,
            allocations,
        },
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UploadShardResponse {
    message: String,
    provider_file_id: String,
}

async fn upload_shard(
    State(state): State<AppState>,
    auth: AuthUser,
    mut multipart: Multipart,
) -> Result<Json<UploadShardResponse>, ApiError> {
    let mut shard_id: Option<i64> = None;
    let mut payload: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::BadRequest(format!("multipart error: {e}")))?
    {
        let name = field.name().unwrap_or("");
        if name == "shardId" {
            let txt = field
                .text()
                .await
                .map_err(|e| ApiError::BadRequest(e.to_string()))?;
            shard_id = Some(
                txt.trim()
                    .parse::<i64>()
                    .map_err(|_| ApiError::BadRequest("invalid shardId".into()))?,
            );
        } else if name == "file" {
            let bytes = field
                .bytes()
                .await
                .map_err(|e| ApiError::BadRequest(e.to_string()))?;
            payload = Some(bytes.to_vec());
        }
    }

    let sid = shard_id.ok_or_else(|| ApiError::BadRequest("missing shardId field".into()))?;
    let bytes = payload.ok_or_else(|| ApiError::BadRequest("missing file field".into()))?;

    let _ = state.db.get_shard_key(auth.user_id, sid).await?;
    let provider_file_id = state.relay.put_shard(sid, &bytes)?;
    state
        .db
        .mark_shard_uploaded(auth.user_id, sid, &provider_file_id)
        .await?;

    Ok(Json(UploadShardResponse {
        message: "Shard uploaded".into(),
        provider_file_id,
    }))
}

async fn download_shard(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let key = state.db.get_shard_key(auth.user_id, id).await?;
    let bytes = state.relay.get_shard(&key)?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(bytes))
        .map_err(|e| ApiError::Internal(e.to_string()))
}

async fn admin_gc(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<MessageResponse>, ApiError> {
    let cutoff = Utc::now() - chrono::Duration::hours(24);
    let removed = state.db.gc_pending_shards(cutoff).await?;
    let count = removed.len();
    for key in removed {
        if key != "pending" {
            state.relay.delete_shard(&key);
        }
    }
    Ok(Json(MessageResponse {
        message: format!("GC removed {count} stale pending shards"),
    }))
}
