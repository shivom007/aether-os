//! Bounded-memory 3-stage upload pipeline (architecture §8.1).
//!
//! Stage 1: `tokio::fs::File` reader -> bounded `mpsc::channel(2)`
//! Stage 2: `ComputePools` (Crypto v3 + LeopardSimd RS + BLAKE3) -> bounded `mpsc::channel(2)`
//! Stage 3: Concurrent bounded shard uploads via `aether-providers`

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use aether_crypto::{
    encrypt_chunk_v3, generate_file_dek, seal_metadata, unwrap_file_dek, wrap_file_dek,
    ChunkContext, UnlockedVolumeKey,
};
use aether_domain::{CryptoVersion, File, FileUuid, JobType, RsCodec, Volume, VolumeKind};
use aether_erasure::{encode, shard_digest};
use aether_providers::{bytes_to_stream, StorageProvider, DEFAULT_STREAM_FRAME_BYTES};
use aether_store::{AllocateChunkInput, AetherStore, JobPayload, RegisterFileInput};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use bytes::Bytes;
use futures::future::try_join_all;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::{metrics as m, ComputePools, EngineError};

const DEFAULT_STANDARD_CHUNK_BYTES: u64 = 10 * 1024 * 1024;
const DEFAULT_VIDEO_CHUNK_BYTES: u64 = 5 * 1024 * 1024;
const PIPELINE_CHANNEL_DEPTH: usize = 2;

/// Options controlling an upload operation.
#[derive(Debug, Clone, Default)]
pub struct UploadOptions {
    /// Override dynamic chunk size calculation (useful for tests or custom profiles).
    pub chunk_size_override: Option<u64>,
    /// Optional backup provider id to enqueue `BackupShard` jobs for every uploaded shard.
    pub backup_provider_id: Option<i64>,
    /// Skip preflight media probing & thumbnail generation (defaults to `false`).
    pub skip_media_probe: bool,
}

struct ReadChunkItem {
    chunk_index: u32,
    plain: Zeroizing<Vec<u8>>,
}

struct EncodedChunkItem {
    chunk_index: u32,
    plain_size: u64,
    cipher_size: u64,
    shards: Vec<Vec<u8>>,
    digests: Vec<[u8; 32]>,
}

/// Choose dynamic chunk size aligned with `upload-zone-global.tsx` & `provider-strategy.ts`.
pub fn select_chunk_size(
    volume: &Volume,
    mime_type: &str,
    file_size: u64,
    target_provider: Option<&Arc<dyn StorageProvider>>,
    override_bytes: Option<u64>,
) -> u64 {
    if let Some(custom) = override_bytes {
        return custom.max(1);
    }
    if volume.volume_kind == VolumeKind::Enterprise {
        if let Some(prov) = target_provider {
            return prov.strategy().enterprise_chunk_size.max(1);
        }
        return 16 * 1024 * 1024;
    }
    if mime_type.starts_with("video/") {
        return DEFAULT_VIDEO_CHUNK_BYTES;
    }
    if file_size > 20 * 1024 * 1024 {
        return DEFAULT_STANDARD_CHUNK_BYTES;
    }
    file_size.max(1)
}

