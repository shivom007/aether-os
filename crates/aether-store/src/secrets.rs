//! Local wrapping key storage (OS Keychain / in-memory) and AEAD sealing for
//! persisted provider configurations (architecture §5.4 & §9.1).

use std::collections::HashMap;
use std::sync::RwLock;

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
#[cfg(not(target_os = "android"))]
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rand::{rngs::OsRng, RngCore};
use zeroize::Zeroizing;

use crate::StoreError;

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const PROVIDER_CONFIG_AAD: &[u8] = b"aether:local:provider_config";

/// Source of the 32-byte local wrapping key and optional cached volume master keys.
pub trait LocalSecretStore: Send + Sync {
    /// Load the existing 32-byte wrapping key or generate and persist a fresh one.
    fn get_or_create_wrapping_key(&self) -> Result<Zeroizing<[u8; 32]>, StoreError>;

    /// Persist a Volume Master Key in the OS keychain for quick unlock.
    fn store_volume_key(&self, volume_id: &str, key: &[u8; 32]) -> Result<(), StoreError>;

    /// Load a previously cached Volume Master Key, if present.
    fn load_volume_key(&self, volume_id: &str) -> Result<Option<Zeroizing<[u8; 32]>>, StoreError>;

    /// Remove a cached Volume Master Key from the OS keychain.
    fn delete_volume_key(&self, volume_id: &str) -> Result<(), StoreError>;
}

/// Deterministic/ephemeral in-memory wrapping key store for tests and headless CI.
pub struct MemorySecretStore {
    key: Zeroizing<[u8; 32]>,
    volume_keys: RwLock<HashMap<String, Zeroizing<[u8; 32]>>>,
}

impl MemorySecretStore {
    /// Generate a fresh random 32-byte key held only in memory.
    pub fn random() -> Self {
        let mut key = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(key.as_mut());
        Self {
            key,
            volume_keys: RwLock::new(HashMap::new()),
        }
    }

    /// Construct from a fixed 32-byte key (useful for repeatable tests).
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self {
            key: Zeroizing::new(bytes),
            volume_keys: RwLock::new(HashMap::new()),
        }
    }
}

impl LocalSecretStore for MemorySecretStore {
    fn get_or_create_wrapping_key(&self) -> Result<Zeroizing<[u8; 32]>, StoreError> {
        Ok(self.key.clone())
    }

    fn store_volume_key(&self, volume_id: &str, key: &[u8; 32]) -> Result<(), StoreError> {
        let mut guard = self
            .volume_keys
            .write()
            .map_err(|_| StoreError::Keyring("volume key lock poisoned".into()))?;
        guard.insert(volume_id.to_owned(), Zeroizing::new(*key));
        Ok(())
    }

    fn load_volume_key(&self, volume_id: &str) -> Result<Option<Zeroizing<[u8; 32]>>, StoreError> {
        let guard = self
            .volume_keys
            .read()
            .map_err(|_| StoreError::Keyring("volume key lock poisoned".into()))?;
        Ok(guard.get(volume_id).cloned())
    }

    fn delete_volume_key(&self, volume_id: &str) -> Result<(), StoreError> {
        let mut guard = self
            .volume_keys
            .write()
            .map_err(|_| StoreError::Keyring("volume key lock poisoned".into()))?;
        guard.remove(volume_id);
        Ok(())
    }
}

/// OS Keychain / Credential Manager / Secret Service wrapping key store.
#[cfg(not(target_os = "android"))]
pub struct OsKeyringStore {
    service: String,
    account: String,
}

#[cfg(not(target_os = "android"))]
impl OsKeyringStore {
    /// Default Aether-OS keyring entry (`service = "aether-os"`, `account = "local-wrapping-key"`).
    pub fn new() -> Self {
        Self {
            service: "aether-os".to_owned(),
            account: "local-wrapping-key".to_owned(),
        }
    }

