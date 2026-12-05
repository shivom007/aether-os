//! Concurrency semaphore, EWMA latency tracker, and circuit breaker wrapper.

use std::ops::Range;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aether_domain::ProviderKind;
use async_trait::async_trait;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::{
    ByteStream, HealthReport, ProviderError, ProviderStrategy, StorageProvider, UploadReceipt,
};

const CIRCUIT_FAILURE_THRESHOLD: u32 = 5;
const CIRCUIT_OPEN_COOLDOWN: Duration = Duration::from_secs(30);

/// Wraps a [`StorageProvider`] with bounded concurrency, EWMA latency tracking,
/// and a simple failure circuit breaker.
pub struct ManagedProvider {
    inner: Arc<dyn StorageProvider>,
    permits: Arc<Semaphore>,
    ewma_ms: AtomicU32,
    consecutive_failures: AtomicU32,
    opened_until_epoch_ms: AtomicU64,
    probe_lock: Mutex<()>,
}

impl ManagedProvider {
    /// Wrap a concrete provider using its declared `max_concurrency`.
    pub fn new(inner: Arc<dyn StorageProvider>) -> Self {
        let max_conc = inner.strategy().max_concurrency.max(1);
        Self {
            inner,
            permits: Arc::new(Semaphore::new(max_conc)),
            ewma_ms: AtomicU32::new(0),
            consecutive_failures: AtomicU32::new(0),
            opened_until_epoch_ms: AtomicU64::new(0),
            probe_lock: Mutex::new(()),
        }
    }

    /// Current smoothed EWMA latency in milliseconds.
    pub fn ewma_latency_ms(&self) -> u32 {
        self.ewma_ms.load(Ordering::Relaxed)
    }

    /// Whether the circuit breaker is currently open.
    pub fn is_circuit_open(&self) -> bool {
        let until = self.opened_until_epoch_ms.load(Ordering::Relaxed);
        until > now_epoch_ms()
    }

    fn record_success(&self, elapsed: Duration) {
        self.consecutive_failures.store(0, Ordering::Relaxed);
        self.opened_until_epoch_ms.store(0, Ordering::Relaxed);
        let sample = u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX);
        let prev = self.ewma_ms.load(Ordering::Relaxed);
        let next = if prev == 0 {
            sample
        } else {
            // alpha = 0.25 -> (3*prev + sample) / 4
            prev.saturating_mul(3).saturating_add(sample) / 4
        };
        self.ewma_ms.store(next, Ordering::Relaxed);
    }

    fn record_failure(&self, err: &ProviderError) {
        if matches!(err, ProviderError::Cancelled | ProviderError::NotFound(_)) {
            return;
        }
        let fails = self.consecutive_failures.fetch_add(1, Ordering::Relaxed) + 1;
        if fails >= CIRCUIT_FAILURE_THRESHOLD {
            let until = now_epoch_ms() + CIRCUIT_OPEN_COOLDOWN.as_millis() as u64;
            self.opened_until_epoch_ms.store(until, Ordering::Relaxed);
        }
    }

    fn check_circuit(&self) -> Result<(), ProviderError> {
        if self.is_circuit_open() {
            return Err(ProviderError::CircuitOpen);
        }
        Ok(())
    }
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[async_trait]
impl StorageProvider for ManagedProvider {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn strategy(&self) -> ProviderStrategy {
        self.inner.strategy()
    }

    async fn upload_shard(
        &self,
        shard_name: &str,
        content_len: u64,
        stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError> {
        self.check_circuit()?;
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| ProviderError::Cancelled)?;
        let start = Instant::now();
        match self
            .inner
            .upload_shard(shard_name, content_len, stream, cancel)
            .await
        {
            Ok(receipt) => {
                self.record_success(start.elapsed());
                Ok(receipt)
            }
            Err(e) => {
                self.record_failure(&e);
                Err(e)
            }
        }
    }

    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError> {
        self.check_circuit()?;
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| ProviderError::Cancelled)?;
        let start = Instant::now();
        match self
            .inner
            .download_shard(provider_file_id, range, cancel)
            .await
        {
            Ok(stream) => {
                self.record_success(start.elapsed());
                Ok(stream)
            }
            Err(e) => {
                self.record_failure(&e);
                Err(e)
            }
        }
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| ProviderError::Cancelled)?;
        self.inner.delete_shard(provider_file_id).await
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        let _guard = self.probe_lock.lock().await;
        let report = self.inner.check_health().await?;
        if report.healthy {
            self.record_success(Duration::from_millis(u64::from(report.latency_ms)));
        }
        Ok(report)
    }
}