/// Compute a resumable upload fingerprint from `(volume_id, file_name, size, mtime_secs)`.
pub async fn compute_file_fingerprint(volume_id: &str, path: &Path) -> Result<String, EngineError> {
    let meta = tokio::fs::metadata(path).await?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let raw = format!("{volume_id}:{name}:{}:{mtime}", meta.len());
    let digest = Sha256::digest(raw.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

/// Execute a bounded-memory 3-stage upload for a local file.
#[allow(clippy::too_many_arguments)]
pub async fn upload_file_pipeline<F, P>(
    store: &AetherStore,
    compute: &ComputePools,
    volume: &Volume,
    unlocked_key: &UnlockedVolumeKey,
    folder_id: Option<i64>,
    source_path: &Path,
    mime_type: &str,
    options: UploadOptions,
    provider_ids: &[i64],
    resolve_provider: F,
    on_progress: P,
    cancel: CancellationToken,
) -> Result<File, EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Send + Sync,
    P: Fn(u64, u64) + Send + Sync,
{
    if volume.crypto_version == CryptoVersion::V2 {
        return Err(EngineError::Crypto(
            aether_crypto::CryptoError::LegacyWriteForbidden,
        ));
    }

    let file_meta = tokio::fs::metadata(source_path).await?;
    let file_size = file_meta.len();
    let file_name = source_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| EngineError::InvalidInput("invalid source filename".into()))?
        .to_owned();

    let fingerprint = compute_file_fingerprint(volume.id.as_str(), source_path).await?;
    let kdf_salt = B64
        .decode(&volume.kdf_salt)
        .map_err(|e| EngineError::InvalidInput(format!("invalid kdf_salt: {e}")))?;

    let target_provider = volume.target_provider_id.and_then(&resolve_provider);
    let chunk_size = select_chunk_size(
        volume,
        mime_type,
        file_size,
        target_provider.as_ref(),
        options.chunk_size_override,
    );

    let (data_shards, parity_shards, candidate_providers): (u16, u16, Vec<i64>) =
        match volume.volume_kind {
            VolumeKind::Enterprise => {
                let target = volume.target_provider_id.ok_or_else(|| {
                    EngineError::InvalidInput("enterprise volume missing target_provider_id".into())
                })?;
                (1, 0, vec![target])
            }
            VolumeKind::Standard => {
                if provider_ids.is_empty() {
                    return Err(EngineError::InvalidInput(
                        "at least one provider is required for upload".into(),
                    ));
                }
                (
                    volume.default_data_shards,
                    volume.default_parity_shards,
                    provider_ids.to_vec(),
                )
            }
        };

    // Prepare v3 FileDEK and optional sealed metadata envelope.
    let file_uuid = FileUuid::new();
    let fresh_dek = generate_file_dek();
    let wrapped_dek = wrap_file_dek(
        unlocked_key.expose_master_key(),
        &volume.id,
        file_uuid,
        1,
        &fresh_dek,
    )?;

    let media_metadata = if !options.skip_media_probe {
        match aether_media::probe_file(source_path, mime_type).await {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!(error = %e, path = %source_path.display(), "preflight media probe skipped");
                None
            }
        }
    } else {
        None
    };

    let thumbnail_ref = if !options.skip_media_probe {
        match aether_media::generate_jpeg_thumbnail(source_path, mime_type).await {
            Ok(Some(jpeg)) => aether_media::seal_thumbnail(
                unlocked_key.expose_master_key(),
                &volume.id,
                &jpeg,
            )
            .ok(),
            Ok(None) => None,
            Err(e) => {
                tracing::debug!(error = %e, path = %source_path.display(), "thumbnail generation skipped");
                None
            }
        }
    } else {
        None
    };

    let mut sealed_meta_json = serde_json::json!({
        "name": &file_name,
        "mime_type": mime_type,
    });
    if let Some(ref mm) = media_metadata {
        if let Ok(mm_val) = serde_json::to_value(mm) {
            if let Some(obj) = sealed_meta_json.as_object_mut() {
                obj.insert("media_metadata".into(), mm_val);
            }
        }
    }
    let encrypted_meta = seal_metadata(
        unlocked_key.expose_master_key(),
        &kdf_salt,
        &volume.id,
        sealed_meta_json.to_string().as_bytes(),
    )?;

    let reg = store
        .register_file(RegisterFileInput {
            uuid: file_uuid,
            volume_id: volume.id.clone(),
            folder_id,
            name: file_name.clone(),
            size_bytes: file_size,
            mime_type: mime_type.to_owned(),
            thumbnail_ref,
            fingerprint: Some(fingerprint),
            media_metadata,
            encrypted_meta: Some(encrypted_meta),
            crypto_version: CryptoVersion::V3,
            wrapped_dek: Some(wrapped_dek),
        })
        .await?;

    // If resumed, unwrap the ORIGINAL FileDEK so chunk keys match already-uploaded chunks!
    let active_file_uuid = reg.file.uuid;
    let active_version = reg.version.version;
    let active_dek = if reg.resumed {
        let wrapped = reg.version.wrapped_dek.as_deref().ok_or_else(|| {
            EngineError::InvalidInput("resumed v3 file missing wrapped_dek".into())
        })?;
        unwrap_file_dek(
            unlocked_key.expose_master_key(),
            &volume.id,
            active_file_uuid,
            active_version,
            wrapped,
        )?
    } else {
        fresh_dek
    };

    let total_chunks = if file_size == 0 {
        1u32
    } else {
        u32::try_from(file_size.div_ceil(chunk_size))
            .map_err(|_| EngineError::InvalidInput("file exceeds u32 chunk count".into()))?
    };

    let completed_set: std::collections::HashSet<u32> =
        reg.completed_chunks.iter().copied().collect();
    let uploaded_plain_bytes: u64 = completed_set
        .iter()
        .map(|&idx| {
            let start = u64::from(idx) * chunk_size;
            file_size.saturating_sub(start).min(chunk_size)
        })
        .sum();
    on_progress(uploaded_plain_bytes, file_size);

    let pending_indices: Vec<u32> = (0..total_chunks)
        .filter(|idx| !completed_set.contains(idx))
        .collect();
    if pending_indices.is_empty() {
        return Ok(reg.file);
    }

    let (read_tx, read_rx) =
        mpsc::channel::<Result<ReadChunkItem, EngineError>>(PIPELINE_CHANNEL_DEPTH);

    // Stage 1: Bounded Async Disk Reader
    let reader_path = source_path.to_path_buf();
    let reader_cancel = cancel.clone();
    let pending_for_reader = pending_indices.clone();
    let reader_handle = tokio::spawn(async move {
        let mut file = match tokio::fs::File::open(&reader_path).await {
            Ok(f) => f,
            Err(e) => {
                let _ = read_tx.send(Err(e.into())).await;
                return;
            }
        };
        for chunk_index in pending_for_reader {
            if reader_cancel.is_cancelled() {
                let _ = read_tx.send(Err(EngineError::Cancelled)).await;
                return;
            }
            let offset = u64::from(chunk_index) * chunk_size;
            let expected_len = usize::try_from(file_size.saturating_sub(offset).min(chunk_size))
                .unwrap_or(0);
            if let Err(e) = file.seek(std::io::SeekFrom::Start(offset)).await {
                let _ = read_tx.send(Err(e.into())).await;
                return;
            }
            let mut buf = Zeroizing::new(vec![0u8; expected_len]);
            if expected_len > 0 {
                if let Err(e) = file.read_exact(&mut buf).await {
                    let _ = read_tx.send(Err(e.into())).await;
                    return;
                }
            }
            if read_tx
                .send(Ok(ReadChunkItem {
                    chunk_index,
                    plain: buf,
                }))
                .await
                .is_err()
            {
                return;
            }
        }
    });

    run_upload_stages_2_and_3(
        store,
        compute,
        volume,
        kdf_salt,
        active_dek,
        reg,
        file_size,
        chunk_size,
        total_chunks,
        uploaded_plain_bytes,
        data_shards,
        parity_shards,
        candidate_providers,
        options.backup_provider_id,
        read_rx,
        reader_handle,
        resolve_provider,
        on_progress,
        cancel,
    )
    .await
}

