//! Virtual filesystem operations backed by `AetherEngine`, `AetherSeekableStream`,
//! and [`EncryptedWriteStaging`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use aether_domain::VolumeId;
use aether_engine::{AetherEngine, UploadOptions};
use aether_media::AetherSeekableStream;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::inode::{InodeTable, VfsAttr, VfsNodeKind, INODE_ROOT};
use crate::staging::{EncryptedWriteStaging, StagingId};
use crate::VfsError;

/// Random-access virtual filesystem bound to one unlocked volume.
pub struct AetherVfs {
    engine: AetherEngine,
    volume_id: VolumeId,
    inodes: Mutex<InodeTable>,
    open_streams: Mutex<HashMap<i64, AetherSeekableStream>>,
    staging: Arc<EncryptedWriteStaging>,
}

impl AetherVfs {
    /// Construct a new VFS instance for `volume_id` using `staging_dir` for
    /// encrypted write-back buffers (or an ephemeral directory if `None`).
    pub fn new(
        engine: AetherEngine,
        volume_id: VolumeId,
        staging_dir: Option<PathBuf>,
    ) -> Result<Self, VfsError> {
        if !engine.is_volume_unlocked(&volume_id) {
            return Err(VfsError::VolumeLocked(volume_id));
        }
        let staging = match staging_dir {
            Some(dir) => EncryptedWriteStaging::new(dir)?,
            None => EncryptedWriteStaging::new_ephemeral()?,
        };
        Ok(Self {
            engine,
            volume_id,
            inodes: Mutex::new(InodeTable::new()),
            open_streams: Mutex::new(HashMap::new()),
            staging: Arc::new(staging),
        })
    }

    /// Borrow the underlying volume id.
    pub fn volume_id(&self) -> &VolumeId {
        &self.volume_id
    }

    /// Borrow the encrypted staging manager.
    pub fn staging(&self) -> &Arc<EncryptedWriteStaging> {
        &self.staging
    }

    fn ensure_unlocked(&self) -> Result<(), VfsError> {
        if !self.engine.is_volume_unlocked(&self.volume_id) {
            return Err(VfsError::VolumeLocked(self.volume_id.clone()));
        }
        Ok(())
    }

