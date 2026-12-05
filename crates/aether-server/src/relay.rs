//! Encrypted shard relay blob store (`/api/v1/shards/upload` & `/download/{id}`).

use std::fs;
use std::path::PathBuf;

use uuid::Uuid;

use crate::ApiError;

/// Local disk relay store holding zero-knowledge encrypted shard payloads.
#[derive(Clone)]
pub struct RelayBlobStore {
    root: PathBuf,
}

impl RelayBlobStore {
    /// Initialize a relay blob store rooted at `root`.
    pub fn new(root: PathBuf) -> Result<Self, ApiError> {
        fs::create_dir_all(&root).map_err(|e| ApiError::Internal(e.to_string()))?;
        Ok(Self { root })
    }

    fn safe_path(&self, key: &str) -> Result<PathBuf, ApiError> {
        if key.is_empty()
            || key.contains('/')
            || key.contains('\\')
            || key.contains("..")
            || key.contains('\0')
        {
            return Err(ApiError::BadRequest("invalid relay shard key".into()));
        }
        Ok(self.root.join(key))
    }

    /// Persist a shard payload atomically and return its `providerFileId`.
    pub fn put_shard(&self, shard_id: i64, bytes: &[u8]) -> Result<String, ApiError> {
        let key = format!("relay_{shard_id}_{}.bin", Uuid::new_v4());
        let final_path = self.safe_path(&key)?;
        let tmp_path = self.root.join(format!("{key}.tmp"));
        fs::create_dir_all(&self.root).map_err(|e| ApiError::Internal(e.to_string()))?;
        fs::write(&tmp_path, bytes).map_err(|e| ApiError::Internal(e.to_string()))?;
        fs::rename(&tmp_path, &final_path).map_err(|e| ApiError::Internal(e.to_string()))?;
        Ok(key)
    }

    /// Read raw encrypted shard bytes by `provider_file_id`.
    pub fn get_shard(&self, key: &str) -> Result<Vec<u8>, ApiError> {
        let path = self.safe_path(key)?;
        fs::read(&path).map_err(|_| ApiError::NotFound(format!("relay shard {key} not found")))
    }

    /// Remove a relay shard blob (best-effort on delete / GC).
    pub fn delete_shard(&self, key: &str) {
        if let Ok(path) = self.safe_path(key) {
            let _ = fs::remove_file(path);
        }
    }
}
