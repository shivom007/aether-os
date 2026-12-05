//! In-process `metrics` counters/histograms and Prometheus text exposition (architecture §11.1).

use std::sync::OnceLock;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};

static PROM_HANDLE: OnceLock<Option<PrometheusHandle>> = OnceLock::new();

/// Initialize (idempotently) the global in-process Prometheus recorder and return
/// a cloneable handle for rendering `/metrics` exposition text.
pub fn init_prometheus_recorder() -> Option<PrometheusHandle> {
    PROM_HANDLE
        .get_or_init(|| PrometheusBuilder::new().install_recorder().ok())
        .clone()
}

/// Render current Prometheus exposition text, or an informative comment if another
/// recorder was already installed externally.
pub fn render_prometheus_text() -> String {
    match init_prometheus_recorder() {
        Some(handle) => handle.render(),
        None => "# prometheus recorder unavailable\n".to_owned(),
    }
}

pub(crate) fn record_upload_bytes(n: u64) {
    metrics::counter!("aether_upload_bytes_total").increment(n);
}

pub(crate) fn record_download_bytes(n: u64) {
    metrics::counter!("aether_download_bytes_total").increment(n);
}

pub(crate) fn record_erasure_encode_ms(ms: f64) {
    metrics::histogram!("aether_erasure_encode_duration_ms").record(ms);
}

pub(crate) fn record_erasure_reconstruct_ms(ms: f64) {
    metrics::histogram!("aether_erasure_reconstruct_duration_ms").record(ms);
}

pub(crate) fn record_hedge_triggered() {
    metrics::counter!("aether_hedge_triggered_total").increment(1);
}

pub(crate) fn record_hedge_won() {
    metrics::counter!("aether_hedge_won_total").increment(1);
}

pub(crate) fn set_job_queue_depth(queued: u64, running: u64, failed: u64) {
    metrics::gauge!("aether_job_queue_depth", "status" => "queued").set(queued as f64);
    metrics::gauge!("aether_job_queue_depth", "status" => "running").set(running as f64);
    metrics::gauge!("aether_job_queue_depth", "status" => "failed").set(failed as f64);
}
