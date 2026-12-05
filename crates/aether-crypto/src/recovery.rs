//! Zero-knowledge Vault Recovery Kits and VMK-bound offline-pin encryption.

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use aether_domain::{FileUuid, VolumeId};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{CryptoError, MasterKey, KEY_LEN, NONCE_LEN, TAG_LEN};

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const RECOVERY_SALT_LEN: usize = 16;

/// Newly generated recovery kit secret + database-storable wrapped VMK envelope.
#[derive(Debug)]
pub struct GeneratedRecoveryKit {
    /// Human-readable formatted recovery key (`AETH-XXXX-...`). Never stored in the database.
    pub recovery_key: Zeroizing<String>,
    /// AES-256-GCM wrapped Volume Master Key (`[12B nonce || CT || 16B tag]`).
    pub wrapped_vmk: Vec<u8>,
    /// 16-byte random salt bound to the HKDF recovery wrapping key.
    pub salt: Vec<u8>,
}

fn encode_base32_nopad(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 8).div_ceil(5));
    let mut buffer: u32 = 0;
    let mut bits_left: u32 = 0;
    for &b in input {
        buffer = (buffer << 8) | u32::from(b);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            let idx = ((buffer >> bits_left) & 0x1F) as usize;
            out.push(char::from(BASE32_ALPHABET[idx]));
        }
    }
    if bits_left > 0 {
        let idx = ((buffer << (5 - bits_left)) & 0x1F) as usize;
        out.push(char::from(BASE32_ALPHABET[idx]));
    }
    out
}

fn decode_base32_nopad(raw: &str) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let normalized: String = raw
        .trim()
        .strip_prefix("AETH-")
        .or_else(|| raw.trim().strip_prefix("aeth-"))
        .unwrap_or(raw.trim())
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '\t' | '\r' | '\n'))
        .map(|c| c.to_ascii_uppercase())
        .collect();

    let mut out = Zeroizing::new(Vec::with_capacity((normalized.len() * 5) / 8));
    let mut buffer: u32 = 0;
    let mut bits_left: u32 = 0;
    for ch in normalized.bytes() {
        let val = match ch {
            b'A'..=b'Z' => u32::from(ch - b'A'),
            b'2'..=b'7' => u32::from(ch - b'2' + 26),
            _ => {
                return Err(CryptoError::MalformedEnvelope(
                    "invalid character in recovery key".into(),
                ))
            }
        };
        buffer = (buffer << 5) | val;
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn derive_recovery_wrap_key(
    secret: &[u8; KEY_LEN],
    salt: &[u8],
) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    let hk = Hkdf::<Sha256>::new(Some(salt), secret);
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    hk.expand(b"aether:recovery:wrap:v1", key.as_mut())
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(key)
}

/// Format raw key characters into `AETH-XXXX-XXXX-...` blocks of 4.
fn format_recovery_key(raw_b32: &str) -> Zeroizing<String> {
    let mut s = String::with_capacity(5 + raw_b32.len() + raw_b32.len() / 4);
    s.push_str("AETH");
    for (idx, ch) in raw_b32.chars().enumerate() {
        if idx % 4 == 0 {
            s.push('-');
        }
        s.push(ch);
    }
    Zeroizing::new(s)
}

/// Generate a fresh single-secret printable Vault Recovery Kit wrapping `vmk`.
pub fn generate_recovery_kit(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
) -> Result<GeneratedRecoveryKit, CryptoError> {
    let mut secret = Zeroizing::new([0u8; KEY_LEN]);
    OsRng.fill_bytes(secret.as_mut());
    let mut salt = vec![0u8; RECOVERY_SALT_LEN];
    OsRng.fill_bytes(&mut salt);

    let wrap_key = derive_recovery_wrap_key(&secret, &salt)?;
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let aad = format!("aether:recovery:v1:{volume_id}");
    let cipher = Aes256Gcm::new(wrap_key.as_ref().into());
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: vmk.as_slice(),
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::Authentication)?;

    let mut wrapped_vmk = Vec::with_capacity(NONCE_LEN + ct.len());
    wrapped_vmk.extend_from_slice(&nonce);
    wrapped_vmk.extend_from_slice(&ct);

    let raw_b32 = Zeroizing::new(encode_base32_nopad(secret.as_ref()));
    Ok(GeneratedRecoveryKit {
        recovery_key: format_recovery_key(&raw_b32),
        wrapped_vmk,
        salt,
    })
}

