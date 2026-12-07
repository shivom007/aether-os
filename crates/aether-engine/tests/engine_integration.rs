#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Phase 2 end-to-end integration tests:
//! 1. Standard 10+4 & Enterprise 1+0 upload/download roundtrips
//! 2. Resumable upload recovery (both 10+4 and 1+0)
//! 3. Chaos straggler hedging (self-tuning timer fires parity & cancels slow primaries)
//! 4. Crash-safe transactional deletion + durable outbox worker
//! 5. BLAKE3 bit-rot rejection + proactive self-healing (`ScrubChunk`)

use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aether_domain::{ProviderKind, VolumeKind};
use aether_engine::{AetherEngine, UploadOptions};
use aether_providers::{
    ByteStream, HealthReport, LocalFsProvider, ProviderConfig, ProviderError, StorageProvider,
    UploadReceipt,
};
use aether_store::MemorySecretStore;
use async_trait::async_trait;
use secrecy::SecretString;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn secrets() -> Arc<MemorySecretStore> {
    Arc::new(MemorySecretStore::from_bytes([0x77; 32]))
}

fn deterministic_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 5)) & 0xFF) as u8)
        .collect()
}

/// Chaos wrapper injecting artificial download delay and counting cancellations.
struct ChaosDelayProvider {
    inner: Arc<dyn StorageProvider>,
    delay: Duration,
    cancelled_count: Arc<AtomicUsize>,
    download_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl StorageProvider for ChaosDelayProvider {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    async fn upload_shard(
        &self,
        shard_name: &str,
        content_len: u64,
        stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError> {
        self.inner
            .upload_shard(shard_name, content_len, stream, cancel)
            .await
    }

    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError> {
        struct CancelGuard {
            completed: bool,
            cancelled_count: Arc<AtomicUsize>,
        }
        impl Drop for CancelGuard {
            fn drop(&mut self) {
                if !self.completed {
                    self.cancelled_count.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        self.download_calls.fetch_add(1, Ordering::Relaxed);
        let mut guard = CancelGuard {
            completed: false,
            cancelled_count: self.cancelled_count.clone(),
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ProviderError::Cancelled),
            _ = tokio::time::sleep(self.delay) => {
                guard.completed = true;
                self.inner.download_shard(provider_file_id, range, cancel).await
            }
        }
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        self.inner.delete_shard(provider_file_id).await
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        self.inner.check_health().await
    }
}

#[tokio::test]
async fn standard_10_4_and_enterprise_1_0_full_roundtrip() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("aether.db"), secrets())
        .await
        .unwrap();

    // Register 4 local providers
    let mut provider_ids = Vec::new();
    for i in 0..4 {
        let p = engine
            .add_provider(
                ProviderKind::Local,
                &format!("local-{i}"),
                &ProviderConfig::Local {
                    root_dir: dir.path().join(format!("prov_{i}")),
                },
            )
            .await
            .unwrap();
        provider_ids.push(p.id);
    }

    let pass = SecretString::from("super-secret-passphrase");

    // 1. Standard 10+4 multi-chunk upload & download
    let std_vol = engine
        .create_volume("Standard", "", VolumeKind::Standard, None, 10, 4, &pass)
        .await
        .unwrap();
    let src_std = dir.path().join("standard_input.bin");
    let std_payload = deterministic_bytes(350_000); // > 5 chunks at 64 KiB
    tokio::fs::write(&src_std, &std_payload).await.unwrap();

    let std_file = engine
        .upload_file(
            &std_vol.id,
            None,
            &src_std,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(64 * 1024),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let dst_std = dir.path().join("standard_output.bin");
    engine
        .download_file(std_file.id, &dst_std, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(&dst_std).await.unwrap(), std_payload);
    assert!(!dst_std.with_extension("aetherpart").exists());

    // 2. Enterprise 1+0 multi-chunk upload & download
    let ent_vol = engine
        .create_volume(
            "Enterprise",
            "",
            VolumeKind::Enterprise,
            Some(provider_ids[0]),
            1,
            0,
            &pass,
        )
        .await
        .unwrap();
    let src_ent = dir.path().join("enterprise_input.bin");
    let ent_payload = deterministic_bytes(220_000);
    tokio::fs::write(&src_ent, &ent_payload).await.unwrap();

    let ent_file = engine
        .upload_file(
            &ent_vol.id,
            None,
            &src_ent,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(50_000),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let dst_ent = dir.path().join("enterprise_output.bin");
    engine
        .download_file(ent_file.id, &dst_ent, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(&dst_ent).await.unwrap(), ent_payload);
}

#[tokio::test]
async fn resumable_upload_recovers_after_mid_transfer_cancellation() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("resume.db"), secrets())
        .await
        .unwrap();

    let p = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: dir.path().join("prov_0"),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("resume-pw");
    let vol = engine
        .create_volume("ResumeStd", "", VolumeKind::Standard, None, 4, 2, &pass)
        .await
        .unwrap();

    let src = dir.path().join("big.bin");
    let payload = deterministic_bytes(512 * 1024); // 8 chunks @ 64 KiB
    tokio::fs::write(&src, &payload).await.unwrap();

    // Cancel as soon as at least one chunk completes (completed_bytes > 0).
    let cancel = CancellationToken::new();
    let mut rx = engine.subscribe_transfers();
    let cancel_clone = cancel.clone();
    let watcher = tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            let any_progress = rx
                .borrow()
                .values()
                .any(|s| s.completed_bytes > 0 && s.completed_bytes < s.total_bytes);
            if any_progress {
                cancel_clone.cancel();
                break;
            }
        }
    });

    let err = engine
        .upload_file(
            &vol.id,
            None,
            &src,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(64 * 1024),
                ..Default::default()
            },
            cancel,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, aether_engine::EngineError::Cancelled));
    let _ = watcher.await;

    // Resume the exact same file: previously healthy chunks are skipped and the rest finish!
    let resumed_file = engine
        .upload_file(
            &vol.id,
            None,
            &src,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(64 * 1024),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let dst = dir.path().join("resumed_out.bin");
    engine
        .download_file(resumed_file.id, &dst, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(&dst).await.unwrap(), payload);
    let _ = p;
}

