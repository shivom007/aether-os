//! BLAKE3 per-shard integrity framing (architecture §6.1).
//!
//! Each v3 shard carries a 32-byte BLAKE3 digest (`shards.blake3_hash`). On
//! download, a shard failing verification is rejected **before** Reed-Solomon
//! reconstruction so silent cloud corruption cannot poison reconstructed
//! plaintext, and a self-healing repair job is enqueued.

/// Errors from shard integrity verification.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IntegrityError {
    /// The digest did not match the shard bytes.
    #[error("shard digest mismatch: expected {expected}, got {actual}")]
    DigestMismatch {
        /// Hex-encoded expected digest.
        expected: String,
        /// Hex-encoded actual digest.
        actual: String,
    },
}

/// Compute the 32-byte BLAKE3 digest of a shard.
pub fn shard_digest(shard: &[u8]) -> [u8; 32] {
    *blake3::hash(shard).as_bytes()
}

/// Verify a shard against its expected digest.
///
/// Returns `Ok(())` on match, or [`IntegrityError::DigestMismatch`] with hex
/// digests for logging. Callers should mark the shard `corrupted` and enqueue a
/// `scrub_chunk` repair job on mismatch.
pub fn verify_shard(shard: &[u8], expected: &[u8; 32]) -> Result<(), IntegrityError> {
    let actual = shard_digest(shard);
    if &actual == expected {
        Ok(())
    } else {
        Err(IntegrityError::DigestMismatch {
            expected: hex(expected),
            actual: hex(&actual),
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_roundtrip() {
        let shard = b"some shard bytes";
        let digest = shard_digest(shard);
        assert!(verify_shard(shard, &digest).is_ok());
    }

    #[test]
    fn corruption_detected() {
        let shard = b"some shard bytes";
        let digest = shard_digest(shard);
        let mut corrupted = shard.to_vec();
        corrupted[0] ^= 0xFF;
        assert!(matches!(
            verify_shard(&corrupted, &digest),
            Err(IntegrityError::DigestMismatch { .. })
        ));
    }

    #[test]
    fn digest_is_32_bytes() {
        assert_eq!(shard_digest(b"x").len(), 32);
    }
}
