//! Version-dispatched chunk encryption engines (architecture §5.2–5.3).
//!
//! Wire formats (all AES-256-GCM, 16-byte tag):
//!
//! | Version | Blob layout                              | Nonce source            | AAD |
//! |---------|------------------------------------------|-------------------------|-----|
//! | v1      | `[12B IV \|\| CT \|\| 16B tag]`          | random, prepended       | none |
//! | v2      | `[CT \|\| 16B tag]`                      | HKDF bytes `[32..44]`   | `aether:v2:{vol}:{chunk}:{total}` |
//! | v3      | `[CT \|\| 16B tag]`                      | HKDF bytes `[32..44]`   | `aether:v3:{vol}:{file}:{ver}:{chunk}:{total}:{plainSize}` |
//!
//! v3 additionally wraps a random per-file-version `FileDEK` under the VMK:
//! `wrapped_dek = [12B nonce || AES-GCM(VMK, FileDEK, aad="aether:v3:dek:{vol}:{file}:{ver}")]`.

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use aether_domain::{FileUuid, VolumeId};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{CryptoError, KEY_LEN, NONCE_LEN, TAG_LEN};

/// A 32-byte per-file-version Data Encryption Key, zeroized on drop.
pub type FileDek = Zeroizing<[u8; KEY_LEN]>;

/// Per-chunk identity used for key derivation and AAD binding.
#[derive(Debug, Clone)]
pub struct ChunkContext {
    /// Owning volume.
    pub volume_id: VolumeId,
    /// Stable file UUID (v3 scoping).
    pub file_uuid: FileUuid,
    /// File version number (v3 scoping).
    pub version: u32,
    /// Zero-based chunk index.
    pub chunk_index: u32,
    /// Total number of chunks in this file version.
    pub total_chunks: u32,
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn cipher_from_key(key: &[u8; KEY_LEN]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
}

/// HKDF-SHA256 -> 32-byte key + 12-byte nonce (44 bytes of output key material).
fn derive_key_and_nonce(
    ikm: &[u8],
    salt: &[u8],
    info: &str,
) -> Result<(Zeroizing<[u8; KEY_LEN]>, [u8; NONCE_LEN]), CryptoError> {
    let mut okm = Zeroizing::new([0u8; KEY_LEN + NONCE_LEN]);
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    hk.expand(info.as_bytes(), okm.as_mut())
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    key.copy_from_slice(&okm[..KEY_LEN]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&okm[KEY_LEN..]);
    Ok((key, nonce))
}

/// HKDF-SHA256 -> 32-byte key only.
fn derive_key(ikm: &[u8], salt: &[u8], info: &str) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    hk.expand(info.as_bytes(), key.as_mut())
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(key)
}

fn seal(
    key: &[u8; KEY_LEN],
    nonce: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if nonce.len() != NONCE_LEN {
        return Err(CryptoError::MalformedEnvelope("nonce must be 12 bytes".into()));
    }
    let cipher = cipher_from_key(key);
    cipher
        .encrypt(Nonce::from_slice(nonce), Payload { msg: plaintext, aad })
        .map_err(|_| CryptoError::Authentication)
}

fn open(
    key: &[u8; KEY_LEN],
    nonce: &[u8],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if nonce.len() != NONCE_LEN {
        return Err(CryptoError::MalformedEnvelope("nonce must be 12 bytes".into()));
    }
    if ciphertext_and_tag.len() < TAG_LEN {
        return Err(CryptoError::MalformedEnvelope(
            "ciphertext shorter than authentication tag".into(),
        ));
    }
    let cipher = cipher_from_key(key);
    let plaintext = cipher
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ciphertext_and_tag, aad })
        .map_err(|_| CryptoError::Authentication)?;
    Ok(Zeroizing::new(plaintext))
}

fn random_nonce() -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    nonce
}

// ---------------------------------------------------------------------------
// v1 (legacy)
// ---------------------------------------------------------------------------