#[tokio::test]
async fn chaos_straggler_hedging_wins_via_parity_and_cancels_slow_primaries() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("hedge.db"), secrets())
        .await
        .unwrap();

    // Create 6 providers so shard i lands on provider i in a 4+2 volume.
    let mut prov_ids = Vec::new();
    let cancelled_counter = Arc::new(AtomicUsize::new(0));
    let slow_flag = Arc::new(AtomicBool::new(false));

    for i in 0..6 {
        let root = dir.path().join(format!("prov_{i}"));
        let row = engine
            .add_provider(
                ProviderKind::Local,
                &format!("p-{i}"),
                &ProviderConfig::Local { root_dir: root.clone() },
            )
            .await
            .unwrap();
        prov_ids.push(row.id);
    }

    // Wrap providers 0 and 1 (primary data shards 0 and 1) with a 1500ms download delay.
    for &slow_pid in &prov_ids[0..2] {
        let idx = usize::try_from(slow_pid - 1).unwrap();
        let inner = Arc::new(LocalFsProvider::new(dir.path().join(format!("prov_{idx}"))));
        let chaos = Arc::new(ChaosDelayProvider {
            inner,
            delay: Duration::from_millis(1500),
            cancelled_count: cancelled_counter.clone(),
            download_calls: Arc::new(AtomicUsize::new(0)),
        });
        engine.register_runtime_provider(slow_pid, chaos);
    }
    let _ = slow_flag;

    let pass = SecretString::from("hedge-pw");
    let vol = engine
        .create_volume("Hedge", "", VolumeKind::Standard, None, 4, 2, &pass)
        .await
        .unwrap();

    let src = dir.path().join("hedge_in.bin");
    let payload = deterministic_bytes(32 * 1024);
    tokio::fs::write(&src, &payload).await.unwrap();

    let file = engine
        .upload_file(
            &vol.id,
            None,
            &src,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(32 * 1024),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Download should trigger hedge after ~200ms, race parity shards 4 & 5, finish well under 1000ms,
    // and cancel the 2 slow primary shard fetches!
    let dst = dir.path().join("hedge_out.bin");
    let t0 = Instant::now();
    engine
        .download_file(file.id, &dst, CancellationToken::new())
        .await
        .unwrap();
    let elapsed = t0.elapsed();

    assert_eq!(tokio::fs::read(&dst).await.unwrap(), payload);
    assert!(
        elapsed < Duration::from_millis(1000),
        "hedged download took {:?}, expected < 1000ms",
        elapsed
    );
    // Give spawned tasks a moment to observe cancellation
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(cancelled_counter.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn transactional_deletion_and_durable_worker_cleanup() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("del.db"), secrets())
        .await
        .unwrap();

    let prov_dir = dir.path().join("prov_0");
    let p = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: prov_dir.clone(),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("del-pw");
    let vol = engine
        .create_volume("Del", "", VolumeKind::Enterprise, Some(p.id), 1, 0, &pass)
        .await
        .unwrap();

    let src = dir.path().join("secret.txt");
    tokio::fs::write(&src, b"ephemeral secret file").await.unwrap();
    let file = engine
        .upload_file(
            &vol.id,
            None,
            &src,
            "text/plain",
            UploadOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let details = engine.store().get_file_details(file.id).await.unwrap();
    let shard_file_name = details.chunks[0].shards[0].provider_file_id.clone();
    assert!(prov_dir.join(&shard_file_name).exists());

    // Delete file transactionally: metadata disappears immediately and outbox job is queued.
    let queued = engine.delete_file(file.id).await.unwrap();
    assert_eq!(queued, 1);
    assert!(engine.store().get_file_details(file.id).await.is_err());
    // Physical file still exists until durable worker runs (simulating crash recovery).
    assert!(prov_dir.join(&shard_file_name).exists());

    // Drain durable outbox jobs -> physical shard is removed.
    let processed = engine.drain_jobs().await.unwrap();
    assert_eq!(processed, 1);
    assert!(!prov_dir.join(&shard_file_name).exists());
}

#[tokio::test]
async fn blake3_bitrot_rejected_on_download_and_healed_by_scrub_worker() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("scrub.db"), secrets())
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

    let pass = SecretString::from("scrub-pw");
    let vol = engine
        .create_volume("Scrub", "", VolumeKind::Standard, None, 4, 2, &pass)
        .await
        .unwrap();

    let src = dir.path().join("precious.bin");
    let payload = deterministic_bytes(48 * 1024);
    tokio::fs::write(&src, &payload).await.unwrap();

    let file = engine
        .upload_file(
            &vol.id,
            None,
            &src,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(48 * 1024),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Corrupt shard 0 on disk!
    let details = engine.store().get_file_details(file.id).await.unwrap();
    let chunk_id = details.chunks[0].chunk.id;
    let shard0 = &details.chunks[0].shards[0];
    let shard0_path = prov_dir.join(&shard0.provider_file_id);
    let mut raw = tokio::fs::read(&shard0_path).await.unwrap();
    raw[0] ^= 0xFF;
    tokio::fs::write(&shard0_path, &raw).await.unwrap();

    // Download MUST reject corrupted shard 0 via BLAKE3, recover cleanly via parity,
    // and enqueue a ScrubChunk repair job!
    let dst = dir.path().join("precious_out.bin");
    engine
        .download_file(file.id, &dst, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(&dst).await.unwrap(), payload);

    let (counts_before, _) = engine.job_status(10).await.unwrap();
    assert!(counts_before.queued >= 1);

    // Run durable worker to execute ScrubChunk self-healing.
    let processed = engine.drain_jobs().await.unwrap();
    assert!(processed >= 1);

    // Verify shard 0 is now marked Healthy again and matches its BLAKE3 hash!
    let healed_details = engine.store().get_file_details(file.id).await.unwrap();
    let healed_shard0 = &healed_details.chunks[0].shards[0];
    assert_eq!(healed_shard0.status, aether_domain::ShardStatus::Healthy);
    let healed_bytes = tokio::fs::read(prov_dir.join(&healed_shard0.provider_file_id))
        .await
        .unwrap();
    assert!(aether_erasure::verify_shard(
        &healed_bytes,
        &healed_shard0.blake3_hash.unwrap()
    )
    .is_ok());

    // Confirm Prometheus exposition rendered non-empty metrics.
    let prom = engine.render_prometheus_metrics();
    assert!(prom.contains("aether_download_bytes_total"));
    let _ = chunk_id;
}

