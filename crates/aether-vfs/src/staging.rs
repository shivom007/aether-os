//! Encrypted local write-back staging for virtual filesystem writes (architecture §8.4).
//!
//! Plaintext data written through mounted VFS handles is encrypted immediately with
//! a per-session random 256-bit `AES-256-GCM` key in a temporary `.stage` file
//! so plaintext bytes never sit unencrypted on local disk.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use rand::{rngs::OsRng, RngCore};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::VfsError;

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// Opaque staging handle identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StagingId(pub Uuid);

impl StagingId {
    /// Allocate a new random staging identifier.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for StagingId {
    fn default() -> Self {
        Self::new()
    }
}

/// Encrypted local staging directory (per-session key, owner-only ACLs, purged on drop or unmount).
struct ChunkStreamState {
    target_chunk_size: usize,
    pending: Zeroizing<Vec<u8>>,
    next_chunk_index: u32,
    total_bytes: u64,
}

/// Encrypted local staging directory (per-session key, purged on drop or unmount).
pub struct EncryptedWriteStaging {
    dir: PathBuf,
    ephemeral_dir: bool,
    key: Zeroizing<[u8; 32]>,
    handles: Mutex<HashMap<StagingId, PathBuf>>,
    chunk_handles: Mutex<HashMap<StagingId, HashMap<u32, PathBuf>>>,
    chunk_streams: Mutex<HashMap<StagingId, ChunkStreamState>>,
}

impl EncryptedWriteStaging {
    /// Create or open an encrypted write-back staging directory at `dir`.
    pub fn new(dir: PathBuf) -> Result<Self, VfsError> {
        fs::create_dir_all(&dir)?;
        let _ = aether_crypto::restrict_path_owner_only(&dir);
        let mut raw_key = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(raw_key.as_mut());
        Ok(Self {
            dir,
            ephemeral_dir: false,
            key: raw_key,
            handles: Mutex::new(HashMap::new()),
            chunk_handles: Mutex::new(HashMap::new()),
            chunk_streams: Mutex::new(HashMap::new()),
        })
    }

    /// Create an ephemeral staging directory under the OS temp folder (removed on drop).
    pub fn new_ephemeral() -> Result<Self, VfsError> {
        let dir = std::env::temp_dir().join(format!("aether-vfs-staging-{}", Uuid::new_v4()));
        let mut staging = Self::new(dir)?;
        staging.ephemeral_dir = true;
        Ok(staging)
    }

    /// Staging directory path.
    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    /// Seal and replace the entire staged buffer for `id`.
    pub fn write_all(&self, id: StagingId, plaintext: &[u8]) -> Result<(), VfsError> {
        let aad = format!("aether:vfs:stage:{}", id.0);
        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        let cipher = Aes256Gcm::new(self.key.as_ref().into());
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| VfsError::Staging("AES-GCM staging encryption failed".into()))?;

