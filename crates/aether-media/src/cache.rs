//! Bounded LRU encrypted local SSD read-ahead chunk cache (architecture §8.3).
//!
//! All cached chunk data on disk is authenticated and encrypted with a
//! per-session random 256-bit AES-GCM key held only in `Zeroizing<[u8; 32]>`
//! memory. Locking vaults or shutting down purges the cache directory.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use aether_domain::FileUuid;
use rand::{rngs::OsRng, RngCore};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::MediaError;

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// Default bounded encrypted SSD read-ahead cache cap (2 GiB).
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Cache lookup key identifying an exact `(file_uuid, version, chunk_index)` plaintext.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey {
    /// Owning file UUID.
    pub file_uuid: FileUuid,
    /// File version number.
    pub version: u32,
    /// Zero-based chunk index.
    pub chunk_index: u32,
}

impl CacheKey {
    fn aad(&self) -> String {
        format!("aether:cache:v1:{}:{}:{}", self.file_uuid, self.version, self.chunk_index)
    }

    fn file_name(&self) -> String {
        format!("{}_v{}_c{}.enc", self.file_uuid, self.version, self.chunk_index)
    }
}

struct CacheEntry {
    path: PathBuf,
    cipher_len: u64,
}

#[derive(Default)]
struct CacheIndex {
    entries: HashMap<CacheKey, CacheEntry>,
    lru: VecDeque<CacheKey>,
    total_bytes: u64,
}

impl CacheIndex {
    fn touch(&mut self, key: &CacheKey) {
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(*key);
    }

    fn remove(&mut self, key: &CacheKey) -> Option<CacheEntry> {
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            self.lru.remove(pos);
        }
        let entry = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.cipher_len);
        Some(entry)
    }
}

/// Snapshot counters for encrypted SSD cache diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Number of cached encrypted chunks currently tracked.
    pub entries: usize,
    /// Total ciphertext bytes currently held on disk.
    pub total_bytes: u64,
    /// Successful cache decryptions.
    pub hits: u64,
    /// Cache misses (absent or tampered/unreadable).
    pub misses: u64,
    /// Entries evicted due to LRU capacity enforcement.
    pub evictions: u64,
}

/// Bounded LRU local SSD read-ahead cache encrypted with an ephemeral session key.
pub struct EncryptedChunkCache {
    dir: PathBuf,
    ephemeral_dir: bool,
    max_bytes: u64,
    key: Zeroizing<[u8; 32]>,
    index: Mutex<CacheIndex>,
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
}