/// Encrypt a chunk under the legacy v1 scheme.
///
/// Key: `HKDF-SHA256(ikm=VMK, salt=empty, info="aether:v1:{vol}:{chunk}")`.
/// Output: `[12B random IV || ciphertext || 16B tag]`. No AAD.
pub fn encrypt_chunk_v1(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    chunk_index: u32,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let info = format!("aether:v1:{volume_id}:{chunk_index}");
    let key = derive_key(vmk, &[], &info)?;
    let nonce = random_nonce();
    let ct = seal(&key, &nonce, b"", plaintext)?;
    let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ct);
    Ok(blob)
}

/// Decrypt a legacy v1 chunk blob (`[IV || CT || tag]`).
pub fn decrypt_chunk_v1(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    chunk_index: u32,
    blob: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if blob.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::MalformedEnvelope("v1 blob too short".into()));
    }
    let info = format!("aether:v1:{volume_id}:{chunk_index}");
    let key = derive_key(vmk, &[], &info)?;
    let (nonce, ct) = blob.split_at(NONCE_LEN);
    open(&key, nonce, b"", ct)
}

// ---------------------------------------------------------------------------
// v2 (legacy — deterministic nonce, READ-ONLY in production)
// ---------------------------------------------------------------------------

/// Encrypt a chunk under the legacy v2 scheme.
///
/// **Security warning:** the key and nonce are derived solely from
/// `(VMK, volume, chunk_index)`, so every file in the volume at the same chunk
/// index reuses the same `(key, nonce)` pair. This function exists for golden
/// test vectors and migration tooling only. The production engine refuses new
/// v2 writes via [`CryptoEngine`].
pub fn encrypt_chunk_v2(
    vmk: &[u8; KEY_LEN],
    kdf_salt: &[u8],
    volume_id: &VolumeId,
    chunk_index: u32,
    total_chunks: u32,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let info = format!("aether:v2:{volume_id}:{chunk_index}:key_and_nonce");
    let (key, nonce) = derive_key_and_nonce(vmk, kdf_salt, &info)?;
    let aad = format!("aether:v2:{volume_id}:{chunk_index}:{total_chunks}");
    seal(&key, &nonce, aad.as_bytes(), plaintext)
}

/// Decrypt a legacy v2 chunk blob (`[CT || tag]`).
pub fn decrypt_chunk_v2(
    vmk: &[u8; KEY_LEN],
    kdf_salt: &[u8],
    volume_id: &VolumeId,
    chunk_index: u32,
    total_chunks: u32,
    blob: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let info = format!("aether:v2:{volume_id}:{chunk_index}:key_and_nonce");
    let (key, nonce) = derive_key_and_nonce(vmk, kdf_salt, &info)?;
    let aad = format!("aether:v2:{volume_id}:{chunk_index}:{total_chunks}");
    open(&key, &nonce, aad.as_bytes(), blob)
}

// ---------------------------------------------------------------------------
// v3 (default)
// ---------------------------------------------------------------------------

/// Generate a fresh CSPRNG 32-byte `FileDEK` for a new file version.
pub fn generate_file_dek() -> FileDek {
    let mut dek = Zeroizing::new([0u8; KEY_LEN]);
    OsRng.fill_bytes(dek.as_mut());
    dek
}

/// Wrap a `FileDEK` under the VMK.
///
/// Output: `[12B random nonce || AES-GCM(VMK, FileDEK, aad)]` where
/// `aad = "aether:v3:dek:{vol}:{file}:{version}"`.
pub fn wrap_file_dek(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    file_uuid: FileUuid,
    version: u32,
    dek: &[u8; KEY_LEN],
) -> Result<Vec<u8>, CryptoError> {
    let aad = format!("aether:v3:dek:{volume_id}:{file_uuid}:{version}");
    let nonce = random_nonce();
    let ct = seal(vmk, &nonce, aad.as_bytes(), dek)?;
    let mut wrapped = Vec::with_capacity(NONCE_LEN + ct.len());
    wrapped.extend_from_slice(&nonce);
    wrapped.extend_from_slice(&ct);
    Ok(wrapped)
}

