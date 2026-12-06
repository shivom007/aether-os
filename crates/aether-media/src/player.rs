//! Native media playback sessions (image, pure-Rust Symphonia audio, and video)
//! outputting RGBA8 frames into GPU-ready `watch` channels for `aether-ui`.

use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use aether_domain::MediaMetadata;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::audio_out::{f32le_bytes_to_samples, AudioOutput};
use crate::range_bridge::LocalRangeBridge;
use crate::stream::{AetherSeekableStream, StreamStats, SyncMediaSourceAdapter};
use crate::MediaError;

const AUDIO_CANVAS_W: u32 = 640;
const AUDIO_CANVAS_H: u32 = 240;

/// Control commands sent from the UI to an active [`NativeMediaSession`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlayerCommand {
    /// Start or resume playback.
    Play,
    /// Pause playback.
    Pause,
    /// Flip between playing and paused.
    TogglePlay,
    /// Seek to an absolute timestamp in seconds.
    Seek(f64),
    /// Terminate playback and clean up bridges/decoders.
    Stop,
}

/// Decoded RGBA8 video/audio-visualizer/image frame emitted to the UI.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Tightly packed RGBA8 pixel buffer (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    /// Current playback timestamp in seconds.
    pub position_secs: f64,
    /// Total duration in seconds, if known.
    pub duration_secs: Option<f64>,
    /// Whether playback is actively advancing.
    pub playing: bool,
    /// Active decoder backend identifier (e.g., `pure-rust-image`, `symphonia-native`, `ffmpeg-hwaccel`).
    pub backend: String,
    /// Optional informational banner (e.g., fallback hint).
    pub status_note: Option<String>,
}

/// Active native media playback controller backed by an [`AetherSeekableStream`].
pub struct NativeMediaSession {
    stream: AetherSeekableStream,
    frames_rx: watch::Receiver<Option<DecodedFrame>>,
    cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
    cancel: CancellationToken,
}

impl NativeMediaSession {
    /// Launch a playback session for `stream` (`mime_type`, optional `file_ext`, and optional `metadata`).
    pub fn start(
        stream: AetherSeekableStream,
        mime_type: String,
        file_ext: Option<String>,
        metadata: Option<MediaMetadata>,
    ) -> Self {
        let (frames_tx, frames_rx) = watch::channel(None);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();

        let stream_for_task = stream.clone_handle();
        let tok = cancel.clone();
        let lower_mime = mime_type.to_ascii_lowercase();

        if lower_mime.starts_with("image/") {
            tokio::spawn(run_image_session(stream_for_task, frames_tx, cmd_rx, tok));
        } else if lower_mime.starts_with("audio/") {
            tokio::spawn(run_audio_session(
                stream_for_task,
                file_ext,
                metadata,
                frames_tx,
                cmd_rx,
                tok,
            ));
        } else {
            tokio::spawn(run_video_session(
                stream_for_task,
                lower_mime,
                metadata,
                frames_tx,
                cmd_rx,
                tok,
            ));
        }

        Self {
            stream,
            frames_rx,
            cmd_tx,
            cancel,
        }
    }

    /// Subscribe to decoded RGBA8 frames and transport status updates.
    pub fn frames_rx(&self) -> watch::Receiver<Option<DecodedFrame>> {
        self.frames_rx.clone()
    }

    /// Send a transport command (`Play`, `Pause`, `TogglePlay`, `Seek`, `Stop`).
    pub fn send(&self, cmd: PlayerCommand) {
        if matches!(cmd, PlayerCommand::Stop) {
            self.cancel.cancel();
        }
        let _ = self.cmd_tx.send(cmd);
    }

    /// Snapshot live cache & lookahead prefetch counters on the backing encrypted stream.
    pub fn stream_stats(&self) -> StreamStats {
        self.stream.stats()
    }

    /// Cancel playback and stop any in-flight lookahead prefetches.
    pub fn stop(&self) {
        self.cancel.cancel();
        self.stream.cancel_prefetches();
    }
}

