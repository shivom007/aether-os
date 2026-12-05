//! Authentication: Argon2id v3 + legacy bcrypt v2 verification and revocable HS256 JWTs.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::Utc;
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::{ApiError, AppState};

type HmacSha256 = Hmac<Sha256>;

/// JWT claims embedded in session tokens issued by `/api/v1/auth/login` and `/refresh`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    /// Subject (`username`).
    pub sub: String,
    /// Numeric `users.id`.
    pub uid: i64,
    /// Session generation matched against `users.auth_version` (incremented on logout).
    pub ver: i64,
    /// Issued-at UNIX seconds.
    pub iat: i64,
    /// Expiration UNIX seconds.
    pub exp: i64,
}

/// Authenticated caller extracted from `Authorization: Bearer <token>`.
#[derive(Debug, Clone)]
pub struct AuthUser {
    /// Authenticated user row id.
    pub user_id: i64,
    /// Authenticated username.
    pub username: String,
}

/// Hash a user auth secret using Argon2id (`auth_hash_version = 3`).
pub fn hash_auth_v3(auth_hash: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut OsRng);
    let parsed = Argon2::default()
        .hash_password(auth_hash.as_bytes(), &salt)
        .map_err(|e| ApiError::Internal(format!("argon2id hash failed: {e}")))?;
    Ok(parsed.to_string())
}

/// Verify an incoming `auth_hash` against either legacy `bcrypt` (v2) or `Argon2id` (v3).
pub fn verify_auth_hash(raw: &str, stored: &str, version: i64) -> Result<bool, ApiError> {
    if version == 2 || stored.starts_with("$2") {
        return bcrypt::verify(raw, stored)
            .map_err(|e| ApiError::Internal(format!("bcrypt verify failed: {e}")));
    }
    let parsed = PasswordHash::new(stored)
        .map_err(|e| ApiError::Internal(format!("malformed argon2id hash: {e}")))?;
    Ok(Argon2::default()
        .verify_password(raw.as_bytes(), &parsed)
        .is_ok())
}

/// Issue a signed HS256 JWT valid for `ttl_secs`.
pub fn issue_jwt(
    secret: &[u8],
    user_id: i64,
    username: &str,
    auth_version: i64,
    ttl_secs: i64,
) -> Result<(String, i64), ApiError> {
    let now = Utc::now().timestamp();
    let exp = now + ttl_secs;
    let claims = Claims {
        sub: username.to_owned(),
        uid: user_id,
        ver: auth_version,
        iat: now,
        exp,
    };

    let header_b64 = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims_json =
        serde_json::to_vec(&claims).map_err(|e| ApiError::Internal(e.to_string()))?;
    let claims_b64 = URL_SAFE_NO_PAD.encode(&claims_json);
    let signing_input = format!("{header_b64}.{claims_b64}");

    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| ApiError::Internal(format!("hmac key invalid: {e}")))?;
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok((format!("{signing_input}.{sig_b64}"), exp))
}

/// Verify an HS256 JWT signature and expiration timestamp cleanly.
pub fn verify_jwt(secret: &[u8], token: &str) -> Result<Claims, ApiError> {
    let mut segs = token.split('.');
    let (Some(hdr), Some(payload), Some(sig), None) =
        (segs.next(), segs.next(), segs.next(), segs.next())
    else {
        return Err(ApiError::Unauthorized("malformed bearer token".into()));
    };

    let signing_input = format!("{hdr}.{payload}");
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig)
        .map_err(|_| ApiError::Unauthorized("invalid token signature encoding".into()))?;
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| ApiError::Internal(format!("hmac key invalid: {e}")))?;
    mac.update(signing_input.as_bytes());
    mac.verify_slice(&sig_bytes)
        .map_err(|_| ApiError::Unauthorized("invalid token signature".into()))?;

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| ApiError::Unauthorized("invalid token payload encoding".into()))?;
    let claims: Claims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| ApiError::Unauthorized("invalid token claims".into()))?;

    if claims.exp <= Utc::now().timestamp() {
        return Err(ApiError::Unauthorized("token expired".into()));
    }
    Ok(claims)
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth_hdr = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| ApiError::Unauthorized("missing Authorization header".into()))?;
        let token = auth_hdr
            .strip_prefix("Bearer ")
            .ok_or_else(|| ApiError::Unauthorized("expected Bearer token".into()))?;

        let claims = verify_jwt(&state.jwt_secret, token)?;
        let user = state
            .db
            .get_user_by_id(claims.uid)
            .await?
            .ok_or_else(|| ApiError::Unauthorized("account not found".into()))?;

        if user.auth_version != claims.ver {
            return Err(ApiError::Unauthorized("session revoked".into()));
        }

        Ok(Self {
            user_id: user.id,
            username: user.username,
        })
    }
}
