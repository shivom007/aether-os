//! Argon2id master-key derivation and fingerprinting (architecture §5.1–5.2).

use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::CryptoError;

/// A 32-byte Volume Master Key, zeroized on drop.
pub type MasterKey = Zeroizing<[u8; crate::KEY_LEN]>;

/// Argon2id parameters. Defaults match the legacy JS/WASM baseline exactly:
/// `m = 65536 KiB (64 MiB), t = 3, p = 4`, Argon2id v0x13, 32-byte output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    /// Memory cost in KiB.
    pub memory_kib: u32,
    /// Time cost (iterations).
    pub iterations: u32,
    /// Parallelism (lanes).
    pub parallelism: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            memory_kib: 65_536,
            iterations: 3,
            parallelism: 4,
        }
    }
}

impl KdfParams {
    /// Build an `argon2::Params` from these settings.
    pub fn to_argon2_params(self) -> Result<Params, CryptoError> {
        Params::new(self.memory_kib, self.iterations, self.parallelism, Some(crate::KEY_LEN))
            .map_err(|e| CryptoError::Kdf(e.to_string()))
    }
}

/// Derive the Volume Master Key from a passphrase and salt.
///
/// This is deliberately expensive (64 MiB, 3 passes). Callers must run it on the
/// dedicated compute pool, never on the UI or Tokio I/O threads.
pub fn derive_master_key(
    passphrase: &[u8],
    salt: &[u8],
    params: KdfParams,
) -> Result<MasterKey, CryptoError> {
    let argon2 = Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        params.to_argon2_params()?,
    );
    let mut key = Zeroizing::new([0u8; crate::KEY_LEN]);
    argon2
        .hash_password_into(passphrase, salt, key.as_mut())
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(key)
}

/// Base64(SHA-256(VMK)) — stored on the volume row to detect wrong passphrases
/// without revealing key material (architecture §5.1).
pub fn master_key_fingerprint(vmk: &[u8; crate::KEY_LEN]) -> String {
    let digest = Sha256::digest(vmk);
    B64.encode(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Small parameters for fast unit tests only; production uses the defaults.
    fn test_params() -> KdfParams {
        KdfParams { memory_kib: 8 * 1024, iterations: 1, parallelism: 1 }
    }

    #[test]
    fn deterministic_for_same_inputs() {
        let a = derive_master_key(b"correct horse", b"0123456789abcdef", test_params()).unwrap();
        let b = derive_master_key(b"correct horse", b"0123456789abcdef", test_params()).unwrap();
        assert_eq!(a.as_ref(), b.as_ref());
    }

    #[test]
    fn different_salt_changes_key() {
        let a = derive_master_key(b"pw", b"0123456789abcdef", test_params()).unwrap();
        let b = derive_master_key(b"pw", b"fedcba9876543210", test_params()).unwrap();
        assert_ne!(a.as_ref(), b.as_ref());
    }

    #[test]
    fn fingerprint_is_stable_base64() {
        let key = [7u8; 32];
        let fp = master_key_fingerprint(&key);
        assert_eq!(fp, master_key_fingerprint(&key));
        assert_eq!(B64.decode(&fp).unwrap().len(), 32);
    }
}