impl Drop for NativeMediaSession {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run_image_session(
    stream: AetherSeekableStream,
    frames_tx: watch::Sender<Option<DecodedFrame>>,
    mut cmd_rx: mpsc::UnboundedReceiver<PlayerCommand>,
    cancel: CancellationToken,
) {
    let total = usize::try_from(stream.total_size()).unwrap_or(0);
    let raw = match stream.read_range(0, total).await {
        Ok(b) => b,
        Err(e) => {
            let _ = frames_tx.send(Some(DecodedFrame {
                width: 0,
                height: 0,
                rgba: Vec::new(),
                position_secs: 0.0,
                duration_secs: None,
                playing: false,
                backend: "pure-rust-image".into(),
                status_note: Some(format!("Failed to load encrypted image: {e}")),
            }));
            return;
        }
    };

    let decoded = tokio::task::spawn_blocking(move || -> Result<(u32, u32, Vec<u8>), MediaError> {
        let img = image::load_from_memory(&raw)?;
        let resized = if img.width() > 2560 || img.height() > 2560 {
            img.thumbnail(2560, 2560)
        } else {
            img
        };
        let rgba = resized.to_rgba8();
        Ok((rgba.width(), rgba.height(), rgba.into_raw()))
    })
    .await;

    match decoded {
        Ok(Ok((width, height, rgba))) => {
            let _ = frames_tx.send(Some(DecodedFrame {
                width,
                height,
                rgba,
                position_secs: 0.0,
                duration_secs: None,
                playing: false,
                backend: "pure-rust-image".into(),
                status_note: None,
            }));
        }
        Ok(Err(e)) => {
            let _ = frames_tx.send(Some(DecodedFrame {
                width: 0,
                height: 0,
                rgba: Vec::new(),
                position_secs: 0.0,
                duration_secs: None,
                playing: false,
                backend: "pure-rust-image".into(),
                status_note: Some(format!("Image decode error: {e}")),
            }));
        }
        Err(_) => {}
    }

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            cmd = cmd_rx.recv() => {
                if matches!(cmd, None | Some(PlayerCommand::Stop)) {
                    break;
                }
            }
        }
    }
}

