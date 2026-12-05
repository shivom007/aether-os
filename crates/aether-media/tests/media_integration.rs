//! Phase 4 integration tests for `aether-media`.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::SeekFrom;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aether_domain::{FileUuid, VolumeId};
use aether_media::{
    generate_jpeg_thumbnail, open_thumbnail, probe_file, seal_thumbnail, AetherSeekableStream,
    CacheKey, ChunkFetcher, ChunkLayout, EncryptedChunkCache, LocalRangeBridge, MediaError,
    NativeMediaSession, PlayerCommand,
};
use async_trait::async_trait;
use image::{ImageBuffer, Rgba};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

struct MockFetcher {
    chunks: HashMap<u32, Vec<u8>>,
    delay: Duration,
    fetches: AtomicUsize,
    cancelled: AtomicUsize,
    log: Mutex<Vec<u32>>,
}

impl MockFetcher {
    fn from_slices(slices: &[Vec<u8>], delay: Duration) -> (ChunkLayout, Arc<Self>) {
        let mut layout_pairs = Vec::with_capacity(slices.len());
        let mut chunks = HashMap::new();
        for (i, data) in slices.iter().enumerate() {
            let idx = i as u32;
            layout_pairs.push((idx, data.len() as u64));
            chunks.insert(idx, data.clone());
        }
        (
            ChunkLayout::new(layout_pairs),
            Arc::new(Self {
                chunks,
                delay,
                fetches: AtomicUsize::new(0),
                cancelled: AtomicUsize::new(0),
                log: Mutex::new(Vec::new()),
            }),
        )
    }
}

#[async_trait]
impl ChunkFetcher for MockFetcher {
    async fn fetch_chunk(
        &self,
        chunk_index: u32,
        cancel: CancellationToken,
    ) -> Result<Zeroizing<Vec<u8>>, MediaError> {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut g) = self.log.lock() {
            g.push(chunk_index);
        }
        if !self.delay.is_zero() {
            tokio::select! {
                _ = cancel.cancelled() => {
                    self.cancelled.fetch_add(1, Ordering::Relaxed);
                    return Err(MediaError::Cancelled);
                }
                _ = tokio::time::sleep(self.delay) => {}
            }
        }
        let bytes = self
            .chunks
            .get(&chunk_index)
            .cloned()
            .ok_or_else(|| MediaError::Stream(format!("missing chunk {chunk_index}")))?;
        Ok(Zeroizing::new(bytes))
    }
}

#[test]
fn encrypted_ssd_cache_roundtrip_tamper_and_lru_eviction() {
    let dir = tempfile::tempdir().unwrap();
    // Cap large enough for 2 small chunks (~50B each), smaller than 3 chunks.
    let cache = EncryptedChunkCache::new(dir.path().to_path_buf(), 130).unwrap();
    let file = FileUuid::new();

    let k0 = CacheKey {
        file_uuid: file,
        version: 1,
        chunk_index: 0,
    };
    let k1 = CacheKey {
        file_uuid: file,
        version: 1,
        chunk_index: 1,
    };
    let k2 = CacheKey {
        file_uuid: file,
        version: 1,
        chunk_index: 2,
    };

    let secret_plain = b"TOP-SECRET-MEDIA-CHUNK-00";
    cache.put(k0, secret_plain).unwrap();
    cache.put(k1, b"TOP-SECRET-MEDIA-CHUNK-01").unwrap();

    // Ensure disk contents do NOT contain plaintext.
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let disk_bytes = std::fs::read(&path).unwrap();
        assert!(
            !disk_bytes
                .windows(secret_plain.len())
                .any(|w| w == secret_plain),
            "cache leaked plaintext onto SSD!"
        );
    }

    // Touch k0 so k1 becomes least recently used.
    assert_eq!(cache.get(k0).unwrap().unwrap().as_slice(), secret_plain);

    // Inserting k2 must evict k1 (LRU), preserving k0.
    cache.put(k2, b"TOP-SECRET-MEDIA-CHUNK-02").unwrap();
    assert!(cache.get(k0).unwrap().is_some());
    assert!(cache.get(k1).unwrap().is_none());
    assert!(cache.get(k2).unwrap().is_some());

    // Tampering a ciphertext file causes authentication rejection & eviction.
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let p = entry.unwrap().path();
        let mut bytes = std::fs::read(&p).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&p, bytes).unwrap();
    }
    assert!(cache.get(k0).unwrap().is_none());
    assert!(cache.get(k2).unwrap().is_none());

    cache.purge();
    assert_eq!(cache.stats().entries, 0);
}