/// Encrypt, erasure-code, and upload an in-memory `Zeroizing<Vec<u8>>` payload
/// Multi-threaded upload pipeline driven by an in-memory `Zeroizing<Vec<u8>>` buffer
/// directly without writing plaintext temporary files to disk (for VFS write-back).
#[allow(clippy::too_many_arguments)]
pub async fn upload_bytes_pipeline<F, P>(
    store: &AetherStore,
    compute: &ComputePools,
    volume: &Volume,
    unlocked_key: &UnlockedVolumeKey,
    folder_id: Option<i64>,
    file_name: &str,
    mime_type: &str,
    data: Zeroizing<Vec<u8>>,
    options: UploadOptions,
    provider_ids: &[i64],
    resolve_provider: F,
    on_progress: P,
    cancel: CancellationToken,
) -> Result<File, EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Send + Sync,
    P: Fn(u64, u64) + Send + Sync,
{
    let file_size = data.len() as u64;
    let shared = Arc::new(data);
    upload_chunked_pipeline(
        store,
        compute,
        volume,
        unlocked_key,
        folder_id,
        file_name,
        mime_type,
        file_size,
        options,
        provider_ids,
        resolve_provider,
        move |chunk_index, chunk_size, file_size| {
            let start = usize::try_from(u64::from(chunk_index) * chunk_size).unwrap_or(0);
            let len = usize::try_from(file_size.saturating_sub(start as u64).min(chunk_size))
                .unwrap_or(0);
            let slice = if len == 0 {
                Vec::new()
            } else {
                shared[start..start + len].to_vec()
            };
            Ok(Zeroizing::new(slice))
        },
        on_progress,
        cancel,
    )
    .await
}