async fn run_audio_session(
    stream: AetherSeekableStream,
    file_ext: Option<String>,
    metadata: Option<MediaMetadata>,
    frames_tx: watch::Sender<Option<DecodedFrame>>,
    mut cmd_rx: mpsc::UnboundedReceiver<PlayerCommand>,
    cancel: CancellationToken,
) {
    let rt = tokio::runtime::Handle::current();
    let duration_secs = metadata.as_ref().and_then(|m| m.duration_seconds);

    // Bridge async mpsc commands into blocking Symphonia loop via watch/atomics.
    let (seek_tx, mut seek_rx) = tokio::sync::watch::channel::<Option<(u64, f64)>>(None);
    let playing_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let playing_for_cmd = playing_flag.clone();
    let cancel_cmd = cancel.clone();

    tokio::spawn(async move {
        let mut seek_seq = 0u64;
        loop {
            tokio::select! {
                biased;
                _ = cancel_cmd.cancelled() => break,
                cmd = cmd_rx.recv() => match cmd {
                    Some(PlayerCommand::Play) => playing_for_cmd.store(true, std::sync::atomic::Ordering::Relaxed),
                    Some(PlayerCommand::Pause) => playing_for_cmd.store(false, std::sync::atomic::Ordering::Relaxed),
                    Some(PlayerCommand::TogglePlay) => {
                        let prev = playing_for_cmd.load(std::sync::atomic::Ordering::Relaxed);
                        playing_for_cmd.store(!prev, std::sync::atomic::Ordering::Relaxed);
                    }
                    Some(PlayerCommand::Seek(t)) => {
                        seek_seq = seek_seq.wrapping_add(1);
                        let _ = seek_tx.send(Some((seek_seq, t.max(0.0))));
                    }
                    Some(PlayerCommand::Stop) | None => {
                        cancel_cmd.cancel();
                        break;
                    }
                }
            }
        }
    });

    let cancel_worker = cancel.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let adapter = SyncMediaSourceAdapter::new(stream, rt);
        let mss = MediaSourceStream::new(Box::new(adapter), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = file_ext {
            hint.with_extension(&ext);
        }
        let probed = match symphonia::default::get_probe().format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        ) {
            Ok(p) => p,
            Err(e) => {
                let _ = frames_tx.send(Some(render_status_frame(
                    AUDIO_CANVAS_W,
                    AUDIO_CANVAS_H,
                    0.0,
                    duration_secs,
                    false,
                    "symphonia-native",
                    Some(format!("Symphonia probe failed: {e}")),
                    &[0.1; 24],
                )));
                return;
            }
        };

        let mut format = probed.format;
        let Some(track) = format
            .default_track()
            .or_else(|| format.tracks().first())
            .cloned()
        else {
            return;
        };

        let track_id = track.id;
        let time_base = track.codec_params.time_base;
        let est_duration = duration_secs.or_else(|| {
            track
                .codec_params
                .n_frames
                .zip(track.codec_params.sample_rate)
                .filter(|(_, sr)| *sr > 0)
                .map(|(n, sr)| n as f64 / f64::from(sr))
        });

        let mut decoder =
            match symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()) {
                Ok(d) => d,
                Err(e) => {
                    let _ = frames_tx.send(Some(render_status_frame(
                        AUDIO_CANVAS_W,
                        AUDIO_CANVAS_H,
                        0.0,
                        est_duration,
                        false,
                        "symphonia-native",
                        Some(format!("Unsupported audio codec: {e}")),
                        &[0.1; 24],
                    )));
                    return;
                }
            };

        let audio_out = AudioOutput::try_open();
        let mut position_secs = 0.0f64;
        let mut bars = [0.05f32; 24];
        let mut last_seek_seq = 0u64;
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        let _ = frames_tx.send(Some(render_status_frame(
            AUDIO_CANVAS_W,
            AUDIO_CANVAS_H,
            0.0,
            est_duration,
            true,
            "symphonia-native",
            Some("Pure-Rust Symphonia audio stream active".into()),
            &bars,
        )));

        while !cancel_worker.is_cancelled() {
            if let Some((seq, target)) = *seek_rx.borrow_and_update() {
                if seq != last_seek_seq {
                    last_seek_seq = seq;
                    if let Some(ref ao) = audio_out {
                        ao.clear();
                    }
                    let seek_to = SeekTo::Time {
                        time: Time::from(target),
                        track_id: Some(track_id),
                    };
                    if let Ok(seeked) = format.seek(SeekMode::Coarse, seek_to) {
                        decoder.reset();
                        if let Some(tb) = time_base {
                            let t = tb.calc_time(seeked.actual_ts);
                            position_secs = t.seconds as f64 + t.frac;
                        } else {
                            position_secs = target;
                        }
                    }
                    let _ = frames_tx.send(Some(render_status_frame(
                        AUDIO_CANVAS_W,
                        AUDIO_CANVAS_H,
                        position_secs,
                        est_duration,
                        playing_flag.load(std::sync::atomic::Ordering::Relaxed),
                        "symphonia-native",
                        None,
                        &bars,
                    )));
                }
            }

            if !playing_flag.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(ref ao) = audio_out {
                    ao.pause();
                }
                if last_emit.elapsed() >= Duration::from_millis(200) {
                    last_emit = Instant::now();
                    let _ = frames_tx.send(Some(render_status_frame(
                        AUDIO_CANVAS_W,
                        AUDIO_CANVAS_H,
                        position_secs,
                        est_duration,
                        false,
                        "symphonia-native",
                        None,
                        &bars,
                    )));
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }

            let packet = match format.next_packet() {
                Ok(pkt) => pkt,
                Err(SymphoniaError::IoError(ref io_err))
                    if io_err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    playing_flag.store(false, std::sync::atomic::Ordering::Relaxed);
                    let _ = frames_tx.send(Some(render_status_frame(
                        AUDIO_CANVAS_W,
                        AUDIO_CANVAS_H,
                        est_duration.unwrap_or(position_secs),
                        est_duration,
                        false,
                        "symphonia-native",
                        Some("Playback reached end of audio stream".into()),
                        &[0.05; 24],
                    )));
                    continue;
                }
                Err(_) => break,
            };

            if packet.track_id() != track_id {
                continue;
            }

            let pkt_dur_secs = if let Some(tb) = time_base {
                let ts_t = tb.calc_time(packet.ts);
                position_secs = ts_t.seconds as f64 + ts_t.frac;
                let dur_t = tb.calc_time(packet.dur);
                dur_t.seconds as f64 + dur_t.frac
            } else {
                0.02
            };

            if let Ok(decoded) = decoder.decode(&packet) {
                let spec = *decoded.spec();
                let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                sb.copy_interleaved_ref(decoded);
                let samples = sb.samples();
                if !samples.is_empty() {
                    let step = (samples.len() / bars.len()).max(1);
                    for (i, bar) in bars.iter_mut().enumerate() {
                        let start = (i * step).min(samples.len());
                        let end = (start + step).min(samples.len());
                        if start < end {
                            let rms = (samples[start..end].iter().map(|s| s * s).sum::<f32>()
                                / (end - start) as f32)
                                .sqrt();
                            *bar = (*bar * 0.4 + rms.clamp(0.03, 1.0) * 0.6).clamp(0.03, 1.0);
                        }
                    }

                    if let Some(ref ao) = audio_out {
                        let channels = u16::try_from(spec.channels.count().max(1)).unwrap_or(2);
                        let sample_rate = spec.rate;
                        if sample_rate > 0 {
                            ao.play();
                            while ao.queued_chunks() >= 12
                                && !cancel_worker.is_cancelled()
                                && playing_flag.load(std::sync::atomic::Ordering::Relaxed)
                                && !seek_rx.has_changed().unwrap_or(false)
                            {
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            if !cancel_worker.is_cancelled()
                                && playing_flag.load(std::sync::atomic::Ordering::Relaxed)
                                && !seek_rx.has_changed().unwrap_or(false)
                            {
                                ao.append_f32(channels, sample_rate, samples.to_vec());
                            }
                        }
                    }
                }
            }

            if last_emit.elapsed() >= Duration::from_millis(65) {
                last_emit = Instant::now();
                let _ = frames_tx.send(Some(render_status_frame(
                    AUDIO_CANVAS_W,
                    AUDIO_CANVAS_H,
                    position_secs,
                    est_duration,
                    true,
                    "symphonia-native",
                    None,
                    &bars,
                )));
            }

            if audio_out.is_none() {
                let pace_ms = (pkt_dur_secs * 1000.0).clamp(5.0, 45.0) as u64;
                std::thread::sleep(Duration::from_millis(pace_ms));
            }
        }

        if let Some(ref ao) = audio_out {
            ao.stop();
        }
    })
    .await;
}