#[tokio::test]
async fn keychain_remember_unlock_and_forget_roundtrip() {
    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("keychain.db"), secrets())
        .await
        .unwrap();

    let p = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: dir.path().join("prov_0"),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("remember-me-passphrase");
    let vol = engine
        .create_volume("Vault", "", VolumeKind::Enterprise, Some(p.id), 1, 0, &pass)
        .await
        .unwrap();
    engine.create_folder(&vol.id, None, "SecretFolder").await.unwrap();

    // Lock, then unlock with remember_in_keychain = true.
    engine.lock_volume(&vol.id);
    assert!(!engine.is_volume_unlocked(&vol.id));
    assert!(!engine.try_unlock_from_keychain(&vol.id).await.unwrap());

    engine
        .unlock_volume_with_options(&vol.id, &pass, true)
        .await
        .unwrap();
    assert!(engine.is_volume_unlocked(&vol.id));

    // Lock again, then quick-unlock from keychain without passphrase.
    engine.lock_volume(&vol.id);
    assert!(!engine.is_volume_unlocked(&vol.id));
    assert!(engine.try_unlock_from_keychain(&vol.id).await.unwrap());
    assert!(engine.is_volume_unlocked(&vol.id));

    let listing = engine.list_directory(&vol.id, None).await.unwrap();
    assert_eq!(listing.folders.len(), 1);
    assert_eq!(listing.folders[0].name, "SecretFolder");

    // Forget cached key and verify keychain unlock no longer succeeds.
    engine.forget_volume_key(&vol.id).unwrap();
    engine.lock_volume(&vol.id);
    assert!(!engine.try_unlock_from_keychain(&vol.id).await.unwrap());
}