impl EncryptedChunkCache {
    /// Create or open a cache at `dir` capped at `max_bytes`.
    pub fn new(dir: PathBuf, max_bytes: u64) -> Result<Self, MediaError> {
        fs::create_dir_all(&dir)?;
        let mut raw_key = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(raw_key.as_mut());
        Ok(Self {
            dir,
            ephemeral_dir: false,
            max_bytes,
            key: raw_key,
            index: Mutex::new(CacheIndex::default()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        })
    }

    /// Create an ephemeral cache under the OS temporary directory (removed on drop).
    pub fn new_ephemeral(max_bytes: u64) -> Result<Self, MediaError> {
        let dir = std::env::temp_dir().join(format!("aether-media-cache-{}", Uuid::new_v4()));
        let mut cache = Self::new(dir, max_bytes)?;
        cache.ephemeral_dir = true;
        Ok(cache)
    }

    /// Cache directory path.
    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    /// Fetch and authenticate a cached chunk, updating LRU recency.
    ///
    /// Returns `Ok(None)` if absent or if ciphertext authentication fails (in
    /// which case the tampered entry is purged automatically).
    pub fn get(&self, key: CacheKey) -> Result<Option<Zeroizing<Vec<u8>>>, MediaError> {
        let path_opt = {
            let idx = self
                .index
                .lock()
                .map_err(|_| MediaError::Cache("cache index lock poisoned".into()))?;
            idx.entries.get(&key).map(|e| e.path.clone())
        };

        let Some(path) = path_opt else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        };

        let Ok(blob) = fs::read(&path) else {
            self.remove_stale(&key);
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        };

        if blob.len() < NONCE_LEN + TAG_LEN {
            self.remove_stale(&key);
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }

        let (nonce, ct) = blob.split_at(NONCE_LEN);
        let cipher = Aes256Gcm::new(self.key.as_ref().into());
        let aad = key.aad();
        let Ok(plain) = cipher.decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ct,
                aad: aad.as_bytes(),
            },
        ) else {
            // Tampered or corrupt entry: treat as cache miss and evict it.
            self.remove_stale(&key);
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        };

        if let Ok(mut idx) = self.index.lock() {
            if idx.entries.contains_key(&key) {
                idx.touch(&key);
            }
        }
        self.hits.fetch_add(1, Ordering::Relaxed);
        Ok(Some(Zeroizing::new(plain)))
    }

    /// Encrypt and insert a chunk into the SSD cache, evicting LRU items as needed.
    pub fn put(&self, key: CacheKey, plaintext: &[u8]) -> Result<(), MediaError> {
        let estimated = (NONCE_LEN + plaintext.len() + TAG_LEN) as u64;
        if self.max_bytes == 0 || estimated > self.max_bytes {
            return Ok(());
        }

        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        let cipher = Aes256Gcm::new(self.key.as_ref().into());
        let aad = key.aad();
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| MediaError::Cache("AES-GCM cache encryption failed".into()))?;

        let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ct);
        let cipher_len = blob.len() as u64;

        fs::create_dir_all(&self.dir)?;
        let final_path = self.dir.join(key.file_name());
        let tmp_path = self
            .dir
            .join(format!("{}.{}.tmp", key.file_name(), Uuid::new_v4()));
        fs::write(&tmp_path, &blob)?;
        fs::rename(&tmp_path, &final_path)?;

        let mut evicted_paths = Vec::new();
        {
            let mut idx = self
                .index
                .lock()
                .map_err(|_| MediaError::Cache("cache index lock poisoned".into()))?;

            if let Some(prev) = idx.remove(&key) {
                if prev.path != final_path {
                    evicted_paths.push(prev.path);
                }
            }

            while idx.total_bytes.saturating_add(cipher_len) > self.max_bytes {
                let Some(oldest) = idx.lru.pop_front() else {
                    break;
                };
                if let Some(entry) = idx.entries.remove(&oldest) {
                    idx.total_bytes = idx.total_bytes.saturating_sub(entry.cipher_len);
                    evicted_paths.push(entry.path);
                    self.evictions.fetch_add(1, Ordering::Relaxed);
                }
            }

            idx.total_bytes = idx.total_bytes.saturating_add(cipher_len);
            idx.entries.insert(
                key,
                CacheEntry {
                    path: final_path,
                    cipher_len,
                },
            );
            idx.lru.push_back(key);
        }

        for p in evicted_paths {
            let _ = fs::remove_file(p);
        }
        Ok(())
    }

    /// Evict every cached chunk belonging to `file_uuid`.
    pub fn evict_file(&self, file_uuid: FileUuid) {
        let mut to_remove = Vec::new();
        if let Ok(mut idx) = self.index.lock() {
            let keys: Vec<CacheKey> = idx
                .entries
                .keys()
                .copied()
                .filter(|k| k.file_uuid == file_uuid)
                .collect();
            for k in keys {
                if let Some(entry) = idx.remove(&k) {
                    to_remove.push(entry.path);
                }
            }
        }
        for p in to_remove {
            let _ = fs::remove_file(p);
        }
    }

    /// Remove every cached file on disk and clear the index (e.g., on vault lock).
    pub fn purge(&self) {
        let mut paths = Vec::new();
        if let Ok(mut idx) = self.index.lock() {
            for (_, entry) in idx.entries.drain() {
                paths.push(entry.path);
            }
            idx.lru.clear();
            idx.total_bytes = 0;
        }
        for p in paths {
            let _ = fs::remove_file(p);
        }
        if let Ok(read_dir) = fs::read_dir(&self.dir) {
            for item in read_dir.flatten() {
                let _ = fs::remove_file(item.path());
            }
        }
    }

    /// Current cache statistics snapshot.
    pub fn stats(&self) -> CacheStats {
        let (entries, total_bytes) = self
            .index
            .lock()
            .map(|idx| (idx.entries.len(), idx.total_bytes))
            .unwrap_or((0, 0));
        CacheStats {
            entries,
            total_bytes,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
        }
    }

    fn remove_stale(&self, key: &CacheKey) {
        let stale = if let Ok(mut idx) = self.index.lock() {
            idx.remove(key)
        } else {
            None
        };
        if let Some(entry) = stale {
            let _ = fs::remove_file(entry.path);
        }
    }
}

impl Drop for EncryptedChunkCache {
    fn drop(&mut self) {
        self.purge();
        if self.ephemeral_dir {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}
