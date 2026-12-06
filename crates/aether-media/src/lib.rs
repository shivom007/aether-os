//! # aether-media
//!
//! Native pure-Rust zero-knowledge media engine for Aether-OS (architecture §8.3):
//!
//! - [`probe_file`]: Native container & track metadata probing (`image` + `symphonia` + ISO-BMFF + optional `ffprobe`).
//! - [`generate_jpeg_thumbnail`], [`seal_thumbnail`], [`open_thumbnail`]: 200px JPEG thumbnailing & chunk-999999 encryption.
//! - [`EncryptedChunkCache`]: Bounded LRU encrypted local SSD read-ahead cache (`AES-256-GCM`, purged on vault lock).
//! - [`AetherSeekableStream`] & [`SyncMediaSourceAdapter`]: Random-access variable-chunk seeking with 4-chunk RAM ring + 3-chunk lookahead prefetcher.
//! - [`LocalRangeBridge`]: Authenticated localhost HTTP/1.1 Range bridge (`206 Partial Content`) over encrypted streams.
//! - [`NativeMediaSession`]: Unified image/audio/video RGBA8 player session.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod audio_out;
pub mod bin_resolve;
pub mod cache;
pub mod error;
pub mod player;
pub mod probe;
pub mod range_bridge;
pub mod stream;
pub mod thumbnail;

pub use cache::{CacheKey, CacheStats, EncryptedChunkCache, DEFAULT_CACHE_MAX_BYTES};
pub use error::MediaError;
pub use player::{DecodedFrame, NativeMediaSession, PlayerCommand};
pub use probe::probe_file;
pub use range_bridge::LocalRangeBridge;
pub use stream::{
    AetherSeekableStream, ChunkFetcher, ChunkLayout, ChunkSpan, StreamStats,
    SyncMediaSourceAdapter, PREFETCH_WINDOW, RAM_RING_CAPACITY,
};
pub use thumbnail::{
    generate_jpeg_thumbnail, open_thumbnail, seal_thumbnail, THUMBNAIL_MAX_DIM,
};