async fn run_video_session(
    stream: AetherSeekableStream,
    mime_type: String,
    metadata: Option<MediaMetadata>,
    frames_tx: watch::Sender<Option<DecodedFrame>>,
    mut cmd_rx: mpsc::UnboundedReceiver<PlayerCommand>,
    cancel: CancellationToken,
) {
    let bridge = match LocalRangeBridge::start(stream.clone_handle(), mime_type).await {
        Ok(b) => b,
        Err(e) => {
            let _ = frames_tx.send(Some(render_status_frame(
                640,
                360,
                0.0,
                metadata.as_ref().and_then(|m| m.duration_seconds),
                false,
                "ffmpeg-hwaccel",
                Some(format!("Range bridge bind failed: {e}")),
                &[0.1; 24],
            )));
            return;
        }
    };

    let (src_w, src_h, fps, meta_dur) = extract_video_geometry(metadata.as_ref(), bridge.url()).await;
    let target_w = ((src_w.unwrap_or(640).min(960) / 2).max(16)) * 2;
    let raw_h = match (src_w, src_h) {
        (Some(w), Some(h)) if w > 0 => (u64::from(h) * u64::from(target_w) / u64::from(w)) as u32,
        _ => 360,
    };
    let target_h = ((raw_h / 2).max(16)) * 2;

    let audio_out = AudioOutput::try_open().map(Arc::new);
    let mut hwaccel = tokio::task::spawn_blocking(preferred_video_hwaccel)
        .await
        .unwrap_or("auto");
    let mut pos_secs = 0.0f64;
    let mut playing = true;
    let frame_step = if fps > 0.5 && fps <= 240.0 {
        1.0 / fps
    } else {
        1.0 / 24.0
    };

    loop {
        if cancel.is_cancelled() {
            break;
        }

        if !playing {
            if let Some(ref ao) = audio_out {
                ao.pause();
            }
            let _ = frames_tx.send(Some(render_paused_or_keep_frame(
                &frames_tx,
                target_w,
                target_h,
                pos_secs,
                meta_dur,
            )));
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                cmd = cmd_rx.recv() => match cmd {
                    Some(PlayerCommand::Play | PlayerCommand::TogglePlay) => playing = true,
                    Some(PlayerCommand::Pause) => {}
                    Some(PlayerCommand::Seek(t)) => {
                        pos_secs = clamp_seek(t, meta_dur);
                        playing = true;
                    }
                    Some(PlayerCommand::Stop) | None => break,
                }
            }
            continue;
        }

        if let Some(ref ao) = audio_out {
            ao.pause();
            ao.clear();
        }

        let Some(mut video_child) =
            spawn_ffmpeg_decoder(bridge.url(), pos_secs, target_w, target_h, hwaccel)
        else {
            let _ = frames_tx.send(Some(render_status_frame(
                target_w,
                target_h,
                pos_secs,
                meta_dur,
                false,
                "ffmpeg-unavailable",
                Some("ffmpeg not found on PATH; encrypted stream & metadata remain ready".into()),
                &[0.12; 24],
            )));
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                cmd = cmd_rx.recv() => {
                    if matches!(cmd, None | Some(PlayerCommand::Stop)) {
                        break;
                    }
                }
            }
            continue;
        };

        let Some(stdout) = video_child.stdout.take() else {
            let _ = video_child.kill();
            let _ = video_child.wait();
            break;
        };

        let mut audio_child = audio_out
            .as_ref()
            .and_then(|_| spawn_ffmpeg_audio_decoder(bridge.url(), pos_secs));
        let audio_stdout = audio_child.as_mut().and_then(|c| c.stdout.take());

        let frame_cancel = CancellationToken::new();
        let frame_cancel_reader = frame_cancel.clone();
        let frame_bytes = (target_w as usize) * (target_h as usize) * 4;
        let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<u8>>(4);

        let reader_handle = tokio::task::spawn_blocking(move || {
            let mut reader = std::io::BufReader::new(stdout);
            let mut buf = vec![0u8; frame_bytes];
            while !frame_cancel_reader.is_cancelled() {
                if reader.read_exact(&mut buf).is_err() {
                    break;
                }
                if frame_tx.blocking_send(buf.clone()).is_err() {
                    break;
                }
            }
        });

        let audio_reader_handle = match (audio_stdout, audio_out.as_ref().map(Arc::clone)) {
            (Some(a_stdout), Some(ao)) => {
                let audio_cancel = frame_cancel.clone();
                Some(tokio::task::spawn_blocking(move || {
                    const CHUNK_BYTES: usize = 15_360; // 40ms @ 48 kHz stereo f32le
                    let mut reader = std::io::BufReader::new(a_stdout);
                    let mut buf = vec![0u8; CHUNK_BYTES];
                    while !audio_cancel.is_cancelled() {
                        let read_bytes = read_chunk_up_to(&mut reader, &mut buf);
                        let aligned = (read_bytes / 8) * 8;
                        if aligned == 0 {
                            break;
                        }
                        let samples = f32le_bytes_to_samples(&buf[..aligned]);
                        while ao.queued_chunks() >= 12 && !audio_cancel.is_cancelled() {
                            std::thread::sleep(Duration::from_millis(15));
                        }
                        if audio_cancel.is_cancelled() {
                            break;
                        }
                        ao.append_f32(2, 48_000, samples);
                    }
                }))
            }
            _ => None,
        };

        let mut restart_playback = false;
        let mut audio_started = false;
        let mut frames_received = 0u64;
        let backend_label = if hwaccel == "cuda" {
            "ffmpeg-cuda"
        } else {
            "ffmpeg-hwaccel"
        };
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    if let Some(ref ao) = audio_out {
                        ao.pause();
                        ao.clear();
                    }
                    frame_cancel.cancel();
                    break;
                }
                cmd = cmd_rx.recv() => match cmd {
                    Some(PlayerCommand::Pause | PlayerCommand::TogglePlay) => {
                        playing = false;
                        if let Some(ref ao) = audio_out {
                            ao.pause();
                            ao.clear();
                        }
                        frame_cancel.cancel();
                        restart_playback = true;
                        break;
                    }
                    Some(PlayerCommand::Play) => {}
                    Some(PlayerCommand::Seek(t)) => {
                        pos_secs = clamp_seek(t, meta_dur);
                        if let Some(ref ao) = audio_out {
                            ao.pause();
                            ao.clear();
                        }
                        frame_cancel.cancel();
                        restart_playback = true;
                        break;
                    }
                    Some(PlayerCommand::Stop) | None => {
                        if let Some(ref ao) = audio_out {
                            ao.pause();
                            ao.clear();
                        }
                        cancel.cancel();
                        frame_cancel.cancel();
                        break;
                    }
                },
                maybe_rgba = frame_rx.recv() => match maybe_rgba {
                    Some(rgba) => {
                        frames_received += 1;
                        if !audio_started {
                            audio_started = true;
                            if let Some(ref ao) = audio_out {
                                ao.play();
                            }
                        }
                        pos_secs += frame_step;
                        let _ = frames_tx.send(Some(DecodedFrame {
                            width: target_w,
                            height: target_h,
                            rgba,
                            position_secs: pos_secs,
                            duration_secs: meta_dur,
                            playing: true,
                            backend: backend_label.to_owned(),
                            status_note: None,
                        }));
                    }
                    None => {
                        if let Some(ref ao) = audio_out {
                            ao.pause();
                            ao.clear();
                        }
                        if frames_received == 0 && hwaccel == "cuda" {
                            tracing::info!(
                                "CUDA video decode produced no frames; falling back to auto hwaccel"
                            );
                            hwaccel = "auto";
                            restart_playback = true;
                            break;
                        }
                        playing = false;
                        let _ = frames_tx.send(Some(render_paused_or_keep_frame(
                            &frames_tx,
                            target_w,
                            target_h,
                            pos_secs,
                            meta_dur,
                        )));
                        restart_playback = true;
                        break;
                    }
                }
            }
        }

        frame_cancel.cancel();
        let _ = video_child.kill();
        let _ = video_child.wait();
        if let Some(mut ac) = audio_child {
            let _ = ac.kill();
            let _ = ac.wait();
        }
        let _ = reader_handle.await;
        if let Some(handle) = audio_reader_handle {
            let _ = handle.await;
        }
        if !restart_playback || cancel.is_cancelled() {
            break;
        }
    }

    if let Some(ref ao) = audio_out {
        ao.stop();
    }
    bridge.shutdown();
}