        let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ct);

        fs::create_dir_all(&self.dir)?;
        let _ = aether_crypto::restrict_path_owner_only(&self.dir);
        let final_path = self.dir.join(format!("{}.stage", id.0));
        let tmp_path = self
            .dir
            .join(format!("{}.{}.tmp", id.0, Uuid::new_v4()));
        fs::write(&tmp_path, &blob)?;
        let _ = aether_crypto::restrict_path_owner_only(&tmp_path);
        fs::rename(&tmp_path, &final_path)?;

        let mut guard = self
            .handles
            .lock()
            .map_err(|_| VfsError::Staging("staging lock poisoned".into()))?;
        guard.insert(id, final_path);
        Ok(())
    }

    fn write_sealed_chunk_file(
        &self,
        id: StagingId,
        chunk_index: u32,
        plaintext: &[u8],
    ) -> Result<(), VfsError> {
        let aad = format!("aether:vfs:stage:{}:chunk:{chunk_index}", id.0);
        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        let cipher = Aes256Gcm::new(self.key.as_ref().into());
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| VfsError::Staging("AES-GCM chunk staging encryption failed".into()))?;

        let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ct);

        fs::create_dir_all(&self.dir)?;
        let final_path = self.dir.join(format!("{}.{}.schunk", id.0, chunk_index));
        let tmp_path = self
            .dir
            .join(format!("{}.{}.{}.tmp", id.0, chunk_index, Uuid::new_v4()));
        fs::write(&tmp_path, &blob)?;
        let _ = aether_crypto::restrict_path_owner_only(&tmp_path);
        fs::rename(&tmp_path, &final_path)?;

        let mut guard = self
            .chunk_handles
            .lock()
            .map_err(|_| VfsError::Staging("staging chunk lock poisoned".into()))?;
        guard.entry(id).or_default().insert(chunk_index, final_path);
        Ok(())
    }

    /// Initialize an incremental chunk-buffered encrypted write stream targeting `target_chunk_size`.
    pub fn begin_chunked(&self, id: StagingId, target_chunk_size: usize) -> Result<(), VfsError> {
        let cap = target_chunk_size.max(64 * 1024);
        let mut guard = self
            .chunk_streams
            .lock()
            .map_err(|_| VfsError::Staging("staging stream lock poisoned".into()))?;
        guard.insert(
            id,
            ChunkStreamState {
                target_chunk_size: cap,
                pending: Zeroizing::new(Vec::with_capacity(cap.min(1024 * 1024))),
                next_chunk_index: 0,
                total_bytes: 0,
            },
        );
        Ok(())
    }

    /// Append incoming plaintext bytes into the encrypted stream `id`, flushing complete
    /// `target_chunk_size` blocks as authenticated `.schunk` files with bounded RAM.
    pub fn append_chunk(&self, id: StagingId, mut data: &[u8]) -> Result<(), VfsError> {
        let mut to_flush: Vec<(u32, Zeroizing<Vec<u8>>)> = Vec::new();
        {
            let mut guard = self
                .chunk_streams
                .lock()
                .map_err(|_| VfsError::Staging("staging stream lock poisoned".into()))?;
            let st = guard
                .get_mut(&id)
                .ok_or_else(|| VfsError::Staging(format!("unknown staging stream {}", id.0)))?;
            let chunk_sz = st.target_chunk_size;
            st.total_bytes = st.total_bytes.saturating_add(data.len() as u64);

            while !data.is_empty() {
                let need = chunk_sz.saturating_sub(st.pending.len());
                let take = need.min(data.len());
                st.pending.extend_from_slice(&data[..take]);
                data = &data[take..];
                if st.pending.len() >= chunk_sz {
                    let block = Zeroizing::new(st.pending.split_off(0));
                    let idx = st.next_chunk_index;
                    st.next_chunk_index = st.next_chunk_index.saturating_add(1);
                    to_flush.push((idx, block));
                }
            }
        }
        for (idx, block) in to_flush {
            self.write_sealed_chunk_file(id, idx, &block)?;
        }
        Ok(())
    }

    /// Seal any trailing buffered bytes for `id` (or an empty chunk 0 if empty) and return
    /// `(chunk_count, total_bytes, target_chunk_size)`.
    pub fn finish_chunked(&self, id: StagingId) -> Result<(u32, u64, usize), VfsError> {
        let state = {
            let mut guard = self
                .chunk_streams
                .lock()
                .map_err(|_| VfsError::Staging("staging stream lock poisoned".into()))?;
            guard
                .remove(&id)
                .ok_or_else(|| VfsError::Staging(format!("unknown staging stream {}", id.0)))?
        };
        let mut count = state.next_chunk_index;
        if !state.pending.is_empty() || count == 0 {
            self.write_sealed_chunk_file(id, count, &state.pending)?;
            count = count.saturating_add(1);
        }
        Ok((count, state.total_bytes, state.target_chunk_size))
    }

    /// Decrypt and return chunk `chunk_index` of a chunk-staged upload into `Zeroizing<Vec<u8>>`.
    pub fn read_chunk(
        &self,
        id: StagingId,
        chunk_index: u32,
    ) -> Result<Zeroizing<Vec<u8>>, VfsError> {
        let path = {
            let guard = self
                .chunk_handles
                .lock()
                .map_err(|_| VfsError::Staging("staging chunk lock poisoned".into()))?;
            guard
                .get(&id)
                .and_then(|m| m.get(&chunk_index))
                .cloned()
                .ok_or_else(|| {
                    VfsError::Staging(format!("unknown staged chunk {}#{chunk_index}", id.0))
                })?
        };
        let blob = fs::read(&path)?;
        if blob.len() < NONCE_LEN + TAG_LEN {
            return Err(VfsError::Staging("corrupted staged chunk".into()));
        }
        let (nonce, ct) = blob.split_at(NONCE_LEN);
        let aad = format!("aether:vfs:stage:{}:chunk:{chunk_index}", id.0);
        let cipher = Aes256Gcm::new(self.key.as_ref().into());
        let plain = cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| VfsError::Staging("staged chunk authentication failed".into()))?;
        Ok(Zeroizing::new(plain))
    }

    /// Decrypt and return the full staged buffer for `id` in `Zeroizing<Vec<u8>>`.
    pub fn read_all(&self, id: StagingId) -> Result<Zeroizing<Vec<u8>>, VfsError> {
        let path = {
            let guard = self
                .handles
                .lock()
                .map_err(|_| VfsError::Staging("staging lock poisoned".into()))?;
            guard
                .get(&id)
                .cloned()
                .ok_or_else(|| VfsError::Staging(format!("unknown staging handle {}", id.0)))?
        };
        let blob = fs::read(&path)?;
        if blob.len() < NONCE_LEN + TAG_LEN {
            return Err(VfsError::Staging("corrupted staging blob".into()));
        }
        let (nonce, ct) = blob.split_at(NONCE_LEN);
        let aad = format!("aether:vfs:stage:{}", id.0);
        let cipher = Aes256Gcm::new(self.key.as_ref().into());
        let plain = cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| VfsError::Staging("staging authentication failed".into()))?;
        Ok(Zeroizing::new(plain))
    }

    /// Random-offset write-back update over an existing (or new) staged object.
    pub fn write_at(&self, id: StagingId, offset: usize, patch: &[u8]) -> Result<(), VfsError> {
        let has_existing = self
            .handles
            .lock()
            .map(|g| g.contains_key(&id))
            .unwrap_or(false);
        let mut buf = if has_existing {
            self.read_all(id)?
        } else {
            Zeroizing::new(Vec::new())
        };
        let needed = offset
            .checked_add(patch.len())
            .ok_or_else(|| VfsError::Staging("staging offset overflow".into()))?;
        if buf.len() < needed {
            buf.resize(needed, 0);
        }
        buf[offset..needed].copy_from_slice(patch);
        self.write_all(id, &buf)
    }

    /// Truncate or zero-extend staged buffer `id` to `len` bytes.
    pub fn truncate(&self, id: StagingId, len: usize) -> Result<(), VfsError> {
        let has_existing = self
            .handles
            .lock()
            .map(|g| g.contains_key(&id))
            .unwrap_or(false);
        let mut buf = if has_existing {
            self.read_all(id)?
        } else {
            Zeroizing::new(Vec::new())
        };
        buf.resize(len, 0);
        self.write_all(id, &buf)
    }

    /// Discard and securely unlink staged handle `id`.
    pub fn discard(&self, id: StagingId) {
        let path_opt = if let Ok(mut guard) = self.handles.lock() {
            guard.remove(&id)
        } else {
            None
        };
        if let Some(p) = path_opt {
            let _ = fs::remove_file(p);
        }
        if let Ok(mut streams) = self.chunk_streams.lock() {
            streams.remove(&id);
        }
        if let Ok(mut chunks) = self.chunk_handles.lock() {
            if let Some(map) = chunks.remove(&id) {
                for p in map.into_values() {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }

    /// Remove every staged file from disk and clear active handles.
    pub fn purge(&self) {
        let mut paths = Vec::new();
        if let Ok(mut guard) = self.handles.lock() {
            for (_, p) in guard.drain() {
                paths.push(p);
            }
        }
        if let Ok(mut streams) = self.chunk_streams.lock() {
            streams.clear();
        }
        if let Ok(mut chunks) = self.chunk_handles.lock() {
            for (_, map) in chunks.drain() {
                paths.extend(map.into_values());
            }
        }
        for p in paths {
            let _ = fs::remove_file(p);
        }
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

impl Drop for EncryptedWriteStaging {
    fn drop(&mut self) {
        self.purge();
        if self.ephemeral_dir {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}
