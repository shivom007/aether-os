//! Random-access encrypted streaming engine (`AetherSeekableStream`) (architecture §8.3).
//!
//! Translates arbitrary byte offsets against persisted variable `chunk_size`
//! boundaries, maintains a 4-chunk RAM ring buffer + optional encrypted SSD
//! read-ahead cache, and drives a 3-chunk lookahead prefetcher that cancels
//! out-of-range fetches immediately on seek.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use aether_domain::FileUuid;
use async_trait::async_trait;
use symphonia::core::io::MediaSource;
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tokio::sync::{watch, Mutex};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::cache::{CacheKey, EncryptedChunkCache};
use crate::MediaError;

/// Capacity of the in-RAM recently accessed chunk ring buffer (architecture §8.3).
pub const RAM_RING_CAPACITY: usize = 4;

/// Number of chunks fetched ahead of the active playback chunk (architecture §8.3).
pub const PREFETCH_WINDOW: u32 = 3;

/// Async backend callback supplying decrypted plaintext bytes for one chunk index.
#[async_trait]
pub trait ChunkFetcher: Send + Sync + 'static {
    /// Fetch, reconstruct, and decrypt chunk `chunk_index` honoring `cancel`.
    async fn fetch_chunk(
        &self,
        chunk_index: u32,
        cancel: CancellationToken,
    ) -> Result<Zeroizing<Vec<u8>>, MediaError>;
}

/// Byte span of one chunk inside the logical file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkSpan {
    /// Zero-based chunk index.
    pub chunk_index: u32,
    /// Starting byte offset within the logical plaintext file.
    pub offset: u64,
    /// Exact decrypted byte length of this chunk.
    pub plain_size: u64,
}

/// Cumulative byte offset table derived strictly from persisted chunk metadata.
#[derive(Debug, Clone)]
pub struct ChunkLayout {
    spans: Vec<ChunkSpan>,
    total_size: u64,
}

impl ChunkLayout {
    /// Build a seek map from `(chunk_index, plain_size)` pairs.
    pub fn new(chunks: impl IntoIterator<Item = (u32, u64)>) -> Self {
        let mut sorted: Vec<(u32, u64)> = chunks.into_iter().collect();
        sorted.sort_by_key(|(idx, _)| *idx);

        let mut spans = Vec::with_capacity(sorted.len());
        let mut cursor = 0u64;
        for (chunk_index, plain_size) in sorted {
            spans.push(ChunkSpan {
                chunk_index,
                offset: cursor,
                plain_size,
            });
            cursor = cursor.saturating_add(plain_size);
        }
        Self {
            spans,
            total_size: cursor,
        }
    }

    /// Total plaintext byte length across all chunks.
    pub fn total_size(&self) -> u64 {
        self.total_size
    }

    /// Total number of chunks.
    pub fn chunk_count(&self) -> usize {
        self.spans.len()
    }

    /// Locate `(span_idx, chunk_index, offset_in_chunk)` for a byte offset via binary search.
    pub fn locate(&self, byte_pos: u64) -> Option<(usize, u32, u64)> {
        if byte_pos >= self.total_size || self.spans.is_empty() {
            return None;
        }
        let next_idx = self.spans.partition_point(|s| s.offset <= byte_pos);
        let span_idx = next_idx.checked_sub(1)?;
        let span = self.spans.get(span_idx)?;
        let offset_in_chunk = byte_pos.saturating_sub(span.offset);
        if offset_in_chunk >= span.plain_size {
            return None;
        }
        Some((span_idx, span.chunk_index, offset_in_chunk))
    }

    /// Inspect spans slice.
    pub fn spans(&self) -> &[ChunkSpan] {
        &self.spans
    }
}