/// Recover the original `VMK` using a user-supplied recovery key string.
pub fn unwrap_recovery_kit(
    recovery_key: &str,
    volume_id: &VolumeId,
    salt: &[u8],
    wrapped_vmk: &[u8],
) -> Result<MasterKey, CryptoError> {
    if wrapped_vmk.len() != NONCE_LEN + KEY_LEN + TAG_LEN {
        return Err(CryptoError::MalformedEnvelope(
            "invalid recovery kit ciphertext length".into(),
        ));
    }
    let decoded = decode_base32_nopad(recovery_key)?;
    let secret: [u8; KEY_LEN] = decoded.as_slice().try_into().map_err(|_| {
        CryptoError::MalformedEnvelope("recovery key must decode to 32 bytes".into())
    })?;
    let wrap_key = derive_recovery_wrap_key(&secret, salt)?;
    let (nonce, ct) = wrapped_vmk.split_at(NONCE_LEN);
    let aad = format!("aether:recovery:v1:{volume_id}");
    let cipher = Aes256Gcm::new(wrap_key.as_ref().into());
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| CryptoError::Authentication)?,
    );
    let mut vmk = Zeroizing::new([0u8; KEY_LEN]);
    vmk.copy_from_slice(&plain);
    Ok(vmk)
}

/// Derive a persistent offline-pin chunk key bound to `(VMK, volume_id)`.
///
/// Offline-pinned chunks sealed under this key cannot be read while the vault is locked.
pub fn derive_offline_pin_key(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
) -> Result<MasterKey, CryptoError> {
    let hk = Hkdf::<Sha256>::new(None, vmk);
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    let info = format!("aether:offline-pin:v1:{volume_id}");
    hk.expand(info.as_bytes(), out.as_mut())
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(out)
}

/// Encrypt a pinned chunk payload under the vault's offline-pin key (`[12B nonce || CT || 16B tag]`).
pub fn seal_offline_pin_chunk(
    pin_key: &[u8; KEY_LEN],
    file_uuid: FileUuid,
    version: u32,
    chunk_index: u32,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let aad = format!("aether:pin:v1:{file_uuid}:{version}:{chunk_index}");
    let cipher = Aes256Gcm::new(pin_key.into());
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::Authentication)?;
    let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ct);
    Ok(blob)
}

/// Decrypt an offline-pinned chunk payload sealed with [`seal_offline_pin_chunk`].
pub fn open_offline_pin_chunk(
    pin_key: &[u8; KEY_LEN],
    file_uuid: FileUuid,
    version: u32,
    chunk_index: u32,
    blob: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if blob.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::MalformedEnvelope(
            "offline pin blob shorter than authentication tag".into(),
        ));
    }
    let (nonce, ct) = blob.split_at(NONCE_LEN);
    let aad = format!("aether:pin:v1:{file_uuid}:{version}:{chunk_index}");
    let cipher = Aes256Gcm::new(pin_key.into());
    let plain = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ct,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::Authentication)?;
    Ok(Zeroizing::new(plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_kit_roundtrip_and_tamper_rejection() {
        let vol = VolumeId::new();
        let vmk = [0x42u8; KEY_LEN];
        let kit = generate_recovery_kit(&vmk, &vol).unwrap();
        assert!(kit.recovery_key.starts_with("AETH-"));

        let unwrapped = unwrap_recovery_kit(
            &kit.recovery_key.to_lowercase(),
            &vol,
            &kit.salt,
            &kit.wrapped_vmk,
        )
        .unwrap();
        assert_eq!(unwrapped.as_ref(), &vmk);

        let wrong_vol = VolumeId::new();
        assert!(unwrap_recovery_kit(&kit.recovery_key, &wrong_vol, &kit.salt, &kit.wrapped_vmk).is_err());

        let mut tampered = kit.wrapped_vmk.clone();
        tampered[15] ^= 0xFF;
        assert!(unwrap_recovery_kit(&kit.recovery_key, &vol, &kit.salt, &tampered).is_err());
    }

    #[test]
    fn offline_pin_chunk_roundtrip() {
        let vol = VolumeId::new();
        let file = FileUuid::new();
        let pin_key = derive_offline_pin_key(&[0x19u8; KEY_LEN], &vol).unwrap();
        let sealed = seal_offline_pin_chunk(&pin_key, file, 1, 0, b"pinned plaintext bytes").unwrap();
        let opened = open_offline_pin_chunk(&pin_key, file, 1, 0, &sealed).unwrap();
        assert_eq!(opened.as_slice(), b"pinned plaintext bytes");
        assert!(open_offline_pin_chunk(&pin_key, file, 1, 1, &sealed).is_err());
    }
}