fn clamp_seek(t: f64, duration: Option<f64>) -> f64 {
    let clamped = t.max(0.0);
    match duration {
        Some(d) if d > 0.1 => clamped.min((d - 0.1).max(0.0)),
        _ => clamped,
    }
}

fn render_paused_or_keep_frame(
    frames_tx: &watch::Sender<Option<DecodedFrame>>,
    w: u32,
    h: u32,
    pos_secs: f64,
    dur: Option<f64>,
) -> DecodedFrame {
    if let Some(mut existing) = frames_tx.borrow().clone() {
        existing.position_secs = pos_secs;
        existing.playing = false;
        return existing;
    }
    render_status_frame(w, h, pos_secs, dur, false, "ffmpeg-hwaccel", None, &[0.08; 24])
}

fn configure_background_stdio(cmd: &mut std::process::Command) {
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn preferred_video_hwaccel() -> &'static str {
    static HWACCEL: OnceLock<&'static str> = OnceLock::new();
    HWACCEL.get_or_init(|| {
        let Some(mut smi) = crate::bin_resolve::trusted_command("nvidia-smi") else {
            return "auto";
        };
        smi.arg("-L");
        configure_background_stdio(&mut smi);
        let has_nvidia = smi.output().is_ok_and(|o| o.status.success());
        if !has_nvidia {
            return "auto";
        }

        let Some(mut ff) = crate::bin_resolve::trusted_command("ffmpeg") else {
            return "auto";
        };
        ff.args(["-hide_banner", "-hwaccels"]);
        configure_background_stdio(&mut ff);
        let has_cuda = ff.output().is_ok_and(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .any(|line| line.trim() == "cuda")
        });
        if has_cuda {
            tracing::info!("Selected NVIDIA CUDA hardware video decoding");
            "cuda"
        } else {
            "auto"
        }
    })
}