/// Live telemetry counters for [`AetherSeekableStream`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamStats {
    /// Chunks served directly from the 4-chunk RAM ring buffer.
    pub ram_hits: u64,
    /// Chunks served from the encrypted local SSD read-ahead cache.
    pub ssd_hits: u64,
    /// Chunks fetched over the underlying `ChunkFetcher`.
    pub network_fetches: u64,
    /// Lookahead prefetch tasks spawned.
    pub prefetches_started: u64,
    /// In-flight prefetch tasks cancelled by an out-of-window seek.
    pub prefetches_cancelled: u64,
}

type CachedChunk = Arc<Zeroizing<Vec<u8>>>;
type PrefetchOutcome = Result<CachedChunk, String>;

struct PrefetchHandle {
    cancel: CancellationToken,
    rx: watch::Receiver<Option<PrefetchOutcome>>,
}

struct StreamInner {
    file_uuid: FileUuid,
    version: u32,
    layout: ChunkLayout,
    fetcher: Arc<dyn ChunkFetcher>,
    ssd_cache: Option<Arc<EncryptedChunkCache>>,
    ram_ring: Mutex<VecDeque<(u32, CachedChunk)>>,
    inflight: Mutex<HashMap<u32, PrefetchHandle>>,
    ram_hits: AtomicU64,
    ssd_hits: AtomicU64,
    network_fetches: AtomicU64,
    prefetches_started: AtomicU64,
    prefetches_cancelled: AtomicU64,
}

impl StreamInner {
    async fn ram_get(&self, chunk_index: u32) -> Option<Arc<Zeroizing<Vec<u8>>>> {
        let mut ring = self.ram_ring.lock().await;
        let pos = ring.iter().position(|(idx, _)| *idx == chunk_index)?;
        let item = ring.remove(pos)?;
        let arc = item.1.clone();
        ring.push_back(item);
        Some(arc)
    }

    async fn ram_put(&self, chunk_index: u32, data: Arc<Zeroizing<Vec<u8>>>) {
        let mut ring = self.ram_ring.lock().await;
        if let Some(pos) = ring.iter().position(|(idx, _)| *idx == chunk_index) {
            ring.remove(pos);
        }
        while ring.len() >= RAM_RING_CAPACITY {
            ring.pop_front();
        }
        ring.push_back((chunk_index, data));
    }

    async fn load_chunk(self: &Arc<Self>, chunk_index: u32) -> Result<Arc<Zeroizing<Vec<u8>>>, MediaError> {
        if let Some(cached) = self.ram_get(chunk_index).await {
            self.ram_hits.fetch_add(1, Ordering::Relaxed);
            self.schedule_prefetch(chunk_index).await;
            return Ok(cached);
        }

        // Reuse an active prefetch for `chunk_index` if already running!
        let existing_rx = {
            let map = self.inflight.lock().await;
            map.get(&chunk_index).map(|h| h.rx.clone())
        };
        if let Some(mut rx) = existing_rx {
            let outcome = loop {
                if let Some(res) = rx.borrow().clone() {
                    break Some(res);
                }
                if rx.changed().await.is_err() {
                    break None;
                }
            };
            if let Some(Ok(data)) = outcome {
                self.ram_put(chunk_index, data.clone()).await;
                self.schedule_prefetch(chunk_index).await;
                return Ok(data);
            }
        }

        let cache_key = CacheKey {
            file_uuid: self.file_uuid,
            version: self.version,
            chunk_index,
        };
        if let Some(ref ssd) = self.ssd_cache {
            if let Some(plain) = ssd.get(cache_key)? {
                let arc = Arc::new(plain);
                self.ssd_hits.fetch_add(1, Ordering::Relaxed);
                self.ram_put(chunk_index, arc.clone()).await;
                self.schedule_prefetch(chunk_index).await;
                return Ok(arc);
            }
        }

        self.network_fetches.fetch_add(1, Ordering::Relaxed);
        let plain = self
            .fetcher
            .fetch_chunk(chunk_index, CancellationToken::new())
            .await?;
        if let Some(ref ssd) = self.ssd_cache {
            let _ = ssd.put(cache_key, &plain);
        }
        let arc = Arc::new(plain);
        self.ram_put(chunk_index, arc.clone()).await;
        self.schedule_prefetch(chunk_index).await;
        Ok(arc)
    }