#[tokio::test]
async fn seekable_stream_variable_chunks_ram_ring_and_prefetch_cancel() {
    let lengths = [1000usize, 777, 2048, 512, 1500, 900, 1200, 850];
    let mut slices = Vec::new();
    let mut flat = Vec::new();
    for (idx, &len) in lengths.iter().enumerate() {
        let mut buf = Vec::with_capacity(len);
        for off in 0..len {
            let b = (((idx * 37) + off) & 0xff) as u8;
            buf.push(b);
            flat.push(b);
        }
        slices.push(buf);
    }

    let (layout, fetcher) = MockFetcher::from_slices(&slices, Duration::from_millis(60));
    let cache = Arc::new(EncryptedChunkCache::new_ephemeral(1024 * 1024).unwrap());
    let mut stream = AetherSeekableStream::new(
        FileUuid::new(),
        1,
        layout,
        fetcher.clone(),
        Some(cache),
    );

    // Cross-boundary read spanning chunk 0 + chunk 1 + chunk 2.
    stream.seek(SeekFrom::Start(900)).await.unwrap();
    let mut cross = vec![0u8; 1100];
    stream.read_exact(&mut cross).await.unwrap();
    assert_eq!(cross, flat[900..2000]);

    // Seek immediately to the very last chunk (index 7); any out-of-window
    // lookahead prefetches (3, 4, 5) queued from chunk 2 must be cancelled.
    stream.seek(SeekFrom::End(-300)).await.unwrap();
    let mut tail = vec![0u8; 300];
    stream.read_exact(&mut tail).await.unwrap();
    assert_eq!(tail, flat[flat.len() - 300..]);

    // Re-read inside chunk 7 -> served straight from the 4-chunk RAM ring.
    stream.seek(SeekFrom::End(-150)).await.unwrap();
    let mut tail2 = vec![0u8; 150];
    stream.read_exact(&mut tail2).await.unwrap();
    assert_eq!(tail2, flat[flat.len() - 150..]);

    let stats = stream.stats();
    assert!(stats.ram_hits >= 1);
    assert!(
        stats.prefetches_cancelled >= 1 || fetcher.cancelled.load(Ordering::Relaxed) >= 1,
        "expected out-of-window prefetches to be cancelled on far seek"
    );
}

#[tokio::test]
async fn probe_and_thumbnail_for_png_and_wav() {
    let dir = tempfile::tempdir().unwrap();
    let png_path = dir.path().join("sample.png");
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(480, 320, |x, y| {
        Rgba([(x % 255) as u8, (y % 255) as u8, 128, 255])
    });
    img.save(&png_path).unwrap();

    let png_meta = probe_file(&png_path, "image/png").await.unwrap().unwrap();
    assert_eq!(png_meta.schema_version, 1);
    assert_eq!(png_meta.tracks[0].kind, "image");
    assert_eq!(png_meta.tracks[0].width, Some(480));
    assert_eq!(png_meta.tracks[0].height, Some(320));
    assert!(png_meta.to_json_bounded().is_ok());

    let thumb_jpeg = generate_jpeg_thumbnail(&png_path, "image/png")
        .await
        .unwrap()
        .unwrap();
    assert!(thumb_jpeg.starts_with(&[0xff, 0xd8, 0xff]));

    let vmk = [7u8; 32];
    let vol_id = VolumeId::new();
    let sealed = seal_thumbnail(&vmk, &vol_id, &thumb_jpeg).unwrap();
    let opened = open_thumbnail(&vmk, &vol_id, &sealed).unwrap();
    assert_eq!(opened.as_slice(), thumb_jpeg.as_slice());

    // Write a tiny valid PCM WAV file (1 second, 8000 Hz mono 16-bit).
    let wav_path = dir.path().join("tone.wav");
    write_test_wav(&wav_path, 8000, 1);
    let wav_meta = probe_file(&wav_path, "audio/wav").await.unwrap().unwrap();
    assert_eq!(wav_meta.schema_version, 1);
    assert!(!wav_meta.tracks.is_empty());
    assert_eq!(wav_meta.tracks[0].kind, "audio");
    assert_eq!(wav_meta.tracks[0].sample_rate, Some(8000.0));
}

