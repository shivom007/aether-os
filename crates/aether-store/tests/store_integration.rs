#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Integration tests for `aether-store`.

use std::sync::Arc;

use aether_domain::{
    CryptoVersion, FileUuid, JobStatus, JobType, ProviderKind, RsCodec, VolumeId, VolumeKind,
};
use aether_store::{
    AllocateChunkInput, AetherStore, CreateVolumeInput, MemorySecretStore, RegisterFileInput,
    StoreError,
};
use chrono::{Duration, Utc};

fn mem_secrets() -> Arc<MemorySecretStore> {
    Arc::new(MemorySecretStore::from_bytes([0x55; 32]))
}

#[tokio::test]
async fn provider_encryption_and_folder_guards() {
    let store = AetherStore::open_in_memory(mem_secrets()).await.unwrap();
    let p = store
        .create_provider(
            ProviderKind::S3,
            "My S3",
            br#"{"access_key":"AKIA","secret_key":"SEC"}"#,
        )
        .await
        .unwrap();
    let (loaded, cfg) = store.get_provider_with_config(p.id).await.unwrap();
    assert_eq!(loaded.display_name, "My S3");
    assert_eq!(
        std::str::from_utf8(&cfg).unwrap(),
        r#"{"access_key":"AKIA","secret_key":"SEC"}"#
    );

    let vol = store
        .create_volume(CreateVolumeInput {
            id: VolumeId::new(),
            name: "Standard".into(),
            description: String::new(),
            master_key_fingerprint: "fp".into(),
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

    let root_folder = store
        .create_folder(&vol.id, None, "docs", None)
        .await
        .unwrap();
    let child_folder = store
        .create_folder(&vol.id, Some(root_folder.id), "sub", None)
        .await
        .unwrap();

    // Non-empty parent folder delete fails.
    assert!(matches!(
        store.delete_folder(root_folder.id).await,
        Err(StoreError::Conflict(_))
    ));

    store.delete_folder(child_folder.id).await.unwrap();
    store.delete_folder(root_folder.id).await.unwrap();
}

#[tokio::test]
async fn standard_10_4_resumable_and_job_lifecycle() {
    let store = AetherStore::open_in_memory(mem_secrets()).await.unwrap();
    let p1 = store
        .create_provider(ProviderKind::Local, "L1", br#"{"root":"a"}"#)
        .await
        .unwrap();
    let p2 = store
        .create_provider(ProviderKind::Local, "L2", br#"{"root":"b"}"#)
        .await
        .unwrap();

    let vol = store
        .create_volume(CreateVolumeInput {
            id: VolumeId::new(),
            name: "Std".into(),
            description: String::new(),
            master_key_fingerprint: "fp".into(),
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

    let reg = store
        .register_file(RegisterFileInput {
            uuid: FileUuid::new(),
            volume_id: vol.id.clone(),
            folder_id: None,
            name: "archive.tar".into(),
            size_bytes: 20_000_000,
            mime_type: "application/x-tar".into(),
            thumbnail_ref: None,
            fingerprint: Some("fp-std-1".into()),
            media_metadata: None,
            encrypted_meta: None,
            crypto_version: CryptoVersion::V3,
            wrapped_dek: Some(vec![7; 60]),
        })
        .await
        .unwrap();

    // Chunk 0: 14 healthy shards -> complete.
    let c0 = store
        .allocate_chunk_and_shards(AllocateChunkInput {
            file_version_id: reg.version.id,
            chunk_index: 0,
            chunk_size: 10_000_000,
            plain_size: 10_000_000,
            cipher_size: 10_000_016,
            data_shards: 10,
            parity_shards: 4,
            rs_codec: RsCodec::LeopardSimd,
            provider_ids: vec![p1.id, p2.id],
        })
        .await
        .unwrap();
    for s in &c0.shards {
        store
            .mark_shard_healthy(s.id, format!("id_{}", s.id), None)
            .await
            .unwrap();
    }

    // Chunk 1: only 13 healthy shards -> NOT complete.
    let c1 = store
        .allocate_chunk_and_shards(AllocateChunkInput {
            file_version_id: reg.version.id,
            chunk_index: 1,
            chunk_size: 10_000_000,
            plain_size: 10_000_000,
            cipher_size: 10_000_016,
            data_shards: 10,
            parity_shards: 4,
            rs_codec: RsCodec::LeopardSimd,
            provider_ids: vec![p1.id, p2.id],
        })
        .await
        .unwrap();
    for s in &c1.shards[..13] {
        store
            .mark_shard_healthy(s.id, format!("id_{}", s.id), None)
            .await
            .unwrap();
    }

    let resumed = store
        .register_file(RegisterFileInput {
            uuid: FileUuid::new(),
            volume_id: vol.id,
            folder_id: None,
            name: "archive.tar".into(),
            size_bytes: 20_000_000,
            mime_type: "application/x-tar".into(),
            thumbnail_ref: None,
            fingerprint: Some("fp-std-1".into()),
            media_metadata: None,
            encrypted_meta: None,
            crypto_version: CryptoVersion::V3,
            wrapped_dek: Some(vec![7; 60]),
        })
        .await
        .unwrap();
    assert!(resumed.resumed);
    assert_eq!(resumed.completed_chunks, vec![0]);

    // Durable job lease/fail/retry/complete cycle.
    let job = store
        .enqueue_job(JobType::GcSweep, r#"{"max_age_hours":24}"#.into(), 2)
        .await
        .unwrap();
    let leased = store
        .lease_next_job("w1", Utc::now())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(leased.id, job.id);
    assert_eq!(leased.status, JobStatus::Running);

    let st1 = store
        .fail_job(job.id, "transient", Utc::now() - Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(st1, JobStatus::Queued);

    let leased2 = store
        .lease_next_job("w1", Utc::now())
        .await
        .unwrap()
        .unwrap();
    let st2 = store
        .fail_job(leased2.id, "fatal", Utc::now())
        .await
        .unwrap();
    assert_eq!(st2, JobStatus::Failed);

    assert_eq!(store.retry_failed_jobs().await.unwrap(), 1);
    let leased3 = store
        .lease_next_job("w1", Utc::now())
        .await
        .unwrap()
        .unwrap();
    store.complete_job(leased3.id).await.unwrap();
    assert_eq!(store.job_counts().await.unwrap().completed, 1);
}

#[tokio::test]
async fn delete_provider_clears_volume_and_shard_foreign_keys() {
    let store = AetherStore::open_in_memory(mem_secrets()).await.unwrap();
    let p_target = store
        .create_provider(
            ProviderKind::Peer,
            "Old Phone",
            br#"{"base_url":"http://100.118.0.90:17443"}"#,
        )
        .await
        .unwrap();
    let p_backup = store
        .create_provider(ProviderKind::Local, "Local Backup", br#"{"root_dir":"./bak"}"#)
        .await
        .unwrap();

    let vol = store
        .create_volume(CreateVolumeInput {
            id: VolumeId::new(),
            name: "PhoneVault".into(),
            description: String::new(),
            master_key_fingerprint: "fp".into(),
            kdf_salt: "c2FsdA==".into(),
            crypto_version: CryptoVersion::V3,
            volume_kind: VolumeKind::Enterprise,
            target_provider_id: Some(p_target.id),
            default_data_shards: 1,
            default_parity_shards: 0,
            encrypted_meta: None,
        })
        .await
        .unwrap();
    let shared_vol = store
        .create_volume(CreateVolumeInput {
            id: VolumeId::new(),
            name: "SharedMulti".into(),
            description: String::new(),
            master_key_fingerprint: "fp2".into(),
            kdf_salt: "c2FsdA==".into(),
            crypto_version: CryptoVersion::V3,
            volume_kind: VolumeKind::Standard,
            target_provider_id: None,
            default_data_shards: 1,
            default_parity_shards: 1,
            encrypted_meta: None,
        })
        .await
        .unwrap();

    let reg = store
        .register_file(RegisterFileInput {
            uuid: FileUuid::new(),
            volume_id: vol.id.clone(),
            folder_id: None,
            name: "photo.jpg".into(),
            size_bytes: 1024,
            mime_type: "image/jpeg".into(),
            thumbnail_ref: None,
            fingerprint: Some("fp-photo".into()),
            media_metadata: None,
            encrypted_meta: None,
            crypto_version: CryptoVersion::V3,
            wrapped_dek: Some(vec![9; 60]),
        })
        .await
        .unwrap();
    let chunk = store
        .allocate_chunk_and_shards(AllocateChunkInput {
            file_version_id: reg.version.id,
            chunk_index: 0,
            chunk_size: 1024,
            plain_size: 1024,
            cipher_size: 1040,
            data_shards: 1,
            parity_shards: 0,
            rs_codec: RsCodec::LeopardSimd,
            provider_ids: vec![p_target.id],
        })
        .await
        .unwrap();
    store
        .record_shard_backup(chunk.shards[0].id, p_backup.id, "bak-key")
        .await
        .unwrap();

    let reg_shared = store
        .register_file(RegisterFileInput {
            uuid: FileUuid::new(),
            volume_id: shared_vol.id.clone(),
            folder_id: None,
            name: "shared.bin".into(),
            size_bytes: 1024,
            mime_type: "application/octet-stream".into(),
            thumbnail_ref: None,
            fingerprint: Some("fp-shared".into()),
            media_metadata: None,
            encrypted_meta: None,
            crypto_version: CryptoVersion::V3,
            wrapped_dek: Some(vec![8; 60]),
        })
        .await
        .unwrap();
    let shared_chunk = store
        .allocate_chunk_and_shards(AllocateChunkInput {
            file_version_id: reg_shared.version.id,
            chunk_index: 0,
            chunk_size: 1024,
            plain_size: 1024,
            cipher_size: 1040,
            data_shards: 1,
            parity_shards: 1,
            rs_codec: RsCodec::LeopardSimd,
            provider_ids: vec![p_target.id, p_backup.id],
        })
        .await
        .unwrap();
    for s in &shared_chunk.shards {
        store
            .mark_shard_healthy(s.id, format!("s_{}", s.id), None)
            .await
            .unwrap();
    }

    // Unlinking p_target removes its single-provider vault locally without creating a delete tombstone,
    // while keeping multi-cloud shared volumes intact with only p_target's shards pruned.
    let removed = store.delete_provider(p_target.id).await.unwrap();
    assert_eq!(removed, vec![vol.id.clone()]);
    assert!(matches!(
        store.get_provider(p_target.id).await,
        Err(StoreError::NotFound { .. })
    ));
    assert!(matches!(
        store.get_volume(&vol.id).await,
        Err(StoreError::NotFound { .. })
    ));

    let snap = store.export_catalog_snapshot().await.unwrap();
    assert!(
        snap.tombstones.is_empty(),
        "unlinking a provider must remove corresponding vaults locally without emitting volume tombstones"
    );

    let shared_health = store.get_volume_health(&shared_vol.id).await.unwrap();
    assert_eq!(shared_health.healthy_shards, 1);
    assert_eq!(shared_health.providers.len(), 1);
    assert_eq!(shared_health.providers[0].provider_id, p_backup.id);
    assert_eq!(shared_health.providers[0].display_name, "Local Backup");
    assert_eq!(shared_health.providers[0].healthy_shards, 1);
}
