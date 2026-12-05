//! # aether-vfs
//!
//! Pure-Rust zero-knowledge virtual filesystem, encrypted write-back staging,
//! ephemeral inode cache, and authenticated WebDAV drive mount (architecture §8.4).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod error;
pub mod fs;
pub mod inode;
pub mod mount;
pub mod staging;
pub mod webdav;

pub use error::VfsError;
pub use fs::AetherVfs;
pub use inode::{InodeTable, VfsAttr, VfsNodeKind, INODE_ROOT};
pub use mount::{MountInfo, MountManager};
pub use staging::{EncryptedWriteStaging, StagingId};
pub use webdav::LocalWebDavServer;
