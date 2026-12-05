//! Durable outbox worker pool handling `DeleteShard`, `BackupShard`, `GcSweep`,
//! and proactive `ScrubChunk` self-healing (architecture §9.2–9.3).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use aether_domain::{Job, JobStatus, JobType, ShardStatus};
use aether_erasure::{encode, reconstruct, shard_digest, verify_shard};
use aether_providers::{
    bytes_to_stream, collect_stream, StorageProvider, DEFAULT_STREAM_FRAME_BYTES,
};
use aether_store::{AetherStore, DeleteShardPayload, JobPayload};
use bytes::Bytes;
use chrono::{Duration as ChronoDuration, Utc};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::contract::{EngineEvent, JobEventView};
use crate::{metrics as m, ComputePools, EngineError};

/// Exponential backoff matching `BackupShardWorkflow` (`5s * 2^attempts`, max `5m`).
pub fn retry_backoff(attempts: u32) -> ChronoDuration {
    let shift = attempts.min(10);
    let secs = 5i64.saturating_mul(1i64 << shift).min(300);
    ChronoDuration::seconds(secs)
}

/// Executes queued durable jobs from `aether-store`.
#[derive(Clone)]
pub struct JobRunner<F> {
    store: AetherStore,
    compute: ComputePools,
    paused: Arc<AtomicBool>,
    events: broadcast::Sender<EngineEvent>,
    resolve_provider: F,
}

impl<F> JobRunner<F>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>> + Clone + Send + Sync + 'static,
{
    /// Create a job runner.
    pub fn new(
        store: AetherStore,
        compute: ComputePools,
        paused: Arc<AtomicBool>,
        events: broadcast::Sender<EngineEvent>,
        resolve_provider: F,
    ) -> Self {
        Self {
            store,
            compute,
            paused,
            events,
            resolve_provider,
        }
    }

    /// Process all currently due queued jobs until the queue is empty (or paused).
    /// Returns the number of jobs processed (succeeded or failed).
    pub async fn drain_due_jobs(&self, worker_id: &str) -> Result<usize, EngineError> {
        let mut processed = 0usize;
        while !self.paused.load(Ordering::Relaxed) {
            let Some(job) = self.store.lease_next_job(worker_id, Utc::now()).await? else {
                break;
            };
            processed += 1;
            self.emit_job_event(&job, JobStatus::Running, None);
            match self.execute_job(&job).await {
                Ok(()) => {
                    self.store.complete_job(job.id).await?;
                    self.emit_job_event(&job, JobStatus::Completed, None);
                }
                Err(e) => {
                    let msg = e.to_string();
                    let next_run = Utc::now() + retry_backoff(job.attempts);
                    let new_status = self.store.fail_job(job.id, &msg, next_run).await?;
                    self.emit_job_event(&job, new_status, Some(msg));
                }
            }
        }
        if let Ok(counts) = self.store.job_counts().await {
            m::set_job_queue_depth(counts.queued, counts.running, counts.failed);
        }
        Ok(processed)
    }

    fn emit_job_event(&self, job: &Job, status: JobStatus, error: Option<String>) {
        let _ = self.events.send(EngineEvent::WorkerJobEvent(JobEventView {
            job_id: job.id,
            job_type: job.job_type,
            status,
            attempts: job.attempts,
            error,
        }));
    }

    async fn execute_job(&self, job: &Job) -> Result<(), EngineError> {
        match job.job_type {
            JobType::DeleteShard => {
                let payload: DeleteShardPayload = serde_json::from_str(&job.payload_json)
                    .map_err(|e| EngineError::InvalidInput(e.to_string()))?;
                let prov = (self.resolve_provider)(payload.provider_id).ok_or_else(|| {
                    EngineError::InvalidInput(format!("provider {} missing", payload.provider_id))
                })?;
                prov.delete_shard(&payload.provider_file_id).await?;
                if let (Some(bp_id), Some(key)) =
                    (payload.backup_provider_id, payload.backup_object_key)
                {
                    if let Some(bp) = (self.resolve_provider)(bp_id) {
                        bp.delete_shard(&key).await?;
                    }
                }
                Ok(())
            }
            JobType::BackupShard => {
                let JobPayload::BackupShard {
                    shard_id,
                    backup_provider_id,
                    object_key,
                } = serde_json::from_str(&job.payload_json)
                    .map_err(|e| EngineError::InvalidInput(e.to_string()))?
                else {
                    return Err(EngineError::InvalidInput("invalid BackupShard payload".into()));
                };
                let shard = self.store.get_shard(shard_id).await?;
                if shard.status != ShardStatus::Healthy {
                    return Err(EngineError::InvalidInput(format!(
                        "shard {shard_id} not healthy"
                    )));
                }
                let src = (self.resolve_provider)(shard.provider_id).ok_or_else(|| {
                    EngineError::InvalidInput(format!("provider {} missing", shard.provider_id))
                })?;
                let dst = (self.resolve_provider)(backup_provider_id).ok_or_else(|| {
                    EngineError::InvalidInput(format!(
                        "backup provider {backup_provider_id} missing"
                    ))
                })?;
                let cancel = CancellationToken::new();
                let stream = src
                    .download_shard(&shard.provider_file_id, None, cancel.clone())
                    .await?;
                let bytes = collect_stream(stream, &cancel).await?;
                let len = bytes.len() as u64;
                let upload_stream = bytes_to_stream(bytes, DEFAULT_STREAM_FRAME_BYTES);
                dst.upload_shard(&object_key, len, upload_stream, cancel)
                    .await?;
                self.store
                    .record_shard_backup(shard.id, backup_provider_id, &object_key)
                    .await?;
                Ok(())
            }
            JobType::GcSweep => {
                let JobPayload::GcSweep { max_age_hours } =
                    serde_json::from_str(&job.payload_json)
                        .map_err(|e| EngineError::InvalidInput(e.to_string()))?
                else {
                    return Err(EngineError::InvalidInput("invalid GcSweep payload".into()));
                };
                let hours = i64::try_from(max_age_hours).unwrap_or(24);
                let cutoff = Utc::now() - ChronoDuration::hours(hours);
                let stale = self.store.list_stale_pending_shards(cutoff).await?;
                for (shard, backup) in stale {
                    if let Some((bp_id, key)) = backup {
                        if let Some(bp) = (self.resolve_provider)(bp_id) {
                            let _ = bp.delete_shard(&key).await;
                        }
                    }
                    self.store.delete_shard_record(shard.id).await?;
                }
                Ok(())
            }
            JobType::ScrubChunk => {
                let JobPayload::ScrubChunk { chunk_id } = serde_json::from_str(&job.payload_json)
                    .map_err(|e| EngineError::InvalidInput(e.to_string()))?
                else {
                    return Err(EngineError::InvalidInput("invalid ScrubChunk payload".into()));
                };
                self.scrub_and_heal_chunk(chunk_id).await
            }
        }
    }

