//! Error types for `aether-media`.

/// Errors produced by media probing, thumbnailing, caching, streaming, and playback.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    /// Local filesystem or pipe I/O error.
    #[error("media I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Cryptographic encryption/decryption failure.
    #[error("media crypto error: {0}")]
    Crypto(#[from] aether_crypto::CryptoError),
    /// Image decoding or encoding failure.
    #[error("image codec error: {0}")]
    Image(#[from] image::ImageError),
    /// Container or track probing error.
    #[error("media probe error: {0}")]
    Probe(String),
    /// Encrypted chunk cache error.
    #[error("media cache error: {0}")]
    Cache(String),
    /// Seekable stream fetch or layout error.
    #[error("media stream error: {0}")]
    Stream(String),
    /// Playback decoder failure.
    #[error("media decoder error: {0}")]
    Decoder(String),
    /// Operation was cancelled (e.g., seek invalidating prefetcher or user close).
    #[error("media operation cancelled")]
    Cancelled,
    /// Requested byte range lies outside the file bounds.
    #[error("invalid media range: {0}")]
    InvalidRange(String),
    /// Unsupported media container or operation.
    #[error("unsupported media operation: {0}")]
    Unsupported(String),
}
