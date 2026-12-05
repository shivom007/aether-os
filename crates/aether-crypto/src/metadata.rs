//! Encrypted metadata envelopes and legacy thumbnail sealing (architecture §5.3).

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use aether_domain::VolumeId;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{CryptoError, KEY_LEN, NONCE_LEN, TAG_LEN};

/// Legacy v1 thumbnails are encrypted under the chunk key at this fixed index.
pub const THUMBNAIL_CHUNK_INDEX: u32 = 999_999;

fn meta_key(vmk: &[u8; KEY_LEN], kdf_salt: &[u8], volume_id: &VolumeId) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    let info = format!("aether:v3:meta:{volume_id}");
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    let hk = Hkdf::<Sha256>::new(Some(kdf_salt), vmk);
    hk.expand(info.as_bytes(), key.as_mut())
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(key)
}

/// Seal a v3 metadata envelope (folder name, file name, MIME type, media metadata).
///
/// Key: `HKDF-SHA256(ikm=VMK, salt=kdfSalt, info="aether:v3:meta:{vol}")`.
/// Output: `[12B random nonce || CT || 16B tag]`, AAD = the info string.
pub fn seal_metadata(
    vmk: &[u8; KEY_LEN],
    kdf_salt: &[u8],
    volume_id: &VolumeId,
    plaintext_json: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let key = meta_key(vmk, kdf_salt, volume_id)?;
    let info = format!("aether:v3:meta:{volume_id}");
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new(key.as_ref().into());
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: plaintext_json, aad: info.as_bytes() })
        .map_err(|_| CryptoError::Authentication)?;
    let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ct);
    Ok(blob)
}

/// Open a v3 metadata envelope produced by [`seal_metadata`].
pub fn open_metadata(
    vmk: &[u8; KEY_LEN],
    kdf_salt: &[u8],
    volume_id: &VolumeId,
    blob: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if blob.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::MalformedEnvelope("metadata envelope too short".into()));
    }
    let key = meta_key(vmk, kdf_salt, volume_id)?;
    let info = format!("aether:v3:meta:{volume_id}");
    let (nonce, ct) = blob.split_at(NONCE_LEN);
    let cipher = Aes256Gcm::new(key.as_ref().into());
    let plain = cipher
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: info.as_bytes() })
        .map_err(|_| CryptoError::Authentication)?;
    Ok(Zeroizing::new(plain))
}

/// Seal a legacy v1 thumbnail as `"ivB64:ctB64"` under chunk index 999999.
///
/// The chunk key is `HKDF-SHA256(ikm=VMK, salt=empty, info="aether:v1:{vol}:999999")`.
/// `ctB64` includes the 16-byte GCM tag.
pub fn seal_thumbnail_v1(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    jpeg_bytes: &[u8],
) -> Result<String, CryptoError> {
    let blob = crate::encrypt_chunk_v1(vmk, volume_id, THUMBNAIL_CHUNK_INDEX, jpeg_bytes)?;
    let (iv, ct) = blob.split_at(NONCE_LEN);
    Ok(format!("{}:{}", B64.encode(iv), B64.encode(ct)))
}

/// Open a legacy v1 thumbnail sealed by [`seal_thumbnail_v1`].
pub fn open_thumbnail_v1(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    sealed: &str,
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let (iv_b64, ct_b64) = sealed
        .split_once(':')
        .ok_or_else(|| CryptoError::MalformedEnvelope("thumbnail must be ivB64:ctB64".into()))?;
    let iv = B64.decode(iv_b64).map_err(|e| CryptoError::MalformedEnvelope(e.to_string()))?;
    let ct = B64.decode(ct_b64).map_err(|e| CryptoError::MalformedEnvelope(e.to_string()))?;
    if iv.len() != NONCE_LEN {
        return Err(CryptoError::MalformedEnvelope("thumbnail IV must be 12 bytes".into()));
    }
    let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
    blob.extend_from_slice(&iv);
    blob.extend_from_slice(&ct);
    crate::decrypt_chunk_v1(vmk, volume_id, THUMBNAIL_CHUNK_INDEX, &blob)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_roundtrip() {
        let vmk = [9u8; KEY_LEN];
        let salt = b"0123456789abcdef";
        let vol = VolumeId::new();
        let json = br#"{"name":"secret.txt","mime_type":"text/plain"}"#;
        let sealed = seal_metadata(&vmk, salt, &vol, json).unwrap();
        let opened = open_metadata(&vmk, salt, &vol, &sealed).unwrap();
        assert_eq!(opened.as_slice(), json);
    }

    #[test]
    fn metadata_wrong_volume_fails() {
        let vmk = [9u8; KEY_LEN];
        let salt = b"0123456789abcdef";
        let vol = VolumeId::new();
        let sealed = seal_metadata(&vmk, salt, &vol, b"{}").unwrap();
        assert!(open_metadata(&vmk, salt, &VolumeId::new(), &sealed).is_err());
    }

    #[test]
    fn thumbnail_v1_roundtrip() {
        let vmk = [9u8; KEY_LEN];
        let vol = VolumeId::new();
        let jpeg = b"\xff\xd8\xff\xe0fake-jpeg-bytes";
        let sealed = seal_thumbnail_v1(&vmk, &vol, jpeg).unwrap();
        assert!(sealed.contains(':'));
        let opened = open_thumbnail_v1(&vmk, &vol, &sealed).unwrap();
        assert_eq!(opened.as_slice(), jpeg);
    }
}