    /// Verify all shards in a chunk against their BLAKE3 digests and repair any
    /// missing or corrupted shards via Reed-Solomon reconstruction.
    pub async fn scrub_and_heal_chunk(&self, chunk_id: i64) -> Result<(), EngineError> {
        let cw = self.store.get_chunk_with_shards(chunk_id).await?;
        let k = usize::from(cw.chunk.data_shards);
        let m_shards = usize::from(cw.chunk.parity_shards);
        let cancel = CancellationToken::new();

        let mut healthy: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut damaged = Vec::new();

        for shard in &cw.shards {
            let Some(prov) = (self.resolve_provider)(shard.provider_id) else {
                damaged.push(shard.clone());
                continue;
            };
            match prov
                .download_shard(&shard.provider_file_id, None, cancel.clone())
                .await
            {
                Ok(stream) => match collect_stream(stream, &cancel).await {
                    Ok(bytes) => {
                        let valid = match shard.blake3_hash {
                            Some(expected) => verify_shard(&bytes, &expected).is_ok(),
                            None => true,
                        };
                        if valid {
                            healthy.push((usize::from(shard.shard_index), bytes.to_vec()));
                        } else {
                            let _ = self
                                .store
                                .mark_shard_status(shard.id, ShardStatus::Corrupted)
                                .await;
                            damaged.push(shard.clone());
                        }
                    }
                    Err(_) => {
                        let _ = self
                            .store
                            .mark_shard_status(shard.id, ShardStatus::Missing)
                            .await;
                        damaged.push(shard.clone());
                    }
                },
                Err(_) => {
                    let _ = self
                        .store
                        .mark_shard_status(shard.id, ShardStatus::Missing)
                        .await;
                    damaged.push(shard.clone());
                }
            }
        }

        if damaged.is_empty() {
            return Ok(());
        }
        if healthy.len() < k {
            return Err(EngineError::Erasure(
                aether_erasure::ErasureError::InsufficientShards {
                    needed: k,
                    have: healthy.len(),
                },
            ));
        }

        // Reconstruct ciphertext and re-encode all K+M shards so damaged shards are healed.
        let codec = cw.chunk.rs_codec;
        let cipher_size = usize::try_from(cw.chunk.cipher_size)
            .map_err(|_| EngineError::InvalidInput("cipher_size overflow".into()))?;
        let repaired_shards = self
            .compute
            .spawn(move || -> Result<Vec<Vec<u8>>, EngineError> {
                let cipher = reconstruct(codec, &healthy, k, m_shards, cipher_size)?;
                let reencoded = encode(codec, &cipher, k, m_shards)?;
                Ok(reencoded.shards)
            })
            .await??;

        for shard in damaged {
            let idx = usize::from(shard.shard_index);
            let new_bytes = repaired_shards.get(idx).cloned().ok_or_else(|| {
                EngineError::InvalidInput(format!("repaired shard index {idx} out of range"))
            })?;
            let digest = shard_digest(&new_bytes);
            let prov = (self.resolve_provider)(shard.provider_id).ok_or_else(|| {
                EngineError::InvalidInput(format!("provider {} missing", shard.provider_id))
            })?;
            let shard_name = format!(
                "{}_{}_{}_healed",
                cw.chunk.file_version_id, cw.chunk.chunk_index, shard.shard_index
            );
            let len = new_bytes.len() as u64;
            let receipt = prov
                .upload_shard(
                    &shard_name,
                    len,
                    bytes_to_stream(Bytes::from(new_bytes), DEFAULT_STREAM_FRAME_BYTES),
                    cancel.clone(),
                )
                .await?;
            self.store
                .mark_shard_healthy(shard.id, receipt.provider_file_id, Some(digest))
                .await?;
        }

        Ok(())
    }

    /// Background polling loop used by the desktop runtime.
    pub async fn run_loop(self, worker_id: String, shutdown: CancellationToken) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = tick.tick() => {
                    let _ = self.drain_due_jobs(&worker_id).await;
                }
            }
        }
    }
}
