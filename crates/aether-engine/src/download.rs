//! Sliding-window (`W = 3`) download pipeline (architecture §8.2).
//!
//! Fetches `K` verified shards concurrently via `hedged_fetch`, reconstructs +
//! decrypts on the Rayon compute pool, writes strictly in order to
//! `<destination>.aetherpart`, drops `Zeroizing` plaintext immediately, and
//! atomically renames on completion.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use aether_crypto::{
    decrypt_chunk_v1, decrypt_chunk_v2, decrypt_chunk_v3, derive_offline_pin_key,
    open_offline_pin_chunk, unwrap_file_dek, ChunkContext, UnlockedVolumeKey,
};
use aether_domain::{CryptoVersion, FileUuid, JobType, ShardStatus, Volume, VolumeId};
use aether_erasure::reconstruct;
use aether_providers::StorageProvider;
use aether_store::{AetherStore, ChunkWithShards, JobPayload};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::hedged_fetch::{fetch_minimum_shards, HedgedFetchResult};
use crate::{metrics as m, ComputePools, EngineError};

const SLIDING_WINDOW: usize = 4;

/// Canonical encrypted offline-pin chunk path inside `<data>/offline-pins/`.
pub(crate) fn offline_pin_chunk_path(
    pins_dir: &Path,
    file_uuid: FileUuid,
    version: u32,
    chunk_index: u32,
) -> PathBuf {
    pins_dir.join(format!("{file_uuid}_v{version}_c{chunk_index}.pin"))
}

/// Per-file decryption parameters shared between full downloads and random-access chunk fetches.
#[derive(Clone)]
pub(crate) struct ChunkDecryptParams {
    pub(crate) volume_id: VolumeId,
    pub(crate) kdf_salt: Vec<u8>,
    pub(crate) file_uuid: FileUuid,
    pub(crate) version: u32,
    pub(crate) total_chunks: u32,
    pub(crate) crypto_version: CryptoVersion,
    pub(crate) vmk: Zeroizing<[u8; 32]>,
    pub(crate) file_dek: Option<Zeroizing<[u8; 32]>>,
    pub(crate) offline_pins_dir: Option<PathBuf>,
}

async fn try_read_offline_pin(
    params: &ChunkDecryptParams,
    chunk_index: u32,
) -> Option<Zeroizing<Vec<u8>>> {
    let pins_dir = params.offline_pins_dir.as_ref()?;
    let path = offline_pin_chunk_path(pins_dir, params.file_uuid, params.version, chunk_index);
    let blob = tokio::fs::read(&path).await.ok()?;
    let pin_key = derive_offline_pin_key(&params.vmk, &params.volume_id).ok()?;
    open_offline_pin_chunk(&pin_key, params.file_uuid, params.version, chunk_index, &blob).ok()
}

/// Fetch one chunk's minimum required shards via hedged fetch (or verified offline pin cache),
/// self-heal corrupted shards, and reconstruct + decrypt on the Rayon pool.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_and_decrypt_chunk<F>(
    store: &AetherStore,
    compute: &ComputePools,
    cw: ChunkWithShards,
    params: &ChunkDecryptParams,
    resolve_provider: F,
    cancel: CancellationToken,
) -> Result<Zeroizing<Vec<u8>>, EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Clone + Send + Sync + 'static,
{
    if let Some(pinned) = try_read_offline_pin(params, cw.chunk.chunk_index).await {
        return Ok(pinned);
    }
    let data_shards = usize::from(cw.chunk.data_shards);
    let fetched = fetch_minimum_shards(&cw.shards, data_shards, resolve_provider, &cancel).await?;
    record_corrupted_and_reconstruct(store, compute, &cw, fetched, params).await
}

async fn record_corrupted_and_reconstruct(
    store: &AetherStore,
    compute: &ComputePools,
    cw: &ChunkWithShards,
    fetched: HedgedFetchResult,
    params: &ChunkDecryptParams,
) -> Result<Zeroizing<Vec<u8>>, EngineError> {
    if !fetched.corrupted_shard_ids.is_empty() {
        for &bad_id in &fetched.corrupted_shard_ids {
            let _ = store.mark_shard_status(bad_id, ShardStatus::Corrupted).await;
        }
        if let Ok(payload) = serde_json::to_string(&JobPayload::ScrubChunk {
            chunk_id: cw.chunk.id,
        }) {
            let _ = store.enqueue_job(JobType::ScrubChunk, payload, 5).await;
        }
    }

    let vol_id = params.volume_id.clone();
    let file_uuid = params.file_uuid;
    let version = params.version;
    let total_chunks = params.total_chunks;
    let crypto_version = params.crypto_version;
    let vmk = params.vmk.clone();
    let salt_for_task = params.kdf_salt.clone();
    let dek_for_task = params.file_dek.clone();
    let chunk = cw.chunk.clone();

    compute
        .spawn(move || -> Result<Zeroizing<Vec<u8>>, EngineError> {
            let t0 = Instant::now();
            let cipher = reconstruct(
                chunk.rs_codec,
                &fetched.shards,
                usize::from(chunk.data_shards),
                usize::from(chunk.parity_shards),
                usize::try_from(chunk.cipher_size)
                    .map_err(|_| EngineError::InvalidInput("cipher_size overflow".into()))?,
            )?;
            m::record_erasure_reconstruct_ms(t0.elapsed().as_secs_f64() * 1000.0);

            match crypto_version {
                CryptoVersion::V1 => {
                    Ok(decrypt_chunk_v1(&vmk, &vol_id, chunk.chunk_index, &cipher)?)
                }
                CryptoVersion::V2 => Ok(decrypt_chunk_v2(
                    &vmk,
                    &salt_for_task,
                    &vol_id,
                    chunk.chunk_index,
                    total_chunks,
                    &cipher,
                )?),
                CryptoVersion::V3 => {
                    let dek = dek_for_task
                        .ok_or_else(|| EngineError::InvalidInput("missing v3 FileDEK".into()))?;
                    let ctx = ChunkContext {
                        volume_id: vol_id,
                        file_uuid,
                        version,
                        chunk_index: chunk.chunk_index,
                        total_chunks,
                    };
                    Ok(decrypt_chunk_v3(
                        &dek,
                        &salt_for_task,
                        &ctx,
                        chunk.plain_size,
                        &cipher,
                    )?)
                }
            }
        })
        .await?
}

