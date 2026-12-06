//! Phase 5 integration tests for `aether-vfs` and end-to-end shard self-healing.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aether_domain::{ProviderKind, ShardStatus, VolumeKind};
use aether_engine::{AetherEngine, UploadOptions};
use aether_providers::ProviderConfig;
use aether_store::MemorySecretStore;
use aether_vfs::MountManager;
use secrecy::SecretString;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

fn secrets() -> Arc<MemorySecretStore> {
    Arc::new(MemorySecretStore::from_bytes([0x5a; 32]))
}

async fn send_raw_http(addr: &str, request: &[u8]) -> (String, Vec<u8>) {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(request).await.unwrap();
    let mut resp = Vec::new();
    sock.read_to_end(&mut resp).await.unwrap();
    let split = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let hdr = std::str::from_utf8(&resp[..split]).unwrap().to_owned();
    let body = resp[split + 4..].to_vec();
    (hdr, body)
}

#[tokio::test]
async fn vfs_mount_browse_range_read_write_back_and_auto_unmount() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("vfs.db"), secrets())
        .await
        .unwrap();

    let prov = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: dir.path().join("prov_0"),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("vfs-secret");
    let vol = engine
        .create_volume("DriveVault", "", VolumeKind::Enterprise, Some(prov.id), 1, 0, &pass)
        .await
        .unwrap();

    let staging_root = dir.path().join("staging");
    let mgr = MountManager::new();
    let info = mgr
        .mount_volume(&engine, vol.id.clone(), vol.name.clone(), Some(staging_root.clone()))
        .await
        .unwrap();
    assert!(mgr.is_mounted(&vol.id));

    let rest = info.endpoint_url.strip_prefix("http://").unwrap();
    let (addr, token_prefix) = rest.split_once('/').unwrap();

    // Wrong token must be rejected with 403
    let (bad_hdr, _) = send_raw_http(
        addr,
        format!("OPTIONS /badtoken HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(bad_hdr.starts_with("HTTP/1.1 403 Forbidden"));

    // OPTIONS succeeds with DAV: 1, 2
    let (opt_hdr, _) = send_raw_http(
        addr,
        format!("OPTIONS /{token_prefix}/ HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(opt_hdr.contains("DAV: 1, 2"));

    // MKCOL /Docs creates folder
    let (mkcol_hdr, _) = send_raw_http(
        addr,
        format!("MKCOL /{token_prefix}/Docs HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(mkcol_hdr.starts_with("HTTP/1.1 201 Created"));

    // PUT /Docs/notes.txt writes via EncryptedWriteStaging -> zero-knowledge shards
    let payload = b"Aether-OS VFS confidential document payload 0123456789ABCDEF!";
    let mut put_req = format!(
        "PUT /{token_prefix}/Docs/notes.txt HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    )
    .into_bytes();
    put_req.extend_from_slice(payload);
    let (put_hdr, _) = send_raw_http(addr, &put_req).await;
    assert!(put_hdr.starts_with("HTTP/1.1 201 Created"));

    // Verify staging dir left zero plaintext files behind
    let vol_stage = staging_root.join(vol.id.as_str());
    assert_eq!(std::fs::read_dir(&vol_stage).unwrap().count(), 0);

    // PROPFIND /Docs lists notes.txt
    let (prop_hdr, prop_body) = send_raw_http(
        addr,
        format!("PROPFIND /{token_prefix}/Docs HTTP/1.1\r\nHost: {addr}\r\nDepth: 1\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(prop_hdr.starts_with("HTTP/1.1 207 Multi-Status"));
    let xml = std::str::from_utf8(&prop_body).unwrap();
    assert!(xml.contains("notes.txt"));

    // HTTP Range GET (bytes 10..=29)
    let (get_hdr, get_body) = send_raw_http(
        addr,
        format!("GET /{token_prefix}/Docs/notes.txt HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=10-29\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(get_hdr.starts_with("HTTP/1.1 206 Partial Content"));
    assert_eq!(get_body, &payload[10..=29]);

    // DELETE file then unmount cleanly
    let (del_hdr, _) = send_raw_http(
        addr,
        format!("DELETE /{token_prefix}/Docs/notes.txt HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(del_hdr.starts_with("HTTP/1.1 204 No Content"));

    assert!(mgr.unmount_volume(&vol.id).await);
    assert!(!mgr.is_mounted(&vol.id));
}

#[tokio::test]
async fn vfs_end_to_end_corrupted_shard_self_heal_via_scrub_volume() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("heal.db"), secrets())
        .await
        .unwrap();

    let prov_dir = dir.path().join("prov_0");
    let _p = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: prov_dir.clone(),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("heal-pw");
    let vol = engine
        .create_volume("StandardHeal", "", VolumeKind::Standard, None, 4, 2, &pass)
        .await
        .unwrap();

    let src = dir.path().join("archive.bin");
    let payload: Vec<u8> = (0..32_768u32).map(|i| ((i * 13) % 251) as u8).collect();
    tokio::fs::write(&src, &payload).await.unwrap();

    let uploaded = engine
        .upload_file(
            &vol.id,
            None,
            &src,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(32_768),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Corrupt shard 1 directly on provider storage!
    let details = engine.store().get_file_details(uploaded.id).await.unwrap();
    let bad_shard = &details.chunks[0].shards[1];
    let bad_path = prov_dir.join(&bad_shard.provider_file_id);
    let mut corrupted = tokio::fs::read(&bad_path).await.unwrap();
    corrupted[5] ^= 0xff;
    tokio::fs::write(&bad_path, &corrupted).await.unwrap();

    // Proactive volume scrub detects mismatch, marks/repairs from RS parity, and restores Healthy.
    let queued = engine.enqueue_scrub_volume(&vol.id).await.unwrap();
    assert_eq!(queued, 1);
    let processed = engine.drain_jobs().await.unwrap();
    assert!(processed >= 1);

    let repaired = engine.store().get_file_details(uploaded.id).await.unwrap();
    assert_eq!(repaired.chunks[0].shards[1].status, ShardStatus::Healthy);

    // Mounted WebDAV GET returns intact plaintext after self-heal.
    let mgr = MountManager::new();
    let info = mgr
        .mount_volume(&engine, vol.id.clone(), vol.name.clone(), None)
        .await
        .unwrap();
    let rest = info.endpoint_url.strip_prefix("http://").unwrap();
    let (addr, token_prefix) = rest.split_once('/').unwrap();
    let (hdr, body) = send_raw_http(
        addr,
        format!("GET /{token_prefix}/archive.bin HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(hdr.starts_with("HTTP/1.1 200 OK"));
    assert_eq!(body, payload);
    mgr.unmount_all().await;
}

#[tokio::test]
async fn webdav_windows_compatibility_discovery_chunked_put_and_proppatch() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("compat.db"), secrets())
        .await
        .unwrap();

    let prov = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: dir.path().join("prov_0"),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("compat-pw");
    let vol = engine
        .create_volume("Compat", "", VolumeKind::Enterprise, Some(prov.id), 1, 0, &pass)
        .await
        .unwrap();

    let mgr = MountManager::new();
    let info = mgr
        .mount_volume(&engine, vol.id.clone(), vol.name.clone(), None)
        .await
        .unwrap();

    let rest = info.endpoint_url.strip_prefix("http://").unwrap();
    let (addr, token_prefix) = rest.split_once('/').unwrap();

    // 1. OPTIONS / returns 200 DAV: 1, 2 for Windows WebClient discovery without leaking token
    let (opt_root, _) = send_raw_http(
        addr,
        format!("OPTIONS / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(opt_root.starts_with("HTTP/1.1 200 OK"));
    assert!(opt_root.contains("DAV: 1, 2"));
    assert!(opt_root.contains("MS-Author-Via: DAV"));

    // 2. PROPFIND / (Depth: 0) returns 207 empty collection without exposing token
    let (prop_root, prop_root_body) = send_raw_http(
        addr,
        format!("PROPFIND / HTTP/1.1\r\nHost: {addr}\r\nDepth: 0\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await;
    assert!(prop_root.starts_with("HTTP/1.1 207 Multi-Status"));
    let root_xml = std::str::from_utf8(&prop_root_body).unwrap();
    assert!(!root_xml.contains(token_prefix));

    // 3. /DavWWWRoot/<token>/... PUT with Expect: 100-continue & Transfer-Encoding: chunked
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let put_headers = format!(
        "PUT /DavWWWRoot/{token_prefix}/chunked.txt HTTP/1.1\r\nHost: {addr}\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    sock.write_all(put_headers.as_bytes()).await.unwrap();
    sock.flush().await.unwrap();

    let mut cont_buf = [0u8; 64];
    let n = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        sock.read(&mut cont_buf),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(std::str::from_utf8(&cont_buf[..n])
        .unwrap()
        .starts_with("HTTP/1.1 100 Continue"));

    sock.write_all(b"5\r\nHello\r\n7\r\n World!\r\n0\r\n\r\n")
        .await
        .unwrap();
    let mut put_resp = Vec::new();
    sock.read_to_end(&mut put_resp).await.unwrap();
    let put_str = std::str::from_utf8(&put_resp).unwrap();
    assert!(put_str.starts_with("HTTP/1.1 201 Created"));

    // 4. PROPFIND on /DavWWWRoot/<token>/ includes GMT date & ETag
    let (dav_hdr, dav_body) = send_raw_http(
        addr,
        format!(
            "PROPFIND /DavWWWRoot/{token_prefix}/ HTTP/1.1\r\nHost: {addr}\r\nDepth: 1\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .await;
    assert!(dav_hdr.starts_with("HTTP/1.1 207 Multi-Status"));
    let dav_xml = std::str::from_utf8(&dav_body).unwrap();
    assert!(dav_xml.contains("chunked.txt"));
    assert!(dav_xml.contains("GMT</d:getlastmodified>"));
    assert!(dav_xml.contains("<d:getetag>"));

    // 5. PROPPATCH succeeds with 207 Multi-Status (200 OK)
    let proppatch_body = r#"<?xml version="1.0"?><d:propertyupdate xmlns:d="DAV:"><d:set><d:prop><d:Win32FileAttributes>00000020</d:Win32FileAttributes></d:prop></d:set></d:propertyupdate>"#;
    let (pp_hdr, pp_body) = send_raw_http(
        addr,
        format!(
            "PROPPATCH /{token_prefix}/chunked.txt HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{proppatch_body}",
            proppatch_body.len()
        )
        .as_bytes(),
    )
    .await;
    assert!(pp_hdr.starts_with("HTTP/1.1 207 Multi-Status"));
    assert!(std::str::from_utf8(&pp_body).unwrap().contains("200 OK"));

    // 6. GET verifies chunked upload contents
    let (get_hdr, get_body) = send_raw_http(
        addr,
        format!(
            "GET /{token_prefix}/chunked.txt HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .await;
    assert!(get_hdr.starts_with("HTTP/1.1 200 OK"));
    assert_eq!(get_body, b"Hello World!");

    // 7. DNS rebinding (`Host: evil.com`) must be blocked with 403 Forbidden
    let port_str = addr.split(':').nth(1).unwrap();
    let (rebind_hdr, _) = send_raw_http(
        addr,
        format!(
            "GET /{token_prefix}/chunked.txt HTTP/1.1\r\nHost: evil.com:{port_str}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .await;
    assert!(rebind_hdr.starts_with("HTTP/1.1 403 Forbidden"));

    // 8. Windows WebClient `127.0.0.1@port` Host format stays compatible
    let (wc_hdr, _) = send_raw_http(
        addr,
        format!(
            "OPTIONS / HTTP/1.1\r\nHost: 127.0.0.1@{port_str}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .await;
    assert!(wc_hdr.starts_with("HTTP/1.1 200 OK"));

    mgr.unmount_all().await;
}

#[cfg(target_os = "windows")]
#[tokio::test]
#[ignore = "Requires Windows WebClient service and free drive letter"]
async fn windows_live_webclient_drive_mount_roundtrip() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("live.db"), secrets())
        .await
        .unwrap();

    let prov = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: dir.path().join("prov_0"),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("live-pw");
    let vol = engine
        .create_volume("LiveDrive", "", VolumeKind::Enterprise, Some(prov.id), 1, 0, &pass)
        .await
        .unwrap();

    let hello = b"Decrypted via Windows Drive Letter!";
    engine
        .upload_bytes(
            &vol.id,
            None,
            "hello.txt",
            "text/plain",
            hello.to_vec().into(),
            UploadOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let mgr = MountManager::with_os_drive();
    let info = mgr
        .mount_volume(&engine, vol.id.clone(), vol.name.clone(), None)
        .await
        .unwrap();

    let drive = info
        .mount_point
        .clone()
        .expect("Windows should assign a drive letter");

    // Verify reading and writing directly through the OS drive letter (e.g. Z:\)
    let read_path = format!("{drive}\\hello.txt");
    let got = tokio::task::spawn_blocking(move || std::fs::read(read_path))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, hello);

    let write_path = format!("{drive}\\created_on_drive.txt");
    tokio::task::spawn_blocking(move || std::fs::write(write_path, b"Written via Z drive!"))
        .await
        .unwrap()
        .unwrap();

    let listing = engine.list_directory(&vol.id, None).await.unwrap();
    assert!(listing.files.iter().any(|f| f.name == "created_on_drive.txt"));

    assert!(mgr.unmount_volume(&vol.id).await);
}
