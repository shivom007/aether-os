//! Error types for `aether-vfs`.

use aether_domain::VolumeId;

/// Errors returned by virtual filesystem operations, write-back staging, and drive mounts.
#[derive(Debug, thiserror::Error)]
pub enum VfsError {
    /// Target path does not exist.
    #[error("path not found: {0}")]
    NotFound(String),
    /// Entry already exists.
    #[error("path already exists: {0}")]
    AlreadyExists(String),
    /// Directory is not empty.
    #[error("directory not empty: {0}")]
    NotEmpty(String),
    /// Operation expected a file but found a directory.
    #[error("is a directory: {0}")]
    IsDirectory(String),
    /// Operation expected a directory but found a file.
    #[error("not a directory: {0}")]
    NotDirectory(String),
    /// Volume must be unlocked before mounting or accessing dentries.
    #[error("volume {0} is locked")]
    VolumeLocked(VolumeId),
    /// Malformed or traversal path.
    #[error("invalid virtual path: {0}")]
    InvalidPath(String),
    /// Engine pipeline or catalog failure.
    #[error("engine error: {0}")]
    Engine(#[from] aether_engine::EngineError),
    /// Encrypted stream error.
    #[error("media stream error: {0}")]
    Media(#[from] aether_media::MediaError),
    /// Encrypted write-back staging error.
    #[error("staging error: {0}")]
    Staging(String),
    /// Drive mount lifecycle failure.
    #[error("mount error: {0}")]
    Mount(String),
    /// Local I/O error.
    #[error("vfs I/O error: {0}")]
    Io(#[from] std::io::Error),
}