    async fn schedule_prefetch(self: &Arc<Self>, current_chunk: u32) {
        let min_keep = current_chunk;
        let max_keep = current_chunk.saturating_add(PREFETCH_WINDOW);
        let chunk_count = u32::try_from(self.layout.chunk_count()).unwrap_or(u32::MAX);
        let end = max_keep.min(chunk_count.saturating_sub(1));

        let to_spawn = {
            let mut map = self.inflight.lock().await;
            // Cancel any in-flight prefetches outside the active forward window.
            let stale_keys: Vec<u32> = map
                .keys()
                .copied()
                .filter(|idx| *idx < min_keep || *idx > max_keep)
                .collect();
            for stale in stale_keys {
                if let Some(h) = map.remove(&stale) {
                    h.cancel.cancel();
                    self.prefetches_cancelled.fetch_add(1, Ordering::Relaxed);
                }
            }

            let mut spawn_list = Vec::new();
            for offset in 1..=PREFETCH_WINDOW {
                let target = current_chunk.saturating_add(offset);
                if target > end || target == current_chunk {
                    continue;
                }
                if map.contains_key(&target) {
                    continue;
                }
                spawn_list.push(target);
            }
            spawn_list
        };

        for target in to_spawn {
            if self.ram_get(target).await.is_some() {
                continue;
            }
            let cancel = CancellationToken::new();
            let (tx, rx) = watch::channel(None);
            {
                let mut map = self.inflight.lock().await;
                if map.contains_key(&target) {
                    continue;
                }
                map.insert(
                    target,
                    PrefetchHandle {
                        cancel: cancel.clone(),
                        rx,
                    },
                );
            }
            self.prefetches_started.fetch_add(1, Ordering::Relaxed);

            let inner = Arc::clone(self);
            tokio::spawn(async move {
                let cache_key = CacheKey {
                    file_uuid: inner.file_uuid,
                    version: inner.version,
                    chunk_index: target,
                };

                let res = if cancel.is_cancelled() {
                    Err("cancelled".to_owned())
                } else if let Some(plain) = inner
                    .ssd_cache
                    .as_ref()
                    .and_then(|ssd| ssd.get(cache_key).ok().flatten())
                {
                    inner.ssd_hits.fetch_add(1, Ordering::Relaxed);
                    let arc = Arc::new(plain);
                    inner.ram_put(target, arc.clone()).await;
                    Ok(arc)
                } else {
                    inner.network_fetches.fetch_add(1, Ordering::Relaxed);
                    match inner.fetcher.fetch_chunk(target, cancel.clone()).await {
                        Ok(plain) if !cancel.is_cancelled() => {
                            if let Some(ref ssd) = inner.ssd_cache {
                                let _ = ssd.put(cache_key, &plain);
                            }
                            let arc = Arc::new(plain);
                            inner.ram_put(target, arc.clone()).await;
                            Ok(arc)
                        }
                        Ok(_) => Err("cancelled".to_owned()),
                        Err(e) => Err(e.to_string()),
                    }
                };

                let _ = tx.send(Some(res));
                let mut map = inner.inflight.lock().await;
                if let Some(entry) = map.get(&target) {
                    if entry.cancel.is_cancelled() == cancel.is_cancelled() {
                        map.remove(&target);
                    }
                }
            });
        }
    }

