#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Property-based convergence, tombstone, idempotence, and conflict-copy tests
//! for `AetherStore::export_catalog_snapshot` & `merge_catalog_snapshot`.

use std::sync::{Arc, OnceLock};

use aether_domain::{
    CryptoVersion, FileUuid, ProviderKind, VolumeId, VolumeKind,
};
use aether_store::{
    AetherStore, CreateVolumeInput, MemorySecretStore, RegisterFileInput,
};
use chrono::{Duration, Utc};
use proptest::prelude::*;
use tokio::runtime::Runtime;

fn rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    })
}

async fn new_mem_store() -> AetherStore {
    AetherStore::open_in_memory(Arc::new(MemorySecretStore::from_bytes([0x42; 32])))
        .await
        .unwrap()
}

async fn create_base_volume(store: &AetherStore, vol_id: &VolumeId) {
    store
        .create_volume(CreateVolumeInput {
            id: vol_id.clone(),
            name: "SyncVault".into(),
            description: String::new(),
            master_key_fingerprint: "fp-sync-vault".into(),
            kdf_salt: "c2FsdC1wcm9wdGVzdA==".into(),
            crypto_version: CryptoVersion::V3,
            volume_kind: VolumeKind::Standard,
            target_provider_id: None,
            default_data_shards: 10,
            default_parity_shards: 4,
            encrypted_meta: None,
        })
        .await
        .unwrap();
}

