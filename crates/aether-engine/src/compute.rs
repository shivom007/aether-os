//! Dedicated Rayon thread-pool isolation for Argon2id, AES-GCM, and Reed-Solomon
//! so CPU-bound work never starves Tokio async I/O or the Iced UI thread (architecture §6.2).

use std::sync::Arc;

use tokio::sync::oneshot;

use crate::EngineError;

/// Isolated CPU compute thread pool.
#[derive(Clone)]
pub struct ComputePools {
    crypto_rs_pool: Arc<rayon::ThreadPool>,
}

impl ComputePools {
    /// Build a pool sized to `max(1, num_cpus - 2)` worker threads.
    pub fn new_default() -> Result<Self, EngineError> {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let threads = cpus.saturating_sub(2).max(1);
        Self::with_threads(threads)
    }

    /// Build a pool with an explicit thread count.
    pub fn with_threads(threads: usize) -> Result<Self, EngineError> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads.max(1))
            .thread_name(|idx| format!("aether-compute-{idx}"))
            .build()
            .map_err(|e| EngineError::Compute(format!("failed to build rayon pool: {e}")))?;
        Ok(Self {
            crypto_rs_pool: Arc::new(pool),
        })
    }

    /// Execute a CPU-intensive closure on the dedicated compute pool and await its result.
    pub async fn spawn<F, R>(&self, f: F) -> Result<R, EngineError>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        self.crypto_rs_pool.spawn(move || {
            let res = f();
            let _ = tx.send(res);
        });
        rx.await
            .map_err(|_| EngineError::Compute("compute task panicked or cancelled".into()))
    }
}