#[tokio::test]
async fn local_range_bridge_serves_206_and_rejects_bad_token() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpStream;

    let payload: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let slices = vec![
        payload[..1700].to_vec(),
        payload[1700..3600].to_vec(),
        payload[3600..].to_vec(),
    ];
    let (layout, fetcher) = MockFetcher::from_slices(&slices, Duration::ZERO);
    let stream = AetherSeekableStream::new(FileUuid::new(), 1, layout, fetcher, None);
    let bridge = LocalRangeBridge::start(stream, "application/octet-stream".into())
        .await
        .unwrap();

    let url = bridge.url().to_owned();
    let rest = url.strip_prefix("http://").unwrap();
    let (addr, path) = rest.split_once('/').unwrap();

    // Valid range crossing chunk boundary [1500..=3799]
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /{path} HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=1500-3799\r\nConnection: close\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    sock.read_to_end(&mut resp).await.unwrap();
    let split_pos = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let header_str = std::str::from_utf8(&resp[..split_pos]).unwrap();
    let body = &resp[split_pos + 4..];
    assert!(header_str.starts_with("HTTP/1.1 206 Partial Content"));
    assert!(header_str.contains("Content-Range: bytes 1500-3799/5000"));
    assert_eq!(body, &payload[1500..=3799]);

    // Wrong token must return 403 Forbidden
    let mut bad_sock = TcpStream::connect(addr).await.unwrap();
    let bad_req = format!("GET /wrong-token HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    bad_sock.write_all(bad_req.as_bytes()).await.unwrap();
    let mut bad_resp = String::new();
    bad_sock.read_to_string(&mut bad_resp).await.unwrap();
    assert!(bad_resp.starts_with("HTTP/1.1 403 Forbidden"));

    bridge.shutdown();
}

#[tokio::test]
async fn video_playback_and_seek_when_ffmpeg_present() {
    let dir = tempfile::tempdir().unwrap();
    let mp4_path = dir.path().join("clip.mp4");
    let gen = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=320x180:rate=15",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(&mp4_path)
        .status();

    let Ok(status) = gen else {
        // Optional runtime tool absent; skip gracefully.
        return;
    };
    if !status.success() {
        return;
    }

    let meta = probe_file(&mp4_path, "video/mp4").await.unwrap().unwrap();
    assert!(meta.tracks.iter().any(|t| t.kind == "video"));

    let thumb = generate_jpeg_thumbnail(&mp4_path, "video/mp4")
        .await
        .unwrap()
        .unwrap();
    assert!(thumb.starts_with(&[0xff, 0xd8, 0xff]));

    let bytes = std::fs::read(&mp4_path).unwrap();
    let mid = bytes.len() / 2;
    let slices = vec![bytes[..mid].to_vec(), bytes[mid..].to_vec()];
    let (layout, fetcher) = MockFetcher::from_slices(&slices, Duration::ZERO);
    let stream = AetherSeekableStream::new(FileUuid::new(), 1, layout, fetcher, None);

    let session = NativeMediaSession::start(stream, "video/mp4".into(), Some("mp4".into()), Some(meta));
    let mut rx = session.frames_rx();

    // Wait for first live RGBA frame
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            rx.changed().await.unwrap();
            if let Some(ref f) = *rx.borrow() {
                if !f.rgba.is_empty() && f.width > 0 && f.height > 0 {
                    assert_eq!(f.rgba.len(), (f.width * f.height * 4) as usize);
                    break;
                }
            }
        }
    })
    .await
    .unwrap();

    // Seek benchmark budget (<1.5s target)
    let t0 = Instant::now();
    session.send(PlayerCommand::Seek(1.0));
    tokio::time::timeout(Duration::from_millis(1500), async {
        loop {
            rx.changed().await.unwrap();
            if let Some(ref f) = *rx.borrow() {
                if f.position_secs >= 0.9 {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(t0.elapsed() < Duration::from_millis(1500));
    session.stop();
}

fn write_test_wav(path: &std::path::Path, sample_rate: u32, secs: u32) {
    let num_samples = sample_rate * secs;
    let data_bytes = num_samples * 2;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_samples {
        let sample = ((i as f32 * 440.0 * std::f32::consts::TAU / sample_rate as f32).sin()
            * 12000.0) as i16;
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, buf).unwrap();
}
