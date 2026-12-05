//! Transactional outbox durable job queue repository.

use aether_domain::{Job, JobStatus, JobType};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{
    job_status_str, job_type_str, now_rfc3339, parse_dt, parse_job_status, parse_job_type, to_u32,
    AetherStore, StoreError,
};

/// Payload for [`JobType::DeleteShard`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteShardPayload {
    /// Primary provider id.
    pub provider_id: i64,
    /// Primary provider object id.
    pub provider_file_id: String,
    /// Optional backup provider id.
    pub backup_provider_id: Option<i64>,
    /// Optional backup object key.
    pub backup_object_key: Option<String>,
}

/// Typed helper payloads for durable outbox jobs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JobPayload {
    /// Delete a shard from primary/backup providers.
    DeleteShard(DeleteShardPayload),
    /// Replicate a healthy shard to a backup provider.
    BackupShard {
        /// Shard row id.
        shard_id: i64,
        /// Backup provider id.
        backup_provider_id: i64,
        /// Destination object key.
        object_key: String,
    },
    /// Verify & optionally self-heal a chunk.
    ScrubChunk {
        /// Chunk row id.
        chunk_id: i64,
    },
    /// Sweep stale pending shards older than cutoff hours.
    GcSweep {
        /// Cutoff age in hours.
        max_age_hours: u64,
    },
}

/// Summary counts by job lifecycle status.
#[derive(Debug, Clone, Default)]
pub struct JobCounts {
    /// Queued count.
    pub queued: u64,
    /// Running count.
    pub running: u64,
    /// Completed count.
    pub completed: u64,
    /// Failed count.
    pub failed: u64,
}

fn row_to_job(row: &sqlx::sqlite::SqliteRow) -> Result<Job, StoreError> {
    let jt_str: String = row.try_get("job_type")?;
    let st_str: String = row.try_get("status")?;
    let next_str: String = row.try_get("next_run_at")?;
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    Ok(Job {
        id: row.try_get("id")?,
        job_type: parse_job_type(&jt_str)?,
        payload_json: row.try_get("payload_json")?,
        status: parse_job_status(&st_str)?,
        attempts: to_u32(row.try_get("attempts")?, "attempts")?,
        max_attempts: to_u32(row.try_get("max_attempts")?, "max_attempts")?,
        next_run_at: parse_dt(&next_str)?,
        locked_by: row.try_get("locked_by")?,
        last_error: row.try_get("last_error")?,
        created_at: parse_dt(&created_str)?,
        updated_at: parse_dt(&updated_str)?,
    })
}

impl AetherStore {
    /// Enqueue a durable job.
    pub async fn enqueue_job(
        &self,
        job_type: JobType,
        payload_json: String,
        max_attempts: u32,
    ) -> Result<Job, StoreError> {
        let now = now_rfc3339();
        let res = sqlx::query(
            "INSERT INTO jobs (
                job_type, payload_json, status, attempts, max_attempts,
                next_run_at, created_at, updated_at
            ) VALUES (?, ?, 'queued', 0, ?, ?, ?, ?)",
        )
        .bind(job_type_str(job_type))
        .bind(payload_json)
        .bind(i64::from(max_attempts))
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        let id = res.last_insert_rowid();
        let row = sqlx::query("SELECT * FROM jobs WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        row_to_job(&row)
    }

    /// Atomically claim the next runnable job due at or before `now`.
    pub async fn lease_next_job(
        &self,
        worker_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Job>, StoreError> {
        let mut tx = self.pool.begin().await?;
        let now_str = now.to_rfc3339();
        let candidate = sqlx::query(
            "SELECT id FROM jobs
             WHERE status = 'queued' AND next_run_at <= ?
             ORDER BY id ASC LIMIT 1",
        )
        .bind(&now_str)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = candidate else {
            tx.commit().await?;
            return Ok(None);
        };
        let id: i64 = row.try_get("id")?;
        let updated = sqlx::query(
            "UPDATE jobs
             SET status = 'running', locked_by = ?, updated_at = ?
             WHERE id = ? AND status = 'queued'",
        )
        .bind(worker_id)
        .bind(&now_str)
        .bind(id)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            tx.commit().await?;
            return Ok(None);
        }

        let job_row = sqlx::query("SELECT * FROM jobs WHERE id = ?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(row_to_job(&job_row)?))
    }

    /// Mark a leased job as completed.
    pub async fn complete_job(&self, job_id: i64) -> Result<(), StoreError> {
        let now = now_rfc3339();
        sqlx::query(
            "UPDATE jobs SET status = 'completed', locked_by = NULL, updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(job_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record a job failure; requeues until `attempts >= max_attempts`, then marks `failed`.
    pub async fn fail_job(
        &self,
        job_id: i64,
        error: &str,
        next_run_at: DateTime<Utc>,
    ) -> Result<JobStatus, StoreError> {
        let row = sqlx::query("SELECT attempts, max_attempts FROM jobs WHERE id = ?")
            .bind(job_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "job",
                id: job_id.to_string(),
            })?;
        let attempts = to_u32(row.try_get("attempts")?, "attempts")? + 1;
        let max_attempts = to_u32(row.try_get("max_attempts")?, "max_attempts")?;
        let status = if attempts >= max_attempts {
            JobStatus::Failed
        } else {
            JobStatus::Queued
        };
        let now = now_rfc3339();
        sqlx::query(
            "UPDATE jobs
             SET status = ?, attempts = ?, next_run_at = ?, locked_by = NULL,
                 last_error = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(job_status_str(status))
        .bind(i64::from(attempts))
        .bind(next_run_at.to_rfc3339())
        .bind(error)
        .bind(&now)
        .bind(job_id)
        .execute(&self.pool)
        .await?;
        Ok(status)
    }

    /// Re-queue all `failed` jobs and reset their attempt counter.
    pub async fn retry_failed_jobs(&self) -> Result<u64, StoreError> {
        let now = now_rfc3339();
        let res = sqlx::query(
            "UPDATE jobs
             SET status = 'queued', attempts = 0, next_run_at = ?, locked_by = NULL, updated_at = ?
             WHERE status = 'failed'",
        )
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Recover any jobs left in `running` state after an unexpected process crash.
    pub async fn recover_stale_running_jobs(&self) -> Result<u64, StoreError> {
        let now = now_rfc3339();
        let res = sqlx::query(
            "UPDATE jobs
             SET status = 'queued', locked_by = NULL, next_run_at = ?, updated_at = ?
             WHERE status = 'running'",
        )
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// List the most recent jobs for the Workers UI.
    pub async fn list_recent_jobs(&self, limit: u32) -> Result<Vec<Job>, StoreError> {
        let rows = sqlx::query("SELECT * FROM jobs ORDER BY id DESC LIMIT ?")
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_job).collect()
    }

    /// Aggregate job counts by status.
    pub async fn job_counts(&self) -> Result<JobCounts, StoreError> {
        let rows = sqlx::query("SELECT status, COUNT(*) AS cnt FROM jobs GROUP BY status")
            .fetch_all(&self.pool)
            .await?;
        let mut counts = JobCounts::default();
        for row in rows {
            let st: String = row.try_get("status")?;
            let cnt: i64 = row.try_get("cnt")?;
            let n = u64::try_from(cnt).unwrap_or(0);
            match st.as_str() {
                "queued" => counts.queued = n,
                "running" => counts.running = n,
                "completed" => counts.completed = n,
                "failed" => counts.failed = n,
                _ => {}
            }
        }
        Ok(counts)
    }
}