    async fn read_range(self: &Arc<Self>, start: u64, len: usize) -> Result<Vec<u8>, MediaError> {
        if len == 0 || start >= self.layout.total_size() {
            return Ok(Vec::new());
        }
        let available = self.layout.total_size().saturating_sub(start);
        let to_read = usize::try_from(available.min(len as u64)).unwrap_or(len);
        let mut out = Vec::with_capacity(to_read);
        let mut cursor = start;

        while out.len() < to_read {
            let Some((_, chunk_idx, offset_in_chunk)) = self.layout.locate(cursor) else {
                break;
            };
            let chunk = self.load_chunk(chunk_idx).await?;
            let offset_usize = usize::try_from(offset_in_chunk)
                .map_err(|_| MediaError::Stream("chunk offset overflow".into()))?;
            if offset_usize >= chunk.len() {
                return Err(MediaError::Stream(format!(
                    "chunk {chunk_idx} shorter than expected offset {offset_usize}"
                )));
            }
            let remaining = to_read - out.len();
            let slice_end = (offset_usize + remaining).min(chunk.len());
            let slice = &chunk[offset_usize..slice_end];
            out.extend_from_slice(slice);
            cursor = cursor.saturating_add(slice.len() as u64);
        }
        Ok(out)
    }

    fn cancel_all_prefetches(&self) {
        if let Ok(mut map) = self.inflight.try_lock() {
            for (_, h) in map.drain() {
                h.cancel.cancel();
            }
        }
    }
}

type PendingReadFut = Pin<Box<dyn Future<Output = Result<Vec<u8>, MediaError>> + Send>>;

/// Random-access `AsyncRead + AsyncSeek + Send + Sync` encrypted media stream.
pub struct AetherSeekableStream {
    inner: Arc<StreamInner>,
    pos: u64,
    pending_seek: Option<u64>,
    // Wrapped in `std::sync::Mutex` solely so the struct is `Sync` (for `MediaSource`
    // and `&self` async calls); `poll_read`/`start_seek` take `&mut self` via `get_mut()`.
    pending_read: std::sync::Mutex<Option<(usize, PendingReadFut)>>,
}

impl AetherSeekableStream {
    /// Construct a new seekable encrypted stream over a chunk layout and fetcher.
    pub fn new(
        file_uuid: FileUuid,
        version: u32,
        layout: ChunkLayout,
        fetcher: Arc<dyn ChunkFetcher>,
        ssd_cache: Option<Arc<EncryptedChunkCache>>,
    ) -> Self {
        Self {
            inner: Arc::new(StreamInner {
                file_uuid,
                version,
                layout,
                fetcher,
                ssd_cache,
                ram_ring: Mutex::new(VecDeque::with_capacity(RAM_RING_CAPACITY)),
                inflight: Mutex::new(HashMap::new()),
                ram_hits: AtomicU64::new(0),
                ssd_hits: AtomicU64::new(0),
                network_fetches: AtomicU64::new(0),
                prefetches_started: AtomicU64::new(0),
                prefetches_cancelled: AtomicU64::new(0),
            }),
            pos: 0,
            pending_seek: None,
            pending_read: std::sync::Mutex::new(None),
        }
    }

    /// Create an independent seekable cursor sharing the same RAM ring, SSD cache, and prefetcher.
    pub fn clone_handle(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            pos: 0,
            pending_seek: None,
            pending_read: std::sync::Mutex::new(None),
        }
    }

    /// Inspect the stream's persisted variable chunk layout.
    pub fn layout(&self) -> &ChunkLayout {
        &self.inner.layout
    }

    /// Total logical plaintext byte length.
    pub fn total_size(&self) -> u64 {
        self.inner.layout.total_size()
    }

    /// Read up to `len` decrypted bytes starting at arbitrary byte offset `start`.
    pub async fn read_range(&self, start: u64, len: usize) -> Result<Vec<u8>, MediaError> {
        self.inner.read_range(start, len).await
    }

    /// Snapshot live cache/prefetch telemetry counters.
    pub fn stats(&self) -> StreamStats {
        StreamStats {
            ram_hits: self.inner.ram_hits.load(Ordering::Relaxed),
            ssd_hits: self.inner.ssd_hits.load(Ordering::Relaxed),
            network_fetches: self.inner.network_fetches.load(Ordering::Relaxed),
            prefetches_started: self.inner.prefetches_started.load(Ordering::Relaxed),
            prefetches_cancelled: self.inner.prefetches_cancelled.load(Ordering::Relaxed),
        }
    }

    /// Cancel any in-flight lookahead prefetch tasks.
    pub fn cancel_prefetches(&self) {
        self.inner.cancel_all_prefetches();
    }
}