fn spawn_ffmpeg_decoder(
    url: &str,
    seek_secs: f64,
    target_w: u32,
    target_h: u32,
    hwaccel: &str,
) -> Option<std::process::Child> {
    let mut cmd = crate::bin_resolve::trusted_command("ffmpeg")?;
    cmd.args([
        "-v",
        "error",
        "-hwaccel",
        hwaccel,
        "-ss",
        &format!("{seek_secs:.3}"),
        "-re",
        "-i",
        url,
        "-vf",
        &format!("scale={target_w}:{target_h}"),
        "-pix_fmt",
        "rgba",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    configure_background_stdio(&mut cmd);
    cmd.spawn().ok()
}

fn spawn_ffmpeg_audio_decoder(url: &str, seek_secs: f64) -> Option<std::process::Child> {
    let mut cmd = crate::bin_resolve::trusted_command("ffmpeg")?;
    cmd.args([
        "-v",
        "error",
        "-ss",
        &format!("{seek_secs:.3}"),
        "-i",
        url,
        "-vn",
        "-ac",
        "2",
        "-ar",
        "48000",
        "-f",
        "f32le",
        "pipe:1",
    ]);
    configure_background_stdio(&mut cmd);
    cmd.spawn().ok()
}

fn read_chunk_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> usize {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    total
}

fn parse_ffprobe_fps(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val = if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num: f64 = num_s.trim().parse().ok()?;
        let den: f64 = den_s.trim().parse().ok()?;
        if den <= 0.0 {
            return None;
        }
        num / den
    } else {
        trimmed.parse().ok()?
    };
    if val.is_finite() && (0.5..=240.0).contains(&val) {
        Some(val)
    } else {
        None
    }
}

async fn extract_video_geometry(
    metadata: Option<&MediaMetadata>,
    bridge_url: &str,
) -> (Option<u32>, Option<u32>, f64, Option<f64>) {
    if let Some(meta) = metadata {
        if let Some(v) = meta.tracks.iter().find(|t| t.kind == "video") {
            if v.width.is_some() && v.height.is_some() {
                return (
                    v.width,
                    v.height,
                    v.frame_rate.unwrap_or(24.0),
                    meta.duration_seconds,
                );
            }
        }
    }

    let url_c = bridge_url.to_owned();
    tokio::task::spawn_blocking(move || {
        let Some(mut cmd) = crate::bin_resolve::trusted_command("ffprobe") else {
            return (None, None, 24.0, None);
        };
        cmd.args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            &url_c,
        ]);
        configure_background_stdio(&mut cmd);

        let Ok(out) = cmd.output() else {
            return (None, None, 24.0, None);
        };
        let Ok(root) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
            return (None, None, 24.0, None);
        };
        let dur = root
            .get("format")
            .and_then(|f| f.get("duration"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok());
        if let Some(streams) = root.get("streams").and_then(|s| s.as_array()) {
            for s in streams {
                if s.get("codec_type").and_then(|v| v.as_str()) == Some("video") {
                    let w = s
                        .get("width")
                        .and_then(|v| v.as_u64())
                        .and_then(|n| u32::try_from(n).ok());
                    let h = s
                        .get("height")
                        .and_then(|v| v.as_u64())
                        .and_then(|n| u32::try_from(n).ok());
                    let fps = s
                        .get("avg_frame_rate")
                        .and_then(|v| v.as_str())
                        .and_then(parse_ffprobe_fps)
                        .or_else(|| {
                            s.get("r_frame_rate")
                                .and_then(|v| v.as_str())
                                .and_then(parse_ffprobe_fps)
                        })
                        .unwrap_or(24.0);
                    return (w, h, fps, dur);
                }
            }
        }
        (None, None, 24.0, dur)
    })
    .await
    .unwrap_or((None, None, 24.0, None))
}