/// Multi-threaded upload pipeline driven lazily chunk-by-chunk from an encrypted staging
/// reader so full-file plaintext never resides in RAM or unencrypted storage.
#[allow(clippy::too_many_arguments)]
pub async fn upload_chunked_pipeline<F, P, C>(
    store: &AetherStore,
    compute: &ComputePools,
    volume: &Volume,
    unlocked_key: &UnlockedVolumeKey,
    folder_id: Option<i64>,
    file_name: &str,
    mime_type: &str,
    file_size: u64,
    options: UploadOptions,
    provider_ids: &[i64],
    resolve_provider: F,
    read_chunk: C,
    on_progress: P,
    cancel: CancellationToken,
) -> Result<File, EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Send + Sync,
    P: Fn(u64, u64) + Send + Sync,
    C: Fn(u32, u64, u64) -> Result<Zeroizing<Vec<u8>>, EngineError> + Send + Sync + 'static,
{
    if volume.crypto_version == CryptoVersion::V2 {
        return Err(EngineError::Crypto(
            aether_crypto::CryptoError::LegacyWriteForbidden,
        ));
    }
    if file_name.trim().is_empty() {
        return Err(EngineError::InvalidInput("file_name must not be empty".into()));
    }

    let kdf_salt = B64
        .decode(&volume.kdf_salt)
        .map_err(|e| EngineError::InvalidInput(format!("invalid kdf_salt: {e}")))?;

    let target_provider = volume.target_provider_id.and_then(&resolve_provider);
    let chunk_size = select_chunk_size(
        volume,
        mime_type,
        file_size,
        target_provider.as_ref(),
        options.chunk_size_override,
    );

    let (data_shards, parity_shards, candidate_providers): (u16, u16, Vec<i64>) =
        match volume.volume_kind {
            VolumeKind::Enterprise => {
                let target = volume.target_provider_id.ok_or_else(|| {
                    EngineError::InvalidInput("enterprise volume missing target_provider_id".into())
                })?;
                (1, 0, vec![target])
            }
            VolumeKind::Standard => {
                if provider_ids.is_empty() {
                    return Err(EngineError::InvalidInput(
                        "at least one provider is required for upload".into(),
                    ));
                }
                (
                    volume.default_data_shards,
                    volume.default_parity_shards,
                    provider_ids.to_vec(),
                )
            }
        };

    let file_uuid = FileUuid::new();
    let fresh_dek = generate_file_dek();
    let wrapped_dek = wrap_file_dek(
        unlocked_key.expose_master_key(),
        &volume.id,
        file_uuid,
        1,
        &fresh_dek,
    )?;

    let sealed_meta_json = serde_json::json!({
        "name": file_name,
        "mime_type": mime_type,
    });
    let encrypted_meta = seal_metadata(
        unlocked_key.expose_master_key(),
        &kdf_salt,
        &volume.id,
        sealed_meta_json.to_string().as_bytes(),
    )?;

    let reg = store
        .register_file(RegisterFileInput {
            uuid: file_uuid,
            volume_id: volume.id.clone(),
            folder_id,
            name: file_name.to_owned(),
            size_bytes: file_size,
            mime_type: mime_type.to_owned(),
            thumbnail_ref: None,
            fingerprint: None,
            media_metadata: None,
            encrypted_meta: Some(encrypted_meta),
            crypto_version: CryptoVersion::V3,
            wrapped_dek: Some(wrapped_dek),
        })
        .await?;

    let active_dek = fresh_dek;
    let total_chunks = if file_size == 0 {
        1u32
    } else {
        u32::try_from(file_size.div_ceil(chunk_size))
            .map_err(|_| EngineError::InvalidInput("file exceeds u32 chunk count".into()))?
    };
    on_progress(0, file_size);

    let (read_tx, read_rx) =
        mpsc::channel::<Result<ReadChunkItem, EngineError>>(PIPELINE_CHANNEL_DEPTH);
    let reader_cancel = cancel.clone();
    let read_chunk_fn = Arc::new(read_chunk);
    let reader_handle = tokio::spawn(async move {
        for chunk_index in 0..total_chunks {
            if reader_cancel.is_cancelled() {
                let _ = read_tx.send(Err(EngineError::Cancelled)).await;
                return;
            }
            let rcf = Arc::clone(&read_chunk_fn);
            let chunk_res = tokio::task::spawn_blocking(move || rcf(chunk_index, chunk_size, file_size))
                .await
                .unwrap_or_else(|e| Err(EngineError::InvalidInput(format!("chunk reader task failed: {e}"))));
            match chunk_res {
                Ok(plain) => {
                    if read_tx
                        .send(Ok(ReadChunkItem { chunk_index, plain }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) => {
                    let _ = read_tx.send(Err(e)).await;
                    return;
                }
            }
        }
    });

    run_upload_stages_2_and_3(
        store,
        compute,
        volume,
        kdf_salt,
        active_dek,
        reg,
        file_size,
        chunk_size,
        total_chunks,
        0,
        data_shards,
        parity_shards,
        candidate_providers,
        options.backup_provider_id,
        read_rx,
        reader_handle,
        resolve_provider,
        on_progress,
        cancel,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_upload_stages_2_and_3<F, P>(
    store: &AetherStore,
    compute: &ComputePools,
    volume: &Volume,
    kdf_salt: Vec<u8>,
    active_dek: Zeroizing<[u8; 32]>,
    reg: aether_store::RegisterFileResult,
    file_size: u64,
    chunk_size: u64,
    total_chunks: u32,
    mut uploaded_plain_bytes: u64,
    data_shards: u16,
    parity_shards: u16,
    candidate_providers: Vec<i64>,
    backup_provider_id: Option<i64>,
    mut read_rx: mpsc::Receiver<Result<ReadChunkItem, EngineError>>,
    reader_handle: tokio::task::JoinHandle<()>,
    resolve_provider: F,
    on_progress: P,
    cancel: CancellationToken,
) -> Result<File, EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Send + Sync,
    P: Fn(u64, u64) + Send + Sync,
{
    let active_file_uuid = reg.file.uuid;
    let active_version = reg.version.version;
    let (enc_tx, mut enc_rx) =
        mpsc::channel::<Result<EncodedChunkItem, EngineError>>(PIPELINE_CHANNEL_DEPTH);

    // Stage 2: Rayon Compute Pool (Encrypt v3 + RS Encode + BLAKE3)
    let compute_clone = compute.clone();
    let vol_id = volume.id.clone();
    let enc_cancel = cancel.clone();
    let encoder_handle = tokio::spawn(async move {
        while let Some(item_res) = read_rx.recv().await {
            if enc_cancel.is_cancelled() {
                let _ = enc_tx.send(Err(EngineError::Cancelled)).await;
                return;
            }
            let item = match item_res {
                Ok(i) => i,
                Err(e) => {
                    let _ = enc_tx.send(Err(e)).await;
                    return;
                }
            };
            let ctx = ChunkContext {
                volume_id: vol_id.clone(),
                file_uuid: active_file_uuid,
                version: active_version,
                chunk_index: item.chunk_index,
                total_chunks,
            };
            let dek_for_task = active_dek.clone();
            let salt_for_task = kdf_salt.clone();
            let plain = item.plain;
            let k = usize::from(data_shards);
            let m_shards = usize::from(parity_shards);
            let res = compute_clone
                .spawn(move || -> Result<EncodedChunkItem, EngineError> {
                    let plain_size = plain.len() as u64;
                    let cipher = encrypt_chunk_v3(&dek_for_task, &salt_for_task, &ctx, &plain)?;
                    drop(plain);
                    let cipher_size = cipher.len() as u64;
                    let t0 = Instant::now();
                    let encoded = encode(RsCodec::LeopardSimd, &cipher, k, m_shards)?;
                    m::record_erasure_encode_ms(t0.elapsed().as_secs_f64() * 1000.0);
                    let digests: Vec<[u8; 32]> =
                        encoded.shards.iter().map(|s| shard_digest(s)).collect();
                    Ok(EncodedChunkItem {
                        chunk_index: ctx.chunk_index,
                        plain_size,
                        cipher_size,
                        shards: encoded.shards,
                        digests,
                    })
                })
                .await;

            match res {
                Ok(Ok(encoded_item)) => {
                    if enc_tx.send(Ok(encoded_item)).await.is_err() {
                        return;
                    }
                }
                Ok(Err(e)) | Err(e) => {
                    let _ = enc_tx.send(Err(e)).await;
                    return;
                }
            }
        }
    });

    // Stage 3: Bounded Async Shard Uploader
    while let Some(encoded_res) = enc_rx.recv().await {
        if cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }
        let encoded = encoded_res?;
        let alloc = store
            .allocate_chunk_and_shards(AllocateChunkInput {
                file_version_id: reg.version.id,
                chunk_index: encoded.chunk_index,
                chunk_size,
                plain_size: encoded.plain_size,
                cipher_size: encoded.cipher_size,
                data_shards,
                parity_shards,
                rs_codec: RsCodec::LeopardSimd,
                provider_ids: candidate_providers.clone(),
            })
            .await?;

        let mut upload_futs = Vec::new();
        for shard in alloc.shards {
            if shard.status == aether_domain::ShardStatus::Healthy {
                continue;
            }
            let idx = usize::from(shard.shard_index);
            let shard_bytes = encoded.shards.get(idx).cloned().ok_or_else(|| {
                EngineError::InvalidInput(format!("missing encoded shard index {idx}"))
            })?;
            let digest = encoded.digests[idx];
            let provider = resolve_provider(shard.provider_id).ok_or_else(|| {
                EngineError::InvalidInput(format!("provider {} not loaded", shard.provider_id))
            })?;
            let cancel_child = cancel.child_token();
            let store_ref = store.clone();
            upload_futs.push(async move {
                let len = shard_bytes.len() as u64;
                let stream =
                    bytes_to_stream(Bytes::from(shard_bytes), DEFAULT_STREAM_FRAME_BYTES);
                let shard_name = format!(
                    "{}_{}_{}",
                    reg.version.id, encoded.chunk_index, shard.shard_index
                );
                let receipt = provider
                    .upload_shard(&shard_name, len, stream, cancel_child)
                    .await?;
                store_ref
                    .mark_shard_healthy(shard.id, receipt.provider_file_id, Some(digest))
                    .await?;
                m::record_upload_bytes(len);
                if let Some(bp) = backup_provider_id {
                    let payload = serde_json::to_string(&JobPayload::BackupShard {
                        shard_id: shard.id,
                        backup_provider_id: bp,
                        object_key: format!("backups/shard_{}.enc", shard.id),
                    })?;
                    store_ref.enqueue_job(JobType::BackupShard, payload, 10).await?;
                }
                Ok::<(), EngineError>(())
            });
        }

        try_join_all(upload_futs).await?;
        uploaded_plain_bytes += encoded.plain_size;
        on_progress(uploaded_plain_bytes, file_size);
    }

    let _ = reader_handle.await;
    let _ = encoder_handle.await;
    Ok(reg.file)
}
