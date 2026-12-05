//! # aether-server
//!
//! Pure-Rust remote control plane API server (`axum` + `sqlx`) with full
//! OpenAPI v1 parity (`packages/contracts/openapi/aether-api.yaml`), `/api/v2/sync/delta`
//! incremental sync, `/api/v2/transfers/leases`, and optional shard relay storage.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod auth;
pub mod db;
pub mod error;
pub mod relay;
pub mod routes;

use std::sync::Arc;

use axum::Router;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

pub use db::{ApiFile, ApiFolder, ApiProvider, ApiVolume, ServerDb, SyncEventRecord};
pub use error::{ApiError, ErrorBody};
pub use relay::RelayBlobStore;

/// Shared server state passed to Axum extractors and route handlers.
#[derive(Clone)]
pub struct AppState {
    /// SQLite or PostgreSQL control-plane database pool.
    pub db: ServerDb,
    /// Optional disk relay store for `/api/v1/shards/upload` & `/download/{id}`.
    pub relay: RelayBlobStore,
    /// HMAC-SHA256 signing secret for session JWTs.
    pub jwt_secret: Arc<Vec<u8>>,
}

/// Build the complete `/api/v1/*` and `/api/v2/*` Axum router.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .nest("/api/v1", routes::v1::router())
        .nest("/api/v2", routes::v2::router())
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// Serve `state` on `listener` until `shutdown` is cancelled.
pub async fn serve(
    listener: TcpListener,
    state: AppState,
    shutdown: CancellationToken,
) -> std::io::Result<()> {
    let app = build_router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.cancelled().await;
        })
        .await
}
