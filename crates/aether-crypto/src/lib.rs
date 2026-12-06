//! # aether-crypto
//!
//! Zero-knowledge cryptography for Aether-OS volumes.
//!
//! Implements the version-dispatched envelope formats from architecture §5:
//!
//! * **v1 (legacy):** chunk key from the Volume Master Key (VMK) via HKDF with an
//!   empty salt; random 12-byte IV prepended to the ciphertext; no AAD.
//! * **v2 (legacy):** deterministic key **and nonce** derived from the VMK. This
//!   reuses `(key, nonce)` across files in the same volume at the same chunk
//!   index — the critical flaw this crate documents and remediation-migrates.
//!   Read/decrypt only in production; encrypt is exposed for golden vectors.
//! * **v3 (default):** fresh random 32-byte `FileDEK` per file version, wrapped
//!   by the VMK; per-chunk keys/nonces scoped to `(volume, file, version, chunk)`
//!   with AAD binding `total_chunks` and `plain_size`.
//!
//! All key material lives in [`zeroize::Zeroizing`] / [`secrecy::SecretBox`]
//! wrappers and is wiped on drop. `Debug` output is redacted.

// `deny` (not `forbid`) so the single best-effort `mlock` FFI call in `hygiene`
// can be locally `#[allow(unsafe_code)]` with a documented safety argument.
#![deny(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod engine;
mod hygiene;
mod kdf;
mod metadata;
pub mod os_security;
mod recovery;

pub use engine::{
    decrypt_chunk_v1, decrypt_chunk_v2, decrypt_chunk_v3, encrypt_chunk_v1, encrypt_chunk_v2,
    encrypt_chunk_v3, generate_file_dek, unwrap_file_dek, wrap_file_dek, ChunkContext, CryptoEngine,
    FileDek,
};
pub use hygiene::{lock_memory_best_effort, UnlockedVolumeKey};
pub use os_security::{
    clear_clipboard_if_matches_sha256, harden_process_search_path, restrict_path_owner_only,
    set_process_windows_capture_excluded, windows_system_directory, windows_wnet_connect,
    windows_wnet_disconnect, write_secret_clipboard,
};
pub use kdf::{derive_master_key, master_key_fingerprint, KdfParams, MasterKey};
pub use metadata::{
    open_metadata, open_thumbnail_v1, seal_metadata, seal_thumbnail_v1, THUMBNAIL_CHUNK_INDEX,
};
pub use recovery::{
    derive_offline_pin_key, generate_recovery_kit, open_offline_pin_chunk,
    seal_offline_pin_chunk, unwrap_recovery_kit, GeneratedRecoveryKit,
};

/// AES-GCM nonce length used by every envelope version.
pub const NONCE_LEN: usize = 12;
/// AES-GCM authentication tag length.
pub const TAG_LEN: usize = 16;
/// Length of a master key / file DEK / chunk key.
pub const KEY_LEN: usize = 32;

/// Errors produced by cryptographic operations.
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// Argon2id or HKDF failure.
    #[error("key derivation failed: {0}")]
    Kdf(String),
    /// AEAD authentication failed (wrong key, tampered ciphertext, or wrong AAD).
    #[error("authentication failed: ciphertext rejected")]
    Authentication,
    /// An envelope was malformed (too short, bad length, bad encoding).
    #[error("malformed envelope: {0}")]
    MalformedEnvelope(String),
    /// A legacy v2 volume was used for a new write.
    #[error("crypto v2 is read-only legacy; migrate new writes to v3")]
    LegacyWriteForbidden,
}