/// Unwrap a `FileDEK` previously produced by [`wrap_file_dek`].
pub fn unwrap_file_dek(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    file_uuid: FileUuid,
    version: u32,
    wrapped: &[u8],
) -> Result<FileDek, CryptoError> {
    if wrapped.len() != NONCE_LEN + KEY_LEN + TAG_LEN {
        return Err(CryptoError::MalformedEnvelope(format!(
            "wrapped DEK must be {} bytes, got {}",
            NONCE_LEN + KEY_LEN + TAG_LEN,
            wrapped.len()
        )));
    }
    let aad = format!("aether:v3:dek:{volume_id}:{file_uuid}:{version}");
    let (nonce, ct) = wrapped.split_at(NONCE_LEN);
    let mut dek = Zeroizing::new([0u8; KEY_LEN]);
    let plain = open(vmk, nonce, aad.as_bytes(), ct)?;
    dek.copy_from_slice(&plain);
    Ok(dek)
}

/// Encrypt a chunk under the v3 scheme.
///
/// Key+nonce: `HKDF-SHA256(ikm=FileDEK, salt=kdfSalt,
/// info="aether:v3:{vol}:{file}:{version}:{chunk}")` -> 44 bytes.
/// AAD binds `total_chunks` and `plain_size` to prevent truncation/splice attacks.
pub fn encrypt_chunk_v3(
    dek: &[u8; KEY_LEN],
    kdf_salt: &[u8],
    ctx: &ChunkContext,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let info = format!(
        "aether:v3:{}:{}:{}:{}",
        ctx.volume_id, ctx.file_uuid, ctx.version, ctx.chunk_index
    );
    let (key, nonce) = derive_key_and_nonce(dek, kdf_salt, &info)?;
    let aad = format!(
        "aether:v3:{}:{}:{}:{}:{}:{}",
        ctx.volume_id, ctx.file_uuid, ctx.version, ctx.chunk_index, ctx.total_chunks, plaintext.len()
    );
    seal(&key, &nonce, aad.as_bytes(), plaintext)
}

/// Decrypt a v3 chunk blob. `plain_size` must match the persisted chunk row;
/// a mismatch fails authentication (the AAD binds it).
pub fn decrypt_chunk_v3(
    dek: &[u8; KEY_LEN],
    kdf_salt: &[u8],
    ctx: &ChunkContext,
    plain_size: u64,
    blob: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let info = format!(
        "aether:v3:{}:{}:{}:{}",
        ctx.volume_id, ctx.file_uuid, ctx.version, ctx.chunk_index
    );
    let (key, nonce) = derive_key_and_nonce(dek, kdf_salt, &info)?;
    let aad = format!(
        "aether:v3:{}:{}:{}:{}:{}:{}",
        ctx.volume_id, ctx.file_uuid, ctx.version, ctx.chunk_index, ctx.total_chunks, plain_size
    );
    let plaintext = open(&key, &nonce, aad.as_bytes(), blob)?;
    // Defense in depth: the AAD already binds plain_size, but verify explicitly.
    if plaintext.len() as u64 != plain_size {
        return Err(CryptoError::MalformedEnvelope(format!(
            "decrypted size {} != expected plain_size {}",
            plaintext.len(),
            plain_size
        )));
    }
    Ok(plaintext)
}

// ---------------------------------------------------------------------------
// Version-dispatched engine
// ---------------------------------------------------------------------------

/// A version-dispatched encryption engine bound to one file version's key
/// material. The desktop engine constructs one per active file version and
/// dispatches on the persisted `crypto_version`.
///
/// * `V1`/`V2` hold the VMK (legacy volumes).
/// * `V3` holds the unwrapped `FileDEK`.
///
/// New writes through `V2` are rejected with [`CryptoError::LegacyWriteForbidden`].
pub enum CryptoEngine {
    /// Legacy v1 engine (VMK-derived chunk keys, random IV).
    V1 {
        /// Volume Master Key.
        vmk: Zeroizing<[u8; KEY_LEN]>,
    },
    /// Legacy v2 engine (deterministic key+nonce; read-only).
    V2 {
        /// Volume Master Key.
        vmk: Zeroizing<[u8; KEY_LEN]>,
        /// Volume KDF salt.
        kdf_salt: Vec<u8>,
    },
    /// Default v3 engine (per-file-version DEK).
    V3 {
        /// Unwrapped FileDEK.
        dek: FileDek,
        /// Volume KDF salt.
        kdf_salt: Vec<u8>,
    },
}