    /// Custom keyring service/account names (e.g. per-profile isolation).
    pub fn with_entry(service: impl Into<String>, account: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            account: account.into(),
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Default for OsKeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(target_os = "android"))]
impl LocalSecretStore for OsKeyringStore {
    fn get_or_create_wrapping_key(&self) -> Result<Zeroizing<[u8; 32]>, StoreError> {
        let entry = keyring::Entry::new(&self.service, &self.account)
            .map_err(|e| StoreError::Keyring(e.to_string()))?;

        match entry.get_password() {
            Ok(encoded) => {
                let raw = Zeroizing::new(
                    B64.decode(encoded.trim())
                        .map_err(|e| StoreError::Keyring(format!("invalid base64 key: {e}")))?,
                );
                if raw.len() != 32 {
                    return Err(StoreError::Keyring(format!(
                        "expected 32-byte wrapping key, got {}",
                        raw.len()
                    )));
                }
                let mut key = Zeroizing::new([0u8; 32]);
                key.copy_from_slice(&raw);
                Ok(key)
            }
            Err(keyring::Error::NoEntry) => {
                let mut key = Zeroizing::new([0u8; 32]);
                OsRng.fill_bytes(key.as_mut());
                let encoded = Zeroizing::new(B64.encode(key.as_ref()));
                entry
                    .set_password(&encoded)
                    .map_err(|e| StoreError::Keyring(e.to_string()))?;
                Ok(key)
            }
            Err(e) => Err(StoreError::Keyring(e.to_string())),
        }
    }

    fn store_volume_key(&self, volume_id: &str, key: &[u8; 32]) -> Result<(), StoreError> {
        let account = format!("volume-key-{volume_id}");
        let entry = keyring::Entry::new(&self.service, &account)
            .map_err(|e| StoreError::Keyring(e.to_string()))?;
        let encoded = Zeroizing::new(B64.encode(key));
        entry
            .set_password(&encoded)
            .map_err(|e| StoreError::Keyring(e.to_string()))
    }

    fn load_volume_key(&self, volume_id: &str) -> Result<Option<Zeroizing<[u8; 32]>>, StoreError> {
        let account = format!("volume-key-{volume_id}");
        let entry = keyring::Entry::new(&self.service, &account)
            .map_err(|e| StoreError::Keyring(e.to_string()))?;
        match entry.get_password() {
            Ok(encoded) => {
                let raw = Zeroizing::new(
                    B64.decode(encoded.trim())
                        .map_err(|e| StoreError::Keyring(format!("invalid base64 key: {e}")))?,
                );
                if raw.len() != 32 {
                    return Err(StoreError::Keyring(format!(
                        "expected 32-byte volume key, got {}",
                        raw.len()
                    )));
                }
                let mut key = Zeroizing::new([0u8; 32]);
                key.copy_from_slice(&raw);
                Ok(Some(key))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(StoreError::Keyring(e.to_string())),
        }
    }

    fn delete_volume_key(&self, volume_id: &str) -> Result<(), StoreError> {
        let account = format!("volume-key-{volume_id}");
        let entry = keyring::Entry::new(&self.service, &account)
            .map_err(|e| StoreError::Keyring(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(StoreError::Keyring(e.to_string())),
        }
    }
}

/// Encrypt a provider configuration JSON payload under the local wrapping key.
///
/// Format: `[12B random nonce || AES-256-GCM(key, plaintext, aad)]`.
pub fn seal_provider_config(
    wrapping_key: &[u8; 32],
    plaintext_json: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new(wrapping_key.into());
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext_json,
                aad: PROVIDER_CONFIG_AAD,
            },
        )
        .map_err(|_| StoreError::Crypto("failed to encrypt provider config".into()))?;
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Decrypt a provider configuration previously sealed by [`seal_provider_config`].
pub fn open_provider_config(
    wrapping_key: &[u8; 32],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(StoreError::Crypto("encrypted provider config too short".into()));
    }
    let (nonce, ct) = sealed.split_at(NONCE_LEN);
    let cipher = Aes256Gcm::new(wrapping_key.into());
    let plain = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ct,
                aad: PROVIDER_CONFIG_AAD,
            },
        )
        .map_err(|_| StoreError::Crypto("provider config authentication failed".into()))?;
    Ok(Zeroizing::new(plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secret_store_volume_key_roundtrip() {
        let store = MemorySecretStore::random();
        assert!(store.load_volume_key("vol-1").unwrap().is_none());
        let key = [0xABu8; 32];
        store.store_volume_key("vol-1", &key).unwrap();
        let loaded = store.load_volume_key("vol-1").unwrap().unwrap();
        assert_eq!(loaded.as_ref(), &key);
        store.delete_volume_key("vol-1").unwrap();
        assert!(store.load_volume_key("vol-1").unwrap().is_none());
    }
}
