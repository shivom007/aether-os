//! # aether-sync
//!
//! Desktop Mode B control-plane synchronization client targeting `aether-server`
//! (`POST /api/v2/sync/push`, `GET /api/v2/sync/delta`, `POST /api/v2/transfers/leases`).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod client;
pub mod coordinator;
pub mod error;
pub mod iroh_server;
pub mod peer_protocol;
pub mod protocol;
pub mod tls_server;

pub use client::RemoteControlClient;
pub use coordinator::{SyncCoordinator, SyncReport};
pub use error::SyncError;
pub use iroh_server::{load_or_create_iroh_endpoint, serve_iroh_router};
pub use peer_protocol::{
    compute_pairing_proof, generate_random_secret_b64url, hash_bearer_token, open_json_bundle,
    seal_json_bundle, verify_pairing_proof, DelegatedPairingResponse, PairRequest,
    PairResponseBundle, PairingPayload, PeerClient, PeerHealthResponse, PeerSyncRequest,
    PeerSyncResponse, SealedPairResponse, SyncedProviderPayload,
};
pub use tls_server::{load_or_create_node_tls_identity, serve_tls_router};
pub use protocol::{
    AuthTokenResponse, HealthResponse, SyncCheckpoint, SyncDeltaEvent, SyncDeltaResponse,
    SyncPushResponse, SyncPushVolume, TransferLeaseRequest, TransferLeaseResponse,
};