impl CryptoEngine {
    /// Encrypt a chunk, dispatching on the engine version.
    pub fn encrypt_chunk(&self, ctx: &ChunkContext, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        match self {
            Self::V1 { vmk } => encrypt_chunk_v1(vmk, &ctx.volume_id, ctx.chunk_index, plaintext),
            Self::V2 { .. } => Err(CryptoError::LegacyWriteForbidden),
            Self::V3 { dek, kdf_salt } => encrypt_chunk_v3(dek, kdf_salt, ctx, plaintext),
        }
    }

    /// Decrypt a chunk, dispatching on the engine version.
    ///
    /// `plain_size` is required for v3 (AAD binding); ignored for v1/v2.
    pub fn decrypt_chunk(
        &self,
        ctx: &ChunkContext,
        plain_size: u64,
        blob: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        match self {
            Self::V1 { vmk } => decrypt_chunk_v1(vmk, &ctx.volume_id, ctx.chunk_index, blob),
            Self::V2 { vmk, kdf_salt } => {
                decrypt_chunk_v2(vmk, kdf_salt, &ctx.volume_id, ctx.chunk_index, ctx.total_chunks, blob)
            }
            Self::V3 { dek, kdf_salt } => decrypt_chunk_v3(dek, kdf_salt, ctx, plain_size, blob),
        }
    }
}

