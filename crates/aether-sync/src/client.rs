//! HTTP client targeting `aether-server` (`/api/v1/auth/*` and `/api/v2/*`).

use std::sync::{Arc, RwLock};

use serde::de::DeserializeOwned;
use serde_json::json;

use crate::protocol::{
    AuthTokenResponse, HealthResponse, SyncDeltaResponse, SyncPushResponse, SyncPushVolume,
    TransferLeaseRequest, TransferLeaseResponse,
};
use crate::SyncError;

/// Async HTTP client for Mode B remote control-plane sync.
#[derive(Clone)]
pub struct RemoteControlClient {
    base_url: String,
    http: reqwest::Client,
    bearer_token: Arc<RwLock<Option<String>>>,
}

impl RemoteControlClient {
    /// Create a client targeting `base_url` (e.g. `http://127.0.0.1:8080`).
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            http: reqwest::Client::new(),
            bearer_token: Arc::new(RwLock::new(None)),
        }
    }

    /// Set a previously saved bearer JWT directly.
    pub fn set_token(&self, token: Option<String>) {
        if let Ok(mut guard) = self.bearer_token.write() {
            *guard = token;
        }
    }

    /// Return current bearer JWT if signed in.
    pub fn token(&self) -> Option<String> {
        self.bearer_token.read().ok().and_then(|g| g.clone())
    }

    fn require_token(&self) -> Result<String, SyncError> {
        self.token().ok_or_else(|| SyncError::Api {
            status: 401,
            message: "not signed in to remote control plane".into(),
        })
    }

    async fn decode_json<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T, SyncError> {
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            let msg = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(ToOwned::to_owned))
                .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned());
            return Err(SyncError::Api {
                status: status.as_u16(),
                message: msg,
            });
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Query `GET /api/v1/health`.
    pub async fn health(&self) -> Result<HealthResponse, SyncError> {
        let resp = self
            .http
            .get(format!("{}/api/v1/health", self.base_url))
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    /// Register an account via `POST /api/v1/auth/register`.
    pub async fn register(&self, username: &str, auth_hash: &str) -> Result<(), SyncError> {
        let resp = self
            .http
            .post(format!("{}/api/v1/auth/register", self.base_url))
            .json(&json!({ "username": username, "authHash": auth_hash }))
            .send()
            .await?;
        let _: serde_json::Value = Self::decode_json(resp).await?;
        Ok(())
    }

    /// Authenticate via `POST /api/v1/auth/login` and store the returned session JWT.
    pub async fn login(
        &self,
        username: &str,
        auth_hash: &str,
    ) -> Result<AuthTokenResponse, SyncError> {
        let resp = self
            .http
            .post(format!("{}/api/v1/auth/login", self.base_url))
            .json(&json!({ "username": username, "authHash": auth_hash }))
            .send()
            .await?;
        let parsed: AuthTokenResponse = Self::decode_json(resp).await?;
        self.set_token(Some(parsed.token.clone()));
        Ok(parsed)
    }

    /// Refresh the current bearer token via `POST /api/v1/auth/refresh`.
    pub async fn refresh(&self) -> Result<AuthTokenResponse, SyncError> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/api/v1/auth/refresh", self.base_url))
            .bearer_auth(tok)
            .send()
            .await?;
        let parsed: AuthTokenResponse = Self::decode_json(resp).await?;
        self.set_token(Some(parsed.token.clone()));
        Ok(parsed)
    }

    /// Revoke active session tokens on the server and clear the stored JWT.
    pub async fn logout(&self) -> Result<(), SyncError> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/api/v1/auth/logout", self.base_url))
            .bearer_auth(tok)
            .send()
            .await?;
        let _: serde_json::Value = Self::decode_json(resp).await?;
        self.set_token(None);
        Ok(())
    }

    /// Pull incremental delta events strictly after `cursor`.
    pub async fn pull_delta(&self, cursor: i64, limit: i64) -> Result<SyncDeltaResponse, SyncError> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!("{}/api/v2/sync/delta", self.base_url))
            .query(&[("cursor", cursor), ("limit", limit)])
            .bearer_auth(tok)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    /// Push local volume metadata changes to `POST /api/v2/sync/push`.
    pub async fn push_volumes(
        &self,
        volumes: Vec<SyncPushVolume>,
    ) -> Result<SyncPushResponse, SyncError> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/api/v2/sync/push", self.base_url))
            .bearer_auth(tok)
            .json(&json!({ "volumes": volumes }))
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    /// Request a transfer lease (`POST /api/v2/transfers/leases`).
    pub async fn request_transfer_lease(
        &self,
        req: &TransferLeaseRequest,
    ) -> Result<TransferLeaseResponse, SyncError> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/api/v2/transfers/leases", self.base_url))
            .bearer_auth(tok)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }
}