#[allow(clippy::too_many_arguments)]
fn render_status_frame(
    width: u32,
    height: u32,
    position_secs: f64,
    duration_secs: Option<f64>,
    playing: bool,
    backend: &str,
    status_note: Option<String>,
    bars: &[f32; 24],
) -> DecodedFrame {
    let w = width.max(16) as usize;
    let h = height.max(16) as usize;
    let mut rgba = vec![0u8; w * h * 4];

    // Dark telemetry background
    for px in rgba.chunks_exact_mut(4) {
        px[0] = 14;
        px[1] = 20;
        px[2] = 32;
        px[3] = 255;
    }

    // Equalizer bars centered vertically
    let bar_slot = (w / (bars.len() + 2)).max(4);
    let bar_w = (bar_slot * 2 / 3).max(2);
    let max_bar_h = (h * 3 / 5).max(8);
    let baseline = (h * 4 / 5).min(h - 4);

    for (idx, level) in bars.iter().enumerate() {
        let x0 = bar_slot + idx * bar_slot;
        let bh = ((*level * max_bar_h as f32) as usize).clamp(4, max_bar_h);
        let y0 = baseline.saturating_sub(bh);
        for y in y0..baseline {
            for x in x0..(x0 + bar_w).min(w) {
                let off = (y * w + x) * 4;
                rgba[off] = 56;
                rgba[off + 1] = 189;
                rgba[off + 2] = 248;
                rgba[off + 3] = 255;
            }
        }
    }

    DecodedFrame {
        width: width.max(16),
        height: height.max(16),
        rgba,
        position_secs,
        duration_secs,
        playing,
        backend: backend.to_owned(),
        status_note,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_ffprobe_fps;

    #[test]
    fn parse_ffprobe_fps_handles_fractions_decimals_and_invalid_values() {
        let ntsc = parse_ffprobe_fps("30000/1001").expect("valid NTSC fraction");
        assert!((ntsc - 29.970_029_97).abs() < 1e-4);
        assert_eq!(parse_ffprobe_fps("60/1"), Some(60.0));
        assert_eq!(parse_ffprobe_fps("24"), Some(24.0));
        assert_eq!(parse_ffprobe_fps("0/0"), None);
        assert_eq!(parse_ffprobe_fps("30/0"), None);
        assert_eq!(parse_ffprobe_fps("-5"), None);
        assert_eq!(parse_ffprobe_fps("1000/1"), None);
        assert_eq!(parse_ffprobe_fps(""), None);
    }
}