#[tokio::test]
async fn upload_probes_media_seals_thumbnail_and_streams_seekable_chunks() {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let dir = TempDir::new().unwrap();
    let engine = AetherEngine::open(&dir.path().join("media_e2e.db"), secrets())
        .await
        .unwrap();

    let p = engine
        .add_provider(
            ProviderKind::Local,
            "local-0",
            &ProviderConfig::Local {
                root_dir: dir.path().join("prov_0"),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("media-pass");
    let vol = engine
        .create_volume("MediaVol", "", VolumeKind::Enterprise, Some(p.id), 1, 0, &pass)
        .await
        .unwrap();

    // 1. Upload PNG image -> auto-probed MediaMetadata + encrypted 200px JPEG thumbnail.
    let png_path = dir.path().join("cover.png");
    let img: image::ImageBuffer<image::Rgba<u8>, Vec<u8>> =
        image::ImageBuffer::from_fn(360, 240, |x, y| {
            image::Rgba([(x % 255) as u8, (y % 255) as u8, 200, 255])
        });
    img.save(&png_path).unwrap();

    let png_file = engine
        .upload_file(
            &vol.id,
            None,
            &png_path,
            "image/png",
            UploadOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let png_meta = png_file.media_metadata.clone().unwrap();
    assert_eq!(png_meta.tracks[0].kind, "image");
    assert_eq!(png_meta.tracks[0].width, Some(360));
    assert_eq!(png_meta.tracks[0].height, Some(240));
    assert!(png_file.thumbnail_ref.is_some());

    let thumb_jpeg = engine
        .load_decrypted_thumbnail(png_file.id)
        .await
        .unwrap()
        .unwrap();
    assert!(thumb_jpeg.starts_with(&[0xff, 0xd8, 0xff]));

    // 2. Upload multi-chunk WAV audio -> open_seekable_stream seeks & streams arbitrary spans.
    let wav_path = dir.path().join("track.wav");
    let sr = 16_000u32;
    let total_samples = sr * 2;
    let data_bytes = total_samples * 2;
    let mut wav_bytes = Vec::with_capacity(44 + data_bytes as usize);
    wav_bytes.extend_from_slice(b"RIFF");
    wav_bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav_bytes.extend_from_slice(b"WAVEfmt ");
    wav_bytes.extend_from_slice(&16u32.to_le_bytes());
    wav_bytes.extend_from_slice(&1u16.to_le_bytes());
    wav_bytes.extend_from_slice(&1u16.to_le_bytes());
    wav_bytes.extend_from_slice(&sr.to_le_bytes());
    wav_bytes.extend_from_slice(&(sr * 2).to_le_bytes());
    wav_bytes.extend_from_slice(&2u16.to_le_bytes());
    wav_bytes.extend_from_slice(&16u16.to_le_bytes());
    wav_bytes.extend_from_slice(b"data");
    wav_bytes.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..total_samples {
        let s = ((i as f32 * 440.0 * std::f32::consts::TAU / sr as f32).sin() * 9000.0) as i16;
        wav_bytes.extend_from_slice(&s.to_le_bytes());
    }
    tokio::fs::write(&wav_path, &wav_bytes).await.unwrap();

    let wav_file = engine
        .upload_file(
            &vol.id,
            None,
            &wav_path,
            "audio/wav",
            UploadOptions {
                chunk_size_override: Some(12_000),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let (mut stream, listed, meta_opt) = engine.open_seekable_stream(wav_file.id).await.unwrap();
    assert_eq!(listed.name, "track.wav");
    assert_eq!(meta_opt.unwrap().tracks[0].kind, "audio");

    stream.seek(std::io::SeekFrom::Start(23_500)).await.unwrap();
    let mut slice = vec![0u8; 5_000];
    stream.read_exact(&mut slice).await.unwrap();
    assert_eq!(slice, wav_bytes[23_500..28_500]);

    // Locking the volume purges the encrypted SSD cache.
    engine.lock_volume(&vol.id);
    assert_eq!(engine.media_cache_stats().entries, 0);
}

#[tokio::test]
async fn recovery_kit_offline_pins_and_storage_migration_roundtrip() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("engine.db");
    let prov_a_dir = dir.path().join("prov_a");
    let prov_b_dir = dir.path().join("prov_b");
    let engine = AetherEngine::open(&db_path, secrets()).await.unwrap();

    let prov_a = engine
        .add_provider(
            ProviderKind::Local,
            "local-a",
            &ProviderConfig::Local {
                root_dir: prov_a_dir.clone(),
            },
        )
        .await
        .unwrap();
    let prov_b = engine
        .add_provider(
            ProviderKind::Local,
            "local-b",
            &ProviderConfig::Local {
                root_dir: prov_b_dir.clone(),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("recovery-and-migrate-pass".to_owned());
    let vol = engine
        .create_volume(
            "MigrateVault",
            "",
            VolumeKind::Enterprise,
            Some(prov_a.id),
            1,
            0,
            &pass,
        )
        .await
        .unwrap();

    let payload = deterministic_bytes(700_000);
    let src_path = dir.path().join("report.bin");
    tokio::fs::write(&src_path, &payload).await.unwrap();
    let uploaded = engine
        .upload_file(
            &vol.id,
            None,
            &src_path,
            "application/octet-stream",
            UploadOptions {
                chunk_size_override: Some(256 * 1024),
                skip_media_probe: true,
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // 1. Recovery Kit generate + lock + recover
    assert!(!engine.has_recovery_kit(&vol.id).await.unwrap());
    let kit = engine.generate_volume_recovery_kit(&vol.id).await.unwrap();
    assert!(kit.recovery_key.starts_with("AETH-"));
    assert!(engine.has_recovery_kit(&vol.id).await.unwrap());
    engine.lock_volume(&vol.id);
    assert!(!engine.is_volume_unlocked(&vol.id));
    assert!(engine
        .recover_volume_with_kit(&vol.id, "AETH-AAAA-BBBB-CCCC", false)
        .await
        .is_err());
    engine
        .recover_volume_with_kit(&vol.id, &kit.recovery_key, false)
        .await
        .unwrap();
    assert!(engine.is_volume_unlocked(&vol.id));

    // 2. Migrate Enterprise prov_a (1+0) -> Enterprise prov_b (1+0), then Standard (2+1)
    let migrated_1 = engine
        .migrate_volume_storage(
            &vol.id,
            VolumeKind::Enterprise,
            Some(prov_b.id),
            1,
            0,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(migrated_1, 3);
    engine.drain_jobs().await.unwrap();

    let migrated_2 = engine
        .migrate_volume_storage(
            &vol.id,
            VolumeKind::Standard,
            None,
            2,
            1,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(migrated_2, 3);
    let _ = engine.drain_jobs().await.unwrap();

    let health = engine.get_volume_health(&vol.id).await.unwrap();
    assert_eq!(health.total_chunks, 3);
    assert_eq!(health.at_risk_chunks, 0);
    assert_eq!(health.healthy_shards, 9);

    // 3. Offline pin -> delete remote shards from providers -> read still works ONLY while unlocked
    engine
        .pin_file_offline(uploaded.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(engine.list_pinned_file_ids().await.unwrap(), vec![uploaded.id]);

    let pins_dir = engine.offline_pins_dir().unwrap();
    let mut entries = tokio::fs::read_dir(pins_dir).await.unwrap();
    let first_pin = entries.next_entry().await.unwrap().unwrap().path();
    let sealed_bytes = tokio::fs::read(&first_pin).await.unwrap();
    assert_ne!(&sealed_bytes[..payload.len().min(64)], &payload[..payload.len().min(64)]);

    // Simulate both storage providers unreachable / physically wiped
    tokio::fs::remove_dir_all(&prov_a_dir).await.unwrap();
    tokio::fs::remove_dir_all(&prov_b_dir).await.unwrap();

    let dl_path = dir.path().join("offline_restored.bin");
    engine
        .download_file(uploaded.id, &dl_path, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(&dl_path).await.unwrap(), payload);

    // Unpin & lock verifies zero plaintext residue
    engine.lock_volume(&vol.id);
    assert!(engine
        .download_file(uploaded.id, &dir.path().join("fail.bin"), CancellationToken::new())
        .await
        .is_err());
    engine.unpin_file_offline(uploaded.id).await.unwrap();
    assert!(engine.list_pinned_file_ids().await.unwrap().is_empty());
}

#[tokio::test]
async fn open_skips_legacy_cleartext_remote_peer_without_bricking_valid_providers() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_peer.db");
    let local_dir = dir.path().join("local");

    let engine = AetherEngine::open(&db_path, secrets()).await.unwrap();
    let local = engine
        .add_provider(
            ProviderKind::Local,
            "local-ok",
            &ProviderConfig::Local {
                root_dir: local_dir,
            },
        )
        .await
        .unwrap();

    // Runtime add_provider still fails closed on remote cleartext HTTP endpoints.
    let cleartext_cfg = ProviderConfig::RemotePeer {
        base_url: "http://100.118.0.90:17443".to_owned(),
        remote_provider_id: 1,
        auth_token: "legacy-token".to_owned(),
        cert_sha256: None,
        wire_key_b64: None,
        iroh_node_id: None,
        iroh_relay_url: None,
    };
    assert!(
        engine
            .add_provider(ProviderKind::Peer, "legacy-http-peer", &cleartext_cfg)
            .await
            .is_err(),
        "adding a new cleartext remote peer must remain forbidden"
    );

    // Simulate an existing pre-hardening SQLite row containing a cleartext HTTP RemotePeer.
    let legacy_json = serde_json::to_vec(&cleartext_cfg).unwrap();
    let legacy_row = engine
        .store()
        .create_provider(ProviderKind::Peer, "legacy-http-peer", &legacy_json)
        .await
        .unwrap();
    drop(engine);

    // Reopening the database must succeed for valid providers while keeping the cleartext peer unloaded.
    let reopened = AetherEngine::open(&db_path, secrets()).await.unwrap();
    assert!(reopened.resolve_provider(local.id).is_some());
    assert!(
        reopened.resolve_provider(legacy_row.id).is_none(),
        "cleartext remote peer must never be hydrated into active runtime routing"
    );
    let health = reopened.check_all_providers_health().await.unwrap();
    assert_eq!(health.len(), 2);
}

#[tokio::test]
async fn unlink_provider_removes_target_vault_without_deleting_blobs_and_allows_relink() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("relink.db");
    let local_dir = dir.path().join("local_store");
    let sec = secrets();
    let engine = AetherEngine::open(&db_path, sec.clone()).await.unwrap();

    let prov1 = engine
        .add_provider(
            ProviderKind::Local,
            "Local Folder",
            &ProviderConfig::Local {
                root_dir: local_dir.clone(),
            },
        )
        .await
        .unwrap();

    let pass = SecretString::from("unlink-relink-pass".to_owned());
    let vol1 = engine
        .create_volume(
            "Work",
            "",
            VolumeKind::Enterprise,
            Some(prov1.id),
            1,
            0,
            &pass,
        )
        .await
        .unwrap();

    let src = dir.path().join("doc.txt");
    tokio::fs::write(&src, b"preserved ciphertext on storage")
        .await
        .unwrap();
    let _file = engine
        .upload_file(
            &vol1.id,
            None,
            &src,
            "text/plain",
            UploadOptions {
                skip_media_probe: true,
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let shards_before = std::fs::read_dir(&local_dir).unwrap().count();
    assert!(shards_before >= 1);

    // Unlink must remove vol1 locally (and lock/clear keys) WITHOUT deleting shards on storage.
    let removed = engine.unlink_provider(prov1.id).await.unwrap();
    assert_eq!(removed, vec![vol1.id.clone()]);
    assert!(!engine.is_volume_unlocked(&vol1.id));
    assert!(engine.store().list_volumes().await.unwrap().is_empty());
    assert!(engine.store().list_providers().await.unwrap().is_empty());
    assert_eq!(std::fs::read_dir(&local_dir).unwrap().count(), shards_before);

    // Re-link the provider and create a vault again; uploads and downloads must work cleanly.
    let prov2 = engine
        .add_provider(
            ProviderKind::Local,
            "Local Folder",
            &ProviderConfig::Local {
                root_dir: local_dir.clone(),
            },
        )
        .await
        .unwrap();
    let vol2 = engine
        .create_volume(
            "Work",
            "",
            VolumeKind::Enterprise,
            Some(prov2.id),
            1,
            0,
            &pass,
        )
        .await
        .unwrap();
    let uploaded2 = engine
        .upload_file(
            &vol2.id,
            None,
            &src,
            "text/plain",
            UploadOptions {
                skip_media_probe: true,
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let out = dir.path().join("restored.txt");
    engine
        .download_file(uploaded2.id, &out, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        tokio::fs::read(&out).await.unwrap(),
        b"preserved ciphertext on storage"
    );
}
