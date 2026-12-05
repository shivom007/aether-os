#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Integration tests for `aether-providers`.

use std::sync::Arc;

use aether_providers::{
    bytes_to_stream, collect_stream, start_pkce_loopback, LocalFsProvider, ManagedProvider,
    OAuthProviderKind, StorageProvider,
};
use bytes::Bytes;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn local_provider_upload_range_download_delete_health() {
    let dir = TempDir::new().unwrap();
    let provider = ManagedProvider::new(Arc::new(LocalFsProvider::new(dir.path().to_path_buf())));
    let cancel = CancellationToken::new();

    let payload = Bytes::from_static(b"0123456789abcdef_aether_shard_payload");
    let receipt = provider
        .upload_shard(
            "shard_0",
            payload.len() as u64,
            bytes_to_stream(payload.clone(), 7),
            cancel.clone(),
        )
        .await
        .unwrap();
    assert_eq!(receipt.bytes_written, payload.len() as u64);

    // Full download
    let stream = provider
        .download_shard(&receipt.provider_file_id, None, cancel.clone())
        .await
        .unwrap();
    let downloaded = collect_stream(stream, &cancel).await.unwrap();
    assert_eq!(downloaded, payload);

    // Range download
    let range_stream = provider
        .download_shard(&receipt.provider_file_id, Some(4..12), cancel.clone())
        .await
        .unwrap();
    let sliced = collect_stream(range_stream, &cancel).await.unwrap();
    assert_eq!(sliced.as_ref(), b"456789ab");

    // Health check & EWMA
    let health = provider.check_health().await.unwrap();
    assert!(health.healthy);

    // Delete
    provider
        .delete_shard(&receipt.provider_file_id)
        .await
        .unwrap();
    assert!(provider
        .download_shard(&receipt.provider_file_id, None, cancel)
        .await
        .is_err());
}

#[tokio::test]
async fn oauth_pkce_loopback_captures_code_and_verifies_state() {
    let handle = start_pkce_loopback(OAuthProviderKind::Dropbox, "test-client-id")
        .await
        .unwrap();
    assert!(handle.authorize_url.contains("code_challenge="));
    assert!(handle.authorize_url.contains("code_challenge_method=S256"));

    // Extract port from redirect_uri http://127.0.0.1:<port>/callback
    let addr = handle
        .redirect_uri
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let state = handle.pkce.state.clone();

    let client_task = tokio::spawn(async move {
        let mut sock = TcpStream::connect(&addr).await.unwrap();
        let req = format!(
            "GET /callback?code=auth_code_xyz&state={state} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        );
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        sock.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(resp_str.contains("200 OK"));
    });

    let code = handle.wait_for_code.await.unwrap();
    assert_eq!(code, "auth_code_xyz");
    client_task.await.unwrap();
}
