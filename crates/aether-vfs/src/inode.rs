//! In-memory virtual inode & decrypted directory-entry cache (purged on lock/unmount).

use std::collections::HashMap;

use aether_domain::{File, Folder};
use chrono::{DateTime, Utc};

/// Reserved root directory inode.
pub const INODE_ROOT: u64 = 1;

/// Virtual filesystem node kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsNodeKind {
    /// Directory (mapped to `folders`, or `db_id = None` for root).
    Directory,
    /// Regular encrypted file (mapped to `files`).
    File,
}

/// Attributes exposed by [`crate::AetherVfs`] and WebDAV directory listings.
#[derive(Debug, Clone)]
pub struct VfsAttr {
    /// Virtual inode number.
    pub inode: u64,
    /// Parent virtual inode (`INODE_ROOT` for root itself).
    pub parent_inode: u64,
    /// Decrypted filename or directory name.
    pub name: String,
    /// Directory vs File.
    pub kind: VfsNodeKind,
    /// Plaintext byte length (`0` for directories).
    pub size: u64,
    /// Last modified timestamp.
    pub modified: DateTime<Utc>,
    /// MIME content type.
    pub mime_type: String,
    /// Database row id (`None` only for volume root).
    pub db_id: Option<i64>,
}

/// Ephemeral inode map holding decrypted filenames only while a volume is mounted & unlocked.
pub struct InodeTable {
    next_inode: u64,
    nodes: HashMap<u64, VfsAttr>,
    children: HashMap<u64, Vec<u64>>,
    db_folder_to_inode: HashMap<i64, u64>,
    db_file_to_inode: HashMap<i64, u64>,
}

impl InodeTable {
    /// Construct a fresh inode table seeded only with root (`INODE_ROOT`).
    pub fn new() -> Self {
        let mut nodes = HashMap::new();
        nodes.insert(
            INODE_ROOT,
            VfsAttr {
                inode: INODE_ROOT,
                parent_inode: INODE_ROOT,
                name: "/".to_owned(),
                kind: VfsNodeKind::Directory,
                size: 0,
                modified: Utc::now(),
                mime_type: "httpd/unix-directory".to_owned(),
                db_id: None,
            },
        );
        Self {
            next_inode: INODE_ROOT + 1,
            nodes,
            children: HashMap::new(),
            db_folder_to_inode: HashMap::new(),
            db_file_to_inode: HashMap::new(),
        }
    }

    /// Look up attributes by inode.
    pub fn get(&self, inode: u64) -> Option<&VfsAttr> {
        self.nodes.get(&inode)
    }

    /// Look up direct child inode by name under `parent_inode`.
    pub fn lookup_child(&self, parent_inode: u64, name: &str) -> Option<&VfsAttr> {
        let list = self.children.get(&parent_inode)?;
        for ino in list {
            if let Some(attr) = self.nodes.get(ino) {
                if attr.name == name {
                    return Some(attr);
                }
            }
        }
        None
    }

    /// List direct children currently cached under `parent_inode`.
    pub fn list_children(&self, parent_inode: u64) -> Vec<VfsAttr> {
        self.children
            .get(&parent_inode)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| self.nodes.get(id).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Replace cached children of `parent_inode` with a fresh decrypted directory listing.
    pub fn update_directory(
        &mut self,
        parent_inode: u64,
        folders: &[Folder],
        files: &[File],
    ) -> Vec<VfsAttr> {
        if let Some(old_children) = self.children.remove(&parent_inode) {
            for old_ino in old_children {
                if let Some(old_attr) = self.nodes.get(&old_ino).cloned() {
                    if old_attr.kind == VfsNodeKind::File {
                        if let Some(db_id) = old_attr.db_id {
                            self.db_file_to_inode.remove(&db_id);
                        }
                        self.nodes.remove(&old_ino);
                    }
                }
            }
        }

        let mut new_ids = Vec::with_capacity(folders.len() + files.len());
        let mut out = Vec::with_capacity(folders.len() + files.len());

        for folder in folders {
            let ino = if let Some(&existing) = self.db_folder_to_inode.get(&folder.id) {
                existing
            } else {
                let assigned = self.next_inode;
                self.next_inode += 1;
                self.db_folder_to_inode.insert(folder.id, assigned);
                assigned
            };
            let attr = VfsAttr {
                inode: ino,
                parent_inode,
                name: folder.name.clone(),
                kind: VfsNodeKind::Directory,
                size: 0,
                modified: folder.updated_at,
                mime_type: "httpd/unix-directory".to_owned(),
                db_id: Some(folder.id),
            };
            self.nodes.insert(ino, attr.clone());
            new_ids.push(ino);
            out.push(attr);
        }

        for file in files {
            let ino = if let Some(&existing) = self.db_file_to_inode.get(&file.id) {
                existing
            } else {
                let assigned = self.next_inode;
                self.next_inode += 1;
                self.db_file_to_inode.insert(file.id, assigned);
                assigned
            };
            let attr = VfsAttr {
                inode: ino,
                parent_inode,
                name: file.name.clone(),
                kind: VfsNodeKind::File,
                size: file.size_bytes,
                modified: file.updated_at,
                mime_type: file.mime_type.clone(),
                db_id: Some(file.id),
            };
            self.nodes.insert(ino, attr.clone());
            new_ids.push(ino);
            out.push(attr);
        }

        self.children.insert(parent_inode, new_ids);
        out
    }

    /// Purge every cached dentry & decrypted filename (called on volume lock or unmount).
    pub fn invalidate_all(&mut self) {
        *self = Self::new();
    }
}

impl Default for InodeTable {
    fn default() -> Self {
        Self::new()
    }
}