/// Download and decrypt `file_id` atomically to `destination`.
#[allow(clippy::too_many_arguments)]
pub async fn download_file_pipeline<F, P>(
    store: &AetherStore,
    compute: &ComputePools,
    volume: &Volume,
    unlocked_key: &UnlockedVolumeKey,
    file_id: i64,
    destination: &Path,
    resolve_provider: F,
    on_progress: P,
    cancel: CancellationToken,
) -> Result<(), EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Clone + Send + Sync + 'static,
    P: Fn(u64, u64) + Send + Sync,
{
    download_file_pipeline_with_pins(
        store,
        compute,
        volume,
        unlocked_key,
        file_id,
        destination,
        None,
        resolve_provider,
        on_progress,
        cancel,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_file_pipeline_with_pins<F, P>(
    store: &AetherStore,
    compute: &ComputePools,
    volume: &Volume,
    unlocked_key: &UnlockedVolumeKey,
    file_id: i64,
    destination: &Path,
    offline_pins_dir: Option<PathBuf>,
    resolve_provider: F,
    on_progress: P,
    cancel: CancellationToken,
) -> Result<(), EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Clone + Send + Sync + 'static,
    P: Fn(u64, u64) + Send + Sync,
{
    let details = store.get_file_details(file_id).await?;
    let total_chunks = u32::try_from(details.chunks.len())
        .map_err(|_| EngineError::InvalidInput("chunk count overflows u32".into()))?;
    let kdf_salt = B64
        .decode(&volume.kdf_salt)
        .map_err(|e| EngineError::InvalidInput(format!("invalid kdf_salt: {e}")))?;

    let crypto_version = details.version.crypto_version;
    let file_dek = match crypto_version {
        CryptoVersion::V3 => {
            let wrapped = details.version.wrapped_dek.as_deref().ok_or_else(|| {
                EngineError::InvalidInput("v3 file version missing wrapped_dek".into())
            })?;
            Some(unwrap_file_dek(
                unlocked_key.expose_master_key(),
                &volume.id,
                details.file.uuid,
                details.version.version,
                wrapped,
            )?)
        }
        CryptoVersion::V1 | CryptoVersion::V2 => None,
    };

    let params = ChunkDecryptParams {
        volume_id: volume.id.clone(),
        kdf_salt,
        file_uuid: details.file.uuid,
        version: details.version.version,
        total_chunks,
        crypto_version,
        vmk: Zeroizing::new(*unlocked_key.expose_master_key()),
        file_dek,
        offline_pins_dir,
    };

    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }
    let part_path = destination.with_extension("aetherpart");
    let mut out_file = tokio::fs::File::create(&part_path).await?;

    let total_bytes = details.file.size_bytes;
    let mut written_bytes = 0u64;
    on_progress(0, total_bytes);

    let spawn_chunk_decrypt = |cw: ChunkWithShards| {
        let store_c = store.clone();
        let compute_c = compute.clone();
        let params_c = params.clone();
        let resolve = resolve_provider.clone();
        let tok = cancel.clone();
        tokio::spawn(async move {
            fetch_and_decrypt_chunk(&store_c, &compute_c, cw, &params_c, resolve, tok).await
        })
    };

    let mut pending_chunks = details.chunks.into_iter();
    let mut window = VecDeque::with_capacity(SLIDING_WINDOW);
    for _ in 0..SLIDING_WINDOW {
        if let Some(cw) = pending_chunks.next() {
            window.push_back(spawn_chunk_decrypt(cw));
        }
    }

    while let Some(handle) = window.pop_front() {
        if cancel.is_cancelled() {
            drop(out_file);
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(EngineError::Cancelled);
        }
        if let Some(next_cw) = pending_chunks.next() {
            window.push_back(spawn_chunk_decrypt(next_cw));
        }

        let plaintext = match handle.await {
            Ok(Ok(pt)) => pt,
            Ok(Err(e)) => {
                drop(out_file);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(e);
            }
            Err(join_err) => {
                drop(out_file);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(EngineError::Compute(format!("decrypt task failed: {join_err}")));
            }
        };

        if let Err(e) = out_file.write_all(&plaintext).await {
            drop(out_file);
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(e.into());
        }
        let chunk_len = plaintext.len() as u64;
        drop(plaintext); // Zeroizing wipes buffer immediately
        written_bytes += chunk_len;
        m::record_download_bytes(chunk_len);
        on_progress(written_bytes, total_bytes);
    }

    out_file.flush().await?;
    out_file.sync_all().await?;
    drop(out_file);
    tokio::fs::rename(&part_path, destination).await?;
    Ok(())
}
