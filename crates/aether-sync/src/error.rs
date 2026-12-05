//! Error types for `aether-sync`.

/// Errors returned by Mode B remote control-plane sync operations.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// HTTP transport failure.
    #[error("http transport error: {0}")]
    Http(#[from] reqwest::Error),
    /// Remote API returned non-2xx status.
    #[error("remote api error ({status}): {message}")]
    Api {
        /// HTTP status code.
        status: u16,
        /// Server error message.
        message: String,
    },
    /// Local SQLite catalog store error.
    #[error("local store error: {0}")]
    Store(#[from] aether_store::StoreError),
    /// Domain invariant violation.
    #[error("domain error: {0}")]
    Domain(#[from] aether_domain::DomainError),
    /// Local checkpoint I/O error.
    #[error("checkpoint I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization error.
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    /// Peer pairing or token cryptographic error.
    #[error("peer crypto error: {0}")]
    Crypto(String),
    /// Invalid or expired pairing payload.
    #[error("invalid pairing code: {0}")]
    InvalidPairing(String),
}
