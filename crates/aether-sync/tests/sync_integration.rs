//! Phase 6 Mode B multi-device delta sync integration test against `aether-server`.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aether_domain::{CryptoVersion, VolumeId, VolumeKind};
use aether_server::{serve, AppState, RelayBlobStore, ServerDb};
use aether_store::{AetherStore, CreateVolumeInput, MemorySecretStore};
use aether_sync::{RemoteControlClient, SyncCoordinator, TransferLeaseRequest};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn desktop_mode_b_multi_device_sync_roundtrip() {
    let dir = TempDir::new().unwrap();

    // Launch real pure-Rust aether-server
    let server_db = ServerDb::connect_and_migrate(&dir.path().join("srv.db").display().to_string())
        .await
        .unwrap();
    let relay = RelayBlobStore::new(dir.path().join("relay")).unwrap();
    let state = AppState {
        db: server_db,
        relay,
        jwt_secret: Arc::new(b"sync-integration-jwt-secret-key-012345678".to_vec()),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let sd = shutdown.clone();
    tokio::spawn(async move {
        let _ = serve(listener, state, sd).await;
    });
    let base_url = format!("http://{addr}");

    // Authenticate Device A and Device B under the same user
    let client_a = RemoteControlClient::new(&base_url);
    assert_eq!(client_a.health().await.unwrap().status, "ok");
    client_a.register("alice", "alice-auth-hash").await.unwrap();
    client_a.login("alice", "alice-auth-hash").await.unwrap();

    let client_b = RemoteControlClient::new(&base_url);
    client_b.login("alice", "alice-auth-hash").await.unwrap();

    let store_a = AetherStore::open(
        &dir.path().join("dev_a.db"),
        Arc::new(MemorySecretStore::from_bytes([1u8; 32])),
    )
    .await
    .unwrap();
    let store_b = AetherStore::open(
        &dir.path().join("dev_b.db"),
        Arc::new(MemorySecretStore::from_bytes([2u8; 32])),
    )
    .await
    .unwrap();

    // Device A creates a local Crypto v3 volume and pushes to control plane
    let vol_id = VolumeId::new();
    store_a
        .create_volume(CreateVolumeInput {
            id: vol_id.clone(),
            name: "Workstation Vault".into(),
            description: "Mode B Test".into(),
            master_key_fingerprint: "fp-alice".into(),
            kdf_salt: "c2FsdA==".into(),
            crypto_version: CryptoVersion::V3,
            volume_kind: VolumeKind::Standard,
            target_provider_id: None,
            default_data_shards: 10,
            default_parity_shards: 4,
            encrypted_meta: None,
        })
        .await
        .unwrap();

    let coord_a = SyncCoordinator::new(client_a.clone(), dir.path().join("cursor_a.json"));
    let pushed = coord_a.push_local_volumes(&store_a).await.unwrap();
    assert_eq!(pushed, 1);

    // Device B pulls delta -> receives Workstation Vault & persists cursor
    let cp_b = dir.path().join("cursor_b.json");
    let coord_b = SyncCoordinator::new(client_b.clone(), cp_b.clone());
    let report1 = coord_b.sync_once(&store_b).await.unwrap();
    assert_eq!(report1.events_applied, 1);
    assert!(report1.cursor >= 1);

    let synced_vol = store_b.get_volume(&vol_id).await.unwrap();
    assert_eq!(synced_vol.name, "Workstation Vault");

    // Re-creating coordinator after restart resumes from checkpoint with 0 duplicate events
    let coord_b_restart = SyncCoordinator::new(client_b.clone(), cp_b);
    let report2 = coord_b_restart.sync_once(&store_b).await.unwrap();
    assert_eq!(report2.events_applied, 0);
    assert_eq!(report2.cursor, report1.cursor);

    // Lease check
    let lease = client_b
        .request_transfer_lease(&TransferLeaseRequest {
            volume_id: vol_id.to_string(),
            file_id: None,
            relay: false,
        })
        .await
        .unwrap();
    assert_eq!(lease.mode, "direct");

    shutdown.cancel();
}