    fn split_components(raw: &str) -> Result<Vec<String>, VfsError> {
        let trimmed = raw.trim();
        let mut out = Vec::new();
        for seg in trimmed.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." || seg.contains('\0') {
                return Err(VfsError::InvalidPath(raw.to_owned()));
            }
            out.push(seg.to_owned());
        }
        Ok(out)
    }

    async fn refresh_inode_dir(&self, parent_inode: u64, parent_db_id: Option<i64>) -> Result<Vec<VfsAttr>, VfsError> {
        self.ensure_unlocked()?;
        let listing = self
            .engine
            .list_directory(&self.volume_id, parent_db_id)
            .await?;
        let mut table = self.inodes.lock().await;
        Ok(table.update_directory(parent_inode, &listing.folders, &listing.files))
    }

    /// Resolve a virtual POSIX path (`/dir/file.txt`) to its [`VfsAttr`].
    pub async fn resolve_path(&self, path: &str) -> Result<VfsAttr, VfsError> {
        self.ensure_unlocked()?;
        let parts = Self::split_components(path)?;
        if parts.is_empty() {
            let table = self.inodes.lock().await;
            return table
                .get(INODE_ROOT)
                .cloned()
                .ok_or_else(|| VfsError::NotFound("/".into()));
        }

        let mut cur_ino = INODE_ROOT;
        let mut cur_db_id = None;
        let mut last_attr = None;

        for (depth, seg) in parts.iter().enumerate() {
            let cached = {
                let table = self.inodes.lock().await;
                table.lookup_child(cur_ino, seg).cloned()
            };
            let attr = match cached {
                Some(a) => a,
                None => {
                    let _ = self.refresh_inode_dir(cur_ino, cur_db_id).await?;
                    let table = self.inodes.lock().await;
                    table
                        .lookup_child(cur_ino, seg)
                        .cloned()
                        .ok_or_else(|| VfsError::NotFound(path.to_owned()))?
                }
            };
            if depth + 1 < parts.len() && attr.kind != VfsNodeKind::Directory {
                return Err(VfsError::NotDirectory(path.to_owned()));
            }
            cur_ino = attr.inode;
            cur_db_id = attr.db_id;
            last_attr = Some(attr);
        }

        last_attr.ok_or_else(|| VfsError::NotFound(path.to_owned()))
    }

    /// List direct children of directory `path`.
    pub async fn readdir(&self, path: &str) -> Result<Vec<VfsAttr>, VfsError> {
        let dir_attr = self.resolve_path(path).await?;
        if dir_attr.kind != VfsNodeKind::Directory {
            return Err(VfsError::NotDirectory(path.to_owned()));
        }
        self.refresh_inode_dir(dir_attr.inode, dir_attr.db_id).await
    }

    /// Read decrypted byte range `[start .. start + len)` via `AetherSeekableStream`.
    pub async fn read_range(
        &self,
        path: &str,
        start: u64,
        len: usize,
    ) -> Result<Vec<u8>, VfsError> {
        let attr = self.resolve_path(path).await?;
        if attr.kind != VfsNodeKind::File {
            return Err(VfsError::IsDirectory(path.to_owned()));
        }
        let file_id = attr
            .db_id
            .ok_or_else(|| VfsError::NotFound(path.to_owned()))?;

        let stream = {
            let existing = {
                let guard = self.open_streams.lock().await;
                guard.get(&file_id).map(|s| s.clone_handle())
            };
            match existing {
                Some(s) => s,
                None => {
                    let (opened, _, _) = self.engine.open_seekable_stream(file_id).await?;
                    let mut guard = self.open_streams.lock().await;
                    let handle = opened.clone_handle();
                    guard.insert(file_id, opened);
                    handle
                }
            }
        };

        Ok(stream.read_range(start, len).await?)
    }

    /// Create a directory at `path` (parent must exist).
    pub async fn mkdir(&self, path: &str) -> Result<VfsAttr, VfsError> {
        self.ensure_unlocked()?;
        let parts = Self::split_components(path)?;
        let Some((name, parent_parts)) = parts.split_last() else {
            return Err(VfsError::AlreadyExists("/".into()));
        };
        let parent_path = if parent_parts.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", parent_parts.join("/"))
        };
        let parent_attr = self.resolve_path(&parent_path).await?;
        if parent_attr.kind != VfsNodeKind::Directory {
            return Err(VfsError::NotDirectory(parent_path));
        }
        if self.resolve_path(path).await.is_ok() {
            return Err(VfsError::AlreadyExists(path.to_owned()));
        }

        let _ = self
            .engine
            .create_folder(&self.volume_id, parent_attr.db_id, name)
            .await?;
        let _ = self
            .refresh_inode_dir(parent_attr.inode, parent_attr.db_id)
            .await?;
        self.resolve_path(path).await
    }

    /// Stage plaintext bytes inside [`EncryptedWriteStaging`], then flush to the
    /// encrypted cloud backend via [`AetherEngine::upload_bytes`].
    pub async fn write_file_via_staging(
        &self,
        path: &str,
        plaintext: &[u8],
    ) -> Result<VfsAttr, VfsError> {
        self.ensure_unlocked()?;
        let parts = Self::split_components(path)?;
        let Some((file_name, parent_parts)) = parts.split_last() else {
            return Err(VfsError::IsDirectory("/".into()));
        };
        let parent_path = if parent_parts.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", parent_parts.join("/"))
        };
        let parent_attr = self.resolve_path(&parent_path).await?;
        if parent_attr.kind != VfsNodeKind::Directory {
            return Err(VfsError::NotDirectory(parent_path));
        }

        let mime = guess_mime_from_name(file_name);
        let chunk_size = self
            .engine
            .chunk_size_for_upload(&self.volume_id, mime, plaintext.len() as u64, None)
            .await?;

        // Write-back stage encrypted chunk-by-chunk on local SSD first so upload streams one
        // decrypted chunk at a time without duplicating the entire plaintext buffer in RAM.
        let sid = StagingId::new();
        self.staging
            .begin_chunked(sid, usize::try_from(chunk_size).unwrap_or(4 * 1024 * 1024))?;
        if let Err(err) = self
            .staging
            .append_chunk(sid, plaintext)
            .and_then(|()| self.staging.finish_chunked(sid))
        {
            self.staging.discard(sid);
            return Err(err);
        }

        // Overwrite existing file cleanly if already present.
        if let Ok(existing) = self.resolve_path(path).await {
            if existing.kind == VfsNodeKind::Directory {
                self.staging.discard(sid);
                return Err(VfsError::IsDirectory(path.to_owned()));
            }
            if let Some(old_id) = existing.db_id {
                self.open_streams.lock().await.remove(&old_id);
                let _ = self.engine.delete_file(old_id).await;
            }
        }

        let staging_arc = Arc::clone(&self.staging);
        let total_size = plaintext.len() as u64;
        let opts = UploadOptions {
            chunk_size_override: Some(chunk_size),
            ..UploadOptions::default()
        };
        let upload_res = self
            .engine
            .upload_from_chunk_reader(
                &self.volume_id,
                parent_attr.db_id,
                file_name,
                mime,
                total_size,
                opts,
                move |idx| {
                    staging_arc
                        .read_chunk(sid, idx)
                        .map_err(|e| aether_engine::EngineError::InvalidInput(e.to_string()))
                },
                CancellationToken::new(),
            )
            .await;
        self.staging.discard(sid);
        let uploaded = upload_res?;

        self.open_streams.lock().await.remove(&uploaded.id);
        let _ = self
            .refresh_inode_dir(parent_attr.inode, parent_attr.db_id)
            .await?;
        self.resolve_path(path).await
    }

    /// Delete a file transactionally or an empty directory at `path`.
    pub async fn delete_path(&self, path: &str) -> Result<(), VfsError> {
        self.ensure_unlocked()?;
        let attr = self.resolve_path(path).await?;
        let Some(db_id) = attr.db_id else {
            return Err(VfsError::InvalidPath("cannot delete volume root".into()));
        };
        match attr.kind {
            VfsNodeKind::File => {
                self.open_streams.lock().await.remove(&db_id);
                let _ = self.engine.delete_file(db_id).await?;
            }
            VfsNodeKind::Directory => {
                self.engine.delete_folder(db_id).await?;
            }
        }
        let parent_db = {
            let table = self.inodes.lock().await;
            table.get(attr.parent_inode).and_then(|p| p.db_id)
        };
        let _ = self.refresh_inode_dir(attr.parent_inode, parent_db).await?;
        Ok(())
    }

    /// Immediately purge all open streams, decrypted dentries, and staging blobs.
    pub async fn purge_caches(&self) {
        {
            let mut guard = self.open_streams.lock().await;
            for (_, s) in guard.drain() {
                s.cancel_prefetches();
            }
        }
        self.inodes.lock().await.invalidate_all();
        self.staging.purge();
    }
}

fn guess_mime_from_name(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
        "video/mp4"
    } else if lower.ends_with(".mkv") {
        "video/matroska"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".wav") {
        "audio/wav"
    } else if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".flac") {
        "audio/flac"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".txt") || lower.ends_with(".md") {
        "text/plain"
    } else if lower.ends_with(".json") {
        "application/json"
    } else {
        "application/octet-stream"
    }
}
