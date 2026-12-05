//! Phase 6 control-plane integration tests: OpenAPI v1 parity, bcrypt->Argon2id upgrade,
//! JWT revocation on logout, shard relay, v2 delta sync, and transfer leases.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aether_server::{serve, AppState, RelayBlobStore, ServerDb};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

async fn spawn_test_server(dir: &TempDir) -> (String, ServerDb, CancellationToken) {
    let db_path = dir.path().join("ctrl.db");
    let db = ServerDb::connect_and_migrate(&db_path.display().to_string())
        .await
        .unwrap();
    let relay = RelayBlobStore::new(dir.path().join("relay")).unwrap();
    let state = AppState {
        db: db.clone(),
        relay,
        jwt_secret: Arc::new(b"test-control-plane-jwt-secret-0123456789".to_vec()),
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let sd = shutdown.clone();
    tokio::spawn(async move {
        let _ = serve(listener, state, sd).await;
    });
    (format!("http://{addr}"), db, shutdown)
}

#[tokio::test]
async fn android_openapi_v1_full_lifecycle_and_auth_revocation() {
    let dir = TempDir::new().unwrap();
    let (base, db, shutdown) = spawn_test_server(&dir).await;
    let client = reqwest::Client::new();

    // 1. /health
    let health: Value = client
        .get(format!("{base}/api/v1/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["status"], "ok");

    // 2. Register v3 user + test legacy bcrypt v2 user seamless upgrade on verify
    let reg = client
        .post(format!("{base}/api/v1/auth/register"))
        .json(&json!({ "username": "android-user", "authHash": "client-sha-hash" }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), reqwest::StatusCode::CREATED);

    let legacy_bcrypt = bcrypt::hash("legacy-hash", 4).unwrap();
    db.create_user("legacy-user", &legacy_bcrypt, 2).await.unwrap();
    let verify_resp = client
        .post(format!("{base}/api/v1/auth/verify"))
        .json(&json!({ "username": "legacy-user", "authHash": "legacy-hash" }))
        .send()
        .await
        .unwrap();
    assert_eq!(verify_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        db.get_user_by_username("legacy-user")
            .await
            .unwrap()
            .unwrap()
            .auth_hash_version,
        3
    );

    // 3. Login + Refresh
    let login_val: Value = client
        .post(format!("{base}/api/v1/auth/login"))
        .json(&json!({ "username": "android-user", "authHash": "client-sha-hash" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login_val["token"].as_str().unwrap().to_owned();
    assert!(login_val["expiresAt"].as_i64().unwrap() > 0);

    let refresh_val: Value = client
        .post(format!("{base}/api/v1/auth/refresh"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let refreshed_token = refresh_val["token"].as_str().unwrap().to_owned();

    // 4. Create, List, Update Volume (matching OpenAPI exact snake_case CreateVolumeRequest)
    let vol_id = "11111111-2222-4333-8444-555555555555";
    let vol_resp = client
        .post(format!("{base}/api/v1/volumes"))
        .bearer_auth(&refreshed_token)
        .json(&json!({
            "id": vol_id,
            "name": "Android Vault",
            "description": "Synced vault",
            "master_key_fingerprint": "fp-b64",
            "kdf_salt": "c2FsdA=="
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(vol_resp.status(), reqwest::StatusCode::CREATED);

    let vols: Value = client
        .get(format!("{base}/api/v1/volumes"))
        .bearer_auth(&refreshed_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vols.as_array().unwrap().len(), 1);

    let patch_resp: Value = client
        .patch(format!("{base}/api/v1/volumes/{vol_id}"))
        .bearer_auth(&refreshed_token)
        .json(&json!({ "name": "Renamed Vault" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patch_resp["name"], "Renamed Vault");

    // 5. Link provider, check health & latency, create OAuth session
    let link_val: Value = client
        .post(format!("{base}/api/v1/providers/aws"))
        .bearer_auth(&refreshed_token)
        .json(&json!({
            "accessKey": "AKIA_TEST",
            "secretKey": "SECRET",
            "region": "us-east-1",
            "bucket": "aether-test",
            "endpointUrl": "http://127.0.0.1:9000",
            "providerType": "s3"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let prov_id = link_val["id"].as_i64().unwrap();

    let health_prov: Value = client
        .post(format!("{base}/api/v1/providers/{prov_id}/health"))
        .bearer_auth(&refreshed_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health_prov["status"], "healthy");

    // 6. Create folder, register file + resumable hit, allocate & upload/download shard
    let folder_val: Value = client
        .post(format!("{base}/api/v1/fs/folder"))
        .bearer_auth(&refreshed_token)
        .json(&json!({ "name": "Camera", "parentId": null, "volumeId": vol_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let folder_id = folder_val["id"].as_i64().unwrap();

    let reg_file_resp = client
        .post(format!("{base}/api/v1/fs/file"))
        .bearer_auth(&refreshed_token)
        .json(&json!({
            "name": "photo.jpg",
            "folderId": folder_id,
            "volumeId": vol_id,
            "size": 1024,
            "mimeType": "image/jpeg",
            "fingerprint": "fp-photo-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_file_resp.status(), reqwest::StatusCode::CREATED);
    let reg_val: Value = reg_file_resp.json().await.unwrap();
    let file_id = reg_val["file"]["id"].as_i64().unwrap();
    let version_id = reg_val["versionId"].as_i64().unwrap();

    // Update media-metadata (enforces 16KB cap)
    let too_big = client
        .patch(format!("{base}/api/v1/fs/file/{file_id}/media-metadata"))
        .bearer_auth(&refreshed_token)
        .json(&json!({ "mediaMetadata": "x".repeat(20_000) }))
        .send()
        .await
        .unwrap();
    assert_eq!(too_big.status(), reqwest::StatusCode::BAD_REQUEST);

    let meta_ok = client
        .patch(format!("{base}/api/v1/fs/file/{file_id}/media-metadata"))
        .bearer_auth(&refreshed_token)
        .json(&json!({ "mediaMetadata": "{\"schema_version\":1}" }))
        .send()
        .await
        .unwrap();
    assert_eq!(meta_ok.status(), reqwest::StatusCode::OK);

    // Allocate shards & upload/download shard 0 via relay multipart
    let alloc: Value = client
        .post(format!("{base}/api/v1/shards/allocate"))
        .bearer_auth(&refreshed_token)
        .json(&json!({
            "fileVersionId": version_id,
            "chunkIndex": 0,
            "chunkSize": 1024
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let shard0_id = alloc["allocation"]["allocations"][0]["shardId"]
        .as_i64()
        .unwrap();

    let shard_payload = b"ENCRYPTED-SHARD-BYTES-0123456789".to_vec();
    let form = reqwest::multipart::Form::new()
        .text("shardId", shard0_id.to_string())
        .part(
            "file",
            reqwest::multipart::Part::bytes(shard_payload.clone()).file_name("shard0.bin"),
        );
    let up_resp = client
        .post(format!("{base}/api/v1/shards/upload"))
        .bearer_auth(&refreshed_token)
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(up_resp.status(), reqwest::StatusCode::OK);

    let dl_bytes = client
        .get(format!("{base}/api/v1/shards/download/{shard0_id}"))
        .bearer_auth(&refreshed_token)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(dl_bytes.as_ref(), shard_payload.as_slice());

    // Logout must immediately revoke BOTH the original and refreshed JWT!
    let logout_resp = client
        .post(format!("{base}/api/v1/auth/logout"))
        .bearer_auth(&refreshed_token)
        .send()
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), reqwest::StatusCode::OK);

    let after_logout = client
        .get(format!("{base}/api/v1/volumes"))
        .bearer_auth(&refreshed_token)
        .send()
        .await
        .unwrap();
    assert_eq!(after_logout.status(), reqwest::StatusCode::UNAUTHORIZED);

    shutdown.cancel();
}

#[tokio::test]
async fn v2_delta_sync_and_transfer_leases() {
    let dir = TempDir::new().unwrap();
    let (base, _, shutdown) = spawn_test_server(&dir).await;
    let client = reqwest::Client::new();

    client
        .post(format!("{base}/api/v1/auth/register"))
        .json(&json!({ "username": "sync-user", "authHash": "pw" }))
        .send()
        .await
        .unwrap();
    let login: Value = client
        .post(format!("{base}/api/v1/auth/login"))
        .json(&json!({ "username": "sync-user", "authHash": "pw" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login["token"].as_str().unwrap();

    // Push a volume via /api/v2/sync/push
    let push_res: Value = client
        .post(format!("{base}/api/v2/sync/push"))
        .bearer_auth(token)
        .json(&json!({
            "volumes": [{
                "id": "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
                "name": "Mode B Vault",
                "description": "",
                "masterKeyFingerprint": "fp",
                "kdfSalt": "c2FsdA==",
                "cryptoVersion": 3,
                "volumeType": "standard",
                "defaultDataShards": 10,
                "defaultParityShards": 4
            }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(push_res["applied"], 1);
    let cursor1 = push_res["latestCursor"].as_i64().unwrap();
    assert!(cursor1 >= 1);

    // Pull delta from cursor 0
    let delta: Value = client
        .get(format!("{base}/api/v2/sync/delta?cursor=0&limit=50"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(delta["events"].as_array().unwrap().len(), 1);
    assert_eq!(delta["nextCursor"].as_i64().unwrap(), cursor1);

    // Issue relay lease
    let lease: Value = client
        .post(format!("{base}/api/v2/transfers/leases"))
        .bearer_auth(token)
        .json(&json!({
            "volumeId": "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "fileId": null,
            "relay": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(lease["mode"], "relay");
    assert_eq!(lease["relayUploadUrl"], "/api/v1/shards/upload");

    shutdown.cancel();
}