impl AsyncRead for AetherSeekableStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 || self.pos >= self.inner.layout.total_size() {
            return Poll::Ready(Ok(()));
        }

        let this = &mut *self;
        let inner = &this.inner;
        let pos = this.pos;
        let slot = this
            .pending_read
            .get_mut()
            .map_err(|_| io::Error::other("stream pending_read lock poisoned"))?;

        if slot.is_none() {
            let want = buf.remaining();
            let inner_arc = Arc::clone(inner);
            *slot = Some((want, Box::pin(async move { inner_arc.read_range(pos, want).await })));
        }

        let Some((want, fut)) = slot.as_mut() else {
            return Poll::Ready(Ok(()));
        };
        let requested = *want;

        match fut.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(bytes)) => {
                *slot = None;
                let copy_len = bytes.len().min(buf.remaining()).min(requested);
                buf.put_slice(&bytes[..copy_len]);
                this.pos = this.pos.saturating_add(copy_len as u64);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => {
                *slot = None;
                Poll::Ready(Err(io::Error::other(e.to_string())))
            }
        }
    }
}

impl AsyncSeek for AetherSeekableStream {
    fn start_seek(mut self: Pin<&mut Self>, position: SeekFrom) -> io::Result<()> {
        let total = self.inner.layout.total_size();
        let target: i128 = match position {
            SeekFrom::Start(p) => i128::from(p),
            SeekFrom::End(offset) => i128::from(total) + i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.pos) + i128::from(offset),
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot seek before byte 0",
            ));
        }
        let target_u64 = u64::try_from(target)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek offset overflow"))?;
        if target_u64 != self.pos {
            if let Ok(slot) = self.pending_read.get_mut() {
                *slot = None;
            }
        }
        self.pending_seek = Some(target_u64);
        Ok(())
    }

    fn poll_complete(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<u64>> {
        if let Some(target) = self.pending_seek.take() {
            self.pos = target;
        }
        Poll::Ready(Ok(self.pos))
    }
}

/// Synchronous `std::io::{Read, Seek} + symphonia::core::io::MediaSource` adapter
/// for running pure-Rust `symphonia` demuxers inside `spawn_blocking`.
pub struct SyncMediaSourceAdapter {
    stream: AetherSeekableStream,
    rt: tokio::runtime::Handle,
    pos: u64,
}

impl SyncMediaSourceAdapter {
    /// Wrap an [`AetherSeekableStream`] using `rt` to block on chunk reads.
    pub fn new(stream: AetherSeekableStream, rt: tokio::runtime::Handle) -> Self {
        Self { stream, rt, pos: 0 }
    }
}

impl Read for SyncMediaSourceAdapter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.stream.total_size() {
            return Ok(0);
        }
        let chunk = self
            .rt
            .block_on(self.stream.read_range(self.pos, buf.len()))
            .map_err(|e| io::Error::other(e.to_string()))?;
        let n = chunk.len().min(buf.len());
        buf[..n].copy_from_slice(&chunk[..n]);
        self.pos = self.pos.saturating_add(n as u64);
        Ok(n)
    }
}

impl Seek for SyncMediaSourceAdapter {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let total = self.stream.total_size();
        let next: i128 = match pos {
            SeekFrom::Start(p) => i128::from(p),
            SeekFrom::End(delta) => i128::from(total) + i128::from(delta),
            SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot seek before byte 0",
            ));
        }
        self.pos = u64::try_from(next)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek offset overflow"))?;
        Ok(self.pos)
    }
}

impl MediaSource for SyncMediaSourceAdapter {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.stream.total_size())
    }
}