async fn add_file(
    store: &AetherStore,
    vol_id: &VolumeId,
    name: &str,
    size_bytes: u64,
    fingerprint: &str,
) -> (i64, FileUuid) {
    let uuid = FileUuid::new();
    let reg = store
        .register_file(RegisterFileInput {
            uuid,
            volume_id: vol_id.clone(),
            folder_id: None,
            name: name.to_string(),
            size_bytes,
            mime_type: "application/octet-stream".into(),
            thumbnail_ref: None,
            fingerprint: Some(fingerprint.to_string()),
            media_metadata: None,
            encrypted_meta: None,
            crypto_version: CryptoVersion::V3,
            wrapped_dek: Some(vec![9; 60]),
        })
        .await
        .unwrap();
    (reg.file.id, uuid)
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(24)
    })]

    /// Merging two peer catalog snapshots is commutative (order-independent)
    /// and strictly idempotent on repeated application.
    #[test]
    fn catalog_merge_is_commutative_and_idempotent(
        a_ops in proptest::collection::vec((1u64..100_000, any::<bool>()), 1..=6),
        b_ops in proptest::collection::vec((1u64..100_000, any::<bool>()), 1..=6),
    ) {
        rt().block_on(async move {
            let vol_id = VolumeId::new();
            let store_a = new_mem_store().await;
            let store_b = new_mem_store().await;

            create_base_volume(&store_a, &vol_id).await;
            let init_snap = store_a.export_catalog_snapshot().await.unwrap();
            store_b.merge_catalog_snapshot(&init_snap).await.unwrap();

            for (idx, (sz, delete_after)) in a_ops.iter().enumerate() {
                let (fid, _) = add_file(
                    &store_a,
                    &vol_id,
                    &format!("a_{idx}.bin"),
                    *sz,
                    &format!("fp_a_{idx}_{sz}"),
                )
                .await;
                if *delete_after {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    store_a.delete_file_transactional(fid).await.unwrap();
                }
            }

            for (idx, (sz, delete_after)) in b_ops.iter().enumerate() {
                let (fid, _) = add_file(
                    &store_b,
                    &vol_id,
                    &format!("b_{idx}.bin"),
                    *sz,
                    &format!("fp_b_{idx}_{sz}"),
                )
                .await;
                if *delete_after {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    store_b.delete_file_transactional(fid).await.unwrap();
                }
            }

            let snap_a = store_a.export_catalog_snapshot().await.unwrap();
            let snap_b = store_b.export_catalog_snapshot().await.unwrap();

            let merge_ab = new_mem_store().await;
            merge_ab.merge_catalog_snapshot(&snap_a).await.unwrap();
            merge_ab.merge_catalog_snapshot(&snap_b).await.unwrap();

            let merge_ba = new_mem_store().await;
            merge_ba.merge_catalog_snapshot(&snap_b).await.unwrap();
            merge_ba.merge_catalog_snapshot(&snap_a).await.unwrap();

            let mut files_ab: Vec<_> = merge_ab
                .list_volume_files(&vol_id)
                .await
                .unwrap()
                .into_iter()
                .map(|f| (f.uuid.0, f.name, f.size_bytes, f.fingerprint))
                .collect();
            let mut files_ba: Vec<_> = merge_ba
                .list_volume_files(&vol_id)
                .await
                .unwrap()
                .into_iter()
                .map(|f| (f.uuid.0, f.name, f.size_bytes, f.fingerprint))
                .collect();
            files_ab.sort();
            files_ba.sort();
            prop_assert_eq!(files_ab, files_ba);

            // Idempotence: re-applying both snapshots creates 0 mutations/conflicts.
            let r1 = merge_ab.merge_catalog_snapshot(&snap_a).await.unwrap();
            let r2 = merge_ab.merge_catalog_snapshot(&snap_b).await.unwrap();
            prop_assert_eq!(r1.volumes_upserted, 0);
            prop_assert_eq!(r1.folders_upserted, 0);
            prop_assert_eq!(r1.files_upserted, 0);
            prop_assert_eq!(r1.tombstones_applied, 0);
            prop_assert_eq!(r1.conflicts_created, 0);
            prop_assert_eq!(r2.volumes_upserted, 0);
            prop_assert_eq!(r2.folders_upserted, 0);
            prop_assert_eq!(r2.files_upserted, 0);
            prop_assert_eq!(r2.tombstones_applied, 0);
            prop_assert_eq!(r2.conflicts_created, 0);
            Ok(())
        })?;
    }

    /// Tombstones block stale pre-deletion snapshots from resurrecting files,
    /// regardless of merge arrival order.
    #[test]
    fn tombstones_prevent_stale_file_resurrection(
        sizes in proptest::collection::vec(64u64..65_536, 1..=5),
        delete_mask in proptest::collection::vec(any::<bool>(), 1..=5),
    ) {
        rt().block_on(async move {
            let vol_id = VolumeId::new();
            let store_a = new_mem_store().await;
            create_base_volume(&store_a, &vol_id).await;

            let mut created = Vec::new();
            for (idx, sz) in sizes.iter().enumerate() {
                created.push(
                    add_file(
                        &store_a,
                        &vol_id,
                        &format!("file_{idx}.dat"),
                        *sz,
                        &format!("fp_{idx}_{sz}"),
                    )
                    .await,
                );
            }

            let stale_snap = store_a.export_catalog_snapshot().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;

            let mut deleted_uuids = Vec::new();
            let mut surviving_uuids = Vec::new();
            for (idx, (fid, uuid)) in created.into_iter().enumerate() {
                let should_delete = delete_mask.get(idx).copied().unwrap_or(false) || idx == 0;
                if should_delete {
                    store_a.delete_file_transactional(fid).await.unwrap();
                    deleted_uuids.push(uuid);
                } else {
                    surviving_uuids.push(uuid);
                }
            }
            let fresh_snap = store_a.export_catalog_snapshot().await.unwrap();

            // Fresh -> Stale on store_b, and Stale -> Fresh -> Stale on store_c.
            let store_b = new_mem_store().await;
            store_b.merge_catalog_snapshot(&fresh_snap).await.unwrap();
            store_b.merge_catalog_snapshot(&stale_snap).await.unwrap();

            let store_c = new_mem_store().await;
            store_c.merge_catalog_snapshot(&stale_snap).await.unwrap();
            store_c.merge_catalog_snapshot(&fresh_snap).await.unwrap();
            store_c.merge_catalog_snapshot(&stale_snap).await.unwrap();

            for target in [&store_b, &store_c] {
                let mut present: Vec<_> = target
                    .list_volume_files(&vol_id)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|f| f.uuid.0)
                    .collect();
                present.sort();
                let mut expected: Vec<_> = surviving_uuids.iter().map(|u| u.0).collect();
                expected.sort();
                prop_assert_eq!(&present, &expected);
                for gone in &deleted_uuids {
                    prop_assert!(!present.contains(&gone.0));
                }
            }
            Ok(())
        })?;
    }

    /// Concurrent offline edits to the same FileUuid with differing fingerprints
    /// preserve the displaced edit as a labeled sibling conflict copy instead of
    /// silently clobbering user data, and repeated merges stay idempotent.
    #[test]
    fn divergent_offline_edits_preserve_conflict_copy(
        size_a in 128u64..50_000,
        size_b in 128u64..50_000,
        fp_a in "[a-f0-9]{16}",
        fp_b in "[a-f0-9]{16}",
    ) {
        prop_assume!(fp_a != fp_b);
        rt().block_on(async move {
            let vol_id = VolumeId::new();
            let store_a = new_mem_store().await;
            let store_b = new_mem_store().await;
            store_a
                .create_provider(ProviderKind::Local, "L", br#"{"root":"/tmp"}"#)
                .await
                .unwrap();
            let keys = store_a.ensure_provider_sync_keys().await.unwrap();
            for (_, sync_key) in keys {
                store_b
                    .upsert_synced_provider(&sync_key, ProviderKind::Peer, "L", br#"{"root":"/tmp"}"#)
                    .await
                    .unwrap();
            }

            create_base_volume(&store_a, &vol_id).await;
            let init_snap = store_a.export_catalog_snapshot().await.unwrap();
            store_b.merge_catalog_snapshot(&init_snap).await.unwrap();

            let shared_uuid = FileUuid::new();
            store_b
                .register_file(RegisterFileInput {
                    uuid: shared_uuid,
                    volume_id: vol_id.clone(),
                    folder_id: None,
                    name: "notes.txt".into(),
                    size_bytes: size_b,
                    mime_type: "text/plain".into(),
                    thumbnail_ref: None,
                    fingerprint: Some(fp_b.clone()),
                    media_metadata: None,
                    encrypted_meta: None,
                    crypto_version: CryptoVersion::V3,
                    wrapped_dek: Some(vec![3; 60]),
                })
                .await
                .unwrap();

            store_a
                .register_file(RegisterFileInput {
                    uuid: shared_uuid,
                    volume_id: vol_id.clone(),
                    folder_id: None,
                    name: "notes.txt".into(),
                    size_bytes: size_a,
                    mime_type: "text/plain".into(),
                    thumbnail_ref: None,
                    fingerprint: Some(fp_a.clone()),
                    media_metadata: None,
                    encrypted_meta: None,
                    crypto_version: CryptoVersion::V3,
                    wrapped_dek: Some(vec![4; 60]),
                })
                .await
                .unwrap();

            let mut snap_a = store_a.export_catalog_snapshot().await.unwrap();
            // Ensure incoming peer timestamp is strictly newer than store_b's local edit.
            let future_ts = (Utc::now() + Duration::seconds(30)).to_rfc3339();
            for f in &mut snap_a.files {
                f.updated_at = future_ts.clone();
            }

            let stats = store_b.merge_catalog_snapshot(&snap_a).await.unwrap();
            prop_assert_eq!(stats.conflicts_created, 1);

            let files = store_b.list_volume_files(&vol_id).await.unwrap();
            prop_assert_eq!(files.len(), 2);
            let primary = files.iter().find(|f| f.uuid == shared_uuid).unwrap();
            let conflict = files.iter().find(|f| f.uuid != shared_uuid).unwrap();
            prop_assert_eq!(primary.fingerprint.as_deref(), Some(fp_a.as_str()));
            prop_assert_eq!(conflict.fingerprint.as_deref(), Some(fp_b.as_str()));
            let label = conflict.conflict_label.as_deref().unwrap_or("");
            prop_assert!(label.starts_with("conflict copy "));

            // Re-merging same snapshot must not duplicate conflict copies.
            let repeat = store_b.merge_catalog_snapshot(&snap_a).await.unwrap();
            prop_assert_eq!(repeat.conflicts_created, 0);
            prop_assert_eq!(store_b.list_volume_files(&vol_id).await.unwrap().len(), 2);
            Ok(())
        })?;
    }
}
