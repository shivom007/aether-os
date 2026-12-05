//! # aether-erasure
//!
//! Reed-Solomon erasure coding with **two wire-incompatible codecs** kept behind
//! one enum so legacy volumes remain readable (architecture §6.1):
//!
//! * [`RsCodec::VandermondeLegacy`] — `reed-solomon-erasure` 6.x, GF(2^8)
//!   Vandermonde matrices. Used to decode chunks produced by the original
//!   `packages/wasm-erasure`. Decode-only for new data.
//! * [`RsCodec::LeopardSimd`] — `reed-solomon-simd` 3.x, Leopard/FFT with runtime
//!   AVX2/AVX-512/NEON detection. Active default for all new chunks.
//!
//! The codec tag is persisted per chunk (`chunks.rs_codec`) and must travel with
//! the data: the two codecs produce different parity for the same input.
//!
//! ## Framing
//!
//! Ciphertext is split into `K` equal data shards of `shard_len` bytes, zero
//! padding the tail. `cipher_size` (persisted on the chunk row) records the exact
//! pre-padding length so reconstruction truncates correctly. Leopard shards are
//! rounded up to a 64-byte multiple (the crate requires even sizes; 64 keeps SIMD
//! lanes aligned). Legacy Vandermonde shards use the exact ceiling length.
//!
//! Enterprise `1+0` is a passthrough: one shard, no parity, no RS math.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod codec;
mod hedging;
mod integrity;

pub use codec::{encode, reconstruct, EncodedChunk};
pub use hedging::{hedge_margin, HedgeDecision, HedgeState};
pub use integrity::{shard_digest, verify_shard, IntegrityError};

use aether_domain::RsCodec;

/// Errors produced by erasure coding operations.
#[derive(Debug, thiserror::Error)]
pub enum ErasureError {
    /// `K`/`M` combination is invalid.
    #[error("invalid shard profile: K={k}, M={m} ({reason})")]
    InvalidProfile {
        /// Data shard count.
        k: usize,
        /// Parity shard count.
        m: usize,
        /// Explanation.
        reason: &'static str,
    },
    /// Fewer than `K` shards were available for reconstruction.
    #[error("insufficient shards: need {needed}, have {have}")]
    InsufficientShards {
        /// Required data shard count.
        needed: usize,
        /// Available shard count.
        have: usize,
    },
    /// A shard index was out of range or duplicated.
    #[error("invalid shard index {index} for K={k}, M={m}")]
    InvalidShardIndex {
        /// Offending index.
        index: usize,
        /// Data shard count.
        k: usize,
        /// Parity shard count.
        m: usize,
    },
    /// Shards had inconsistent lengths.
    #[error("inconsistent shard length: expected {expected}, got {got} at index {index}")]
    InconsistentShardLength {
        /// Expected length.
        expected: usize,
        /// Actual length.
        got: usize,
        /// Shard index.
        index: usize,
    },
    /// The underlying legacy codec failed.
    #[error("legacy Reed-Solomon error: {0}")]
    LegacyCodec(String),
    /// The underlying SIMD codec failed.
    #[error("SIMD Reed-Solomon error: {0}")]
    SimdCodec(String),
}

/// Validate a `K+M` profile.
///
/// * `K >= 1`.
/// * `M == 0` requires `K == 1` (Enterprise passthrough).
/// * `K + M <= 256` for the legacy Vandermonde GF(2^8) field; Leopard supports
///   far more, but we cap at the legacy limit for uniform metadata semantics.
pub fn validate_profile(codec: RsCodec, k: usize, m: usize) -> Result<(), ErasureError> {
    if k == 0 {
        return Err(ErasureError::InvalidProfile { k, m, reason: "K must be >= 1" });
    }
    if m == 0 && k != 1 {
        return Err(ErasureError::InvalidProfile { k, m, reason: "M=0 requires K=1 (Enterprise 1+0)" });
    }
    let max_total = match codec {
        RsCodec::VandermondeLegacy => 256,
        RsCodec::LeopardSimd => 65_536,
    };
    if k + m > max_total {
        return Err(ErasureError::InvalidProfile { k, m, reason: "K+M exceeds codec field limit" });
    }
    Ok(())
}