impl std::fmt::Debug for CryptoEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::V1 { .. } => f.write_str("CryptoEngine::V1 { vmk: [REDACTED] }"),
            Self::V2 { .. } => f.write_str("CryptoEngine::V2 { vmk: [REDACTED], kdf_salt: [REDACTED] }"),
            Self::V3 { .. } => f.write_str("CryptoEngine::V3 { dek: [REDACTED], kdf_salt: [REDACTED] }"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ChunkContext {
        ChunkContext {
            volume_id: VolumeId::new(),
            file_uuid: FileUuid::new(),
            version: 1,
            chunk_index: 0,
            total_chunks: 4,
        }
    }

    #[test]
    fn v1_roundtrip() {
        let vmk = [42u8; KEY_LEN];
        let vol = VolumeId::new();
        let pt = b"hello aether v1";
        let blob = encrypt_chunk_v1(&vmk, &vol, 0, pt).unwrap();
        assert_eq!(blob.len(), NONCE_LEN + pt.len() + TAG_LEN);
        let out = decrypt_chunk_v1(&vmk, &vol, 0, &blob).unwrap();
        assert_eq!(out.as_slice(), pt);
    }

    #[test]
    fn v1_and_v2_support_legacy_default_volume_id() {
        let vmk = [42u8; KEY_LEN];
        let vol: VolumeId = "default".parse().unwrap();
        let salt = b"0123456789abcdef";

        let blob_v1 = encrypt_chunk_v1(&vmk, &vol, 3, b"legacy default v1").unwrap();
        let pt_v1 = decrypt_chunk_v1(&vmk, &vol, 3, &blob_v1).unwrap();
        assert_eq!(pt_v1.as_slice(), b"legacy default v1");

        let blob_v2 = encrypt_chunk_v2(&vmk, salt, &vol, 1, 2, b"legacy default v2").unwrap();
        let pt_v2 = decrypt_chunk_v2(&vmk, salt, &vol, 1, 2, &blob_v2).unwrap();
        assert_eq!(pt_v2.as_slice(), b"legacy default v2");
    }

    #[test]
    fn v2_roundtrip() {
        let vmk = [42u8; KEY_LEN];
        let salt = b"0123456789abcdef";
        let vol = VolumeId::new();
        let pt = b"hello aether v2";
        let blob = encrypt_chunk_v2(&vmk, salt, &vol, 0, 4, pt).unwrap();
        assert_eq!(blob.len(), pt.len() + TAG_LEN);
        let out = decrypt_chunk_v2(&vmk, salt, &vol, 0, 4, &blob).unwrap();
        assert_eq!(out.as_slice(), pt);
    }

    #[test]
    fn v3_roundtrip_and_dek_wrap() {
        let vmk = [42u8; KEY_LEN];
        let salt = b"0123456789abcdef";
        let c = ctx();
        let dek = generate_file_dek();
        let wrapped = wrap_file_dek(&vmk, &c.volume_id, c.file_uuid, c.version, &dek).unwrap();
        assert_eq!(wrapped.len(), NONCE_LEN + KEY_LEN + TAG_LEN);
        let unwrapped = unwrap_file_dek(&vmk, &c.volume_id, c.file_uuid, c.version, &wrapped).unwrap();
        assert_eq!(unwrapped.as_ref(), dek.as_ref());

        let pt = b"hello aether v3";
        let blob = encrypt_chunk_v3(&dek, salt, &c, pt).unwrap();
        let out = decrypt_chunk_v3(&dek, salt, &c, pt.len() as u64, &blob).unwrap();
        assert_eq!(out.as_slice(), pt);
    }

    #[test]
    fn v3_wrong_plain_size_fails() {
        let dek = generate_file_dek();
        let c = ctx();
        let pt = b"some data";
        let blob = encrypt_chunk_v3(&dek, b"salt", &c, pt).unwrap();
        // Wrong plain_size in AAD -> authentication failure.
        assert!(decrypt_chunk_v3(&dek, b"salt", &c, pt.len() as u64 + 1, &blob).is_err());
    }

    #[test]
    fn v3_wrong_file_uuid_fails() {
        let dek = generate_file_dek();
        let mut c = ctx();
        let pt = b"some data";
        let blob = encrypt_chunk_v3(&dek, b"salt", &c, pt).unwrap();
        c.file_uuid = FileUuid::new();
        assert!(decrypt_chunk_v3(&dek, b"salt", &c, pt.len() as u64, &blob).is_err());
    }

    #[test]
    fn v3_tampered_ciphertext_fails() {
        let dek = generate_file_dek();
        let c = ctx();
        let blob = encrypt_chunk_v3(&dek, b"salt", &c, b"data").unwrap();
        let mut tampered = blob.clone();
        tampered[0] ^= 0x01;
        assert!(decrypt_chunk_v3(&dek, b"salt", &c, 4, &tampered).is_err());
    }

    #[test]
    fn engine_dispatch_v3() {
        let dek = generate_file_dek();
        let engine = CryptoEngine::V3 { dek, kdf_salt: b"salt".to_vec() };
        let c = ctx();
        let blob = engine.encrypt_chunk(&c, b"dispatch").unwrap();
        let out = engine.decrypt_chunk(&c, 8, &blob).unwrap();
        assert_eq!(out.as_slice(), b"dispatch");
    }

    #[test]
    fn engine_v2_write_forbidden() {
        let engine = CryptoEngine::V2 { vmk: Zeroizing::new([1u8; KEY_LEN]), kdf_salt: vec![0; 16] };
        assert!(matches!(
            engine.encrypt_chunk(&ctx(), b"x"),
            Err(CryptoError::LegacyWriteForbidden)
        ));
    }

    #[test]
    fn debug_is_redacted() {
        let engine = CryptoEngine::V3 {
            dek: generate_file_dek(),
            kdf_salt: b"TOPSECRET_SALT_9f8e7d".to_vec(),
        };
        let dbg = format!("{engine:?}");
        assert!(dbg.contains("[REDACTED]"));
        // The actual salt value must not leak (the field name may contain "salt").
        assert!(!dbg.contains("TOPSECRET"));
    }
}
