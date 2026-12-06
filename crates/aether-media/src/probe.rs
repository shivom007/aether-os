//! Native preflight media container & track probing (architecture §8.3).
//!
//! Uses pure-Rust `image` for raster images, pure-Rust `symphonia` + lightweight
//! ISO-BMFF/EBML box inspection for audio/video containers, and optional runtime
//! `ffprobe` enrichment (without requiring any C build-time dependencies).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use aether_domain::{MediaMetadata, MediaTrack};
use image::ImageReader;
use symphonia::core::codecs::CodecType;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::MediaError;

/// Probe container format, duration, and tracks for `path`, honoring the 16 KiB envelope budget.
pub async fn probe_file(path: &Path, mime_hint: &str) -> Result<Option<MediaMetadata>, MediaError> {
    let path_owned = path.to_path_buf();
    let mime_owned = mime_hint.to_ascii_lowercase();
    tokio::task::spawn_blocking(move || probe_file_blocking(&path_owned, &mime_owned))
        .await
        .map_err(|e| MediaError::Probe(format!("probe join error: {e}")))?
}

fn probe_file_blocking(path: &Path, mime_hint: &str) -> Result<Option<MediaMetadata>, MediaError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let is_image = mime_hint.starts_with("image/")
        || matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
        );
    let is_av = mime_hint.starts_with("video/")
        || mime_hint.starts_with("audio/")
        || matches!(
            ext.as_str(),
            "mp4"
                | "m4v"
                | "mov"
                | "mkv"
                | "webm"
                | "mp3"
                | "wav"
                | "flac"
                | "ogg"
                | "oga"
                | "m4a"
                | "aac"
                | "opus"
        );

    if !is_image && !is_av {
        return Ok(None);
    }

    if is_image {
        if let Ok(reader) = ImageReader::open(path) {
            if let Ok(guessed) = reader.with_guessed_format() {
                let fmt_name = guessed
                    .format()
                    .map(|f| format!("{f:?}").to_ascii_lowercase())
                    .or_else(|| if ext.is_empty() { None } else { Some(ext.clone()) });
                if let Ok((w, h)) = guessed.into_dimensions() {
                    let meta = MediaMetadata {
                        schema_version: 1,
                        container: fmt_name.clone(),
                        duration_seconds: None,
                        tracks: vec![MediaTrack {
                            index: Some(0),
                            kind: "image".into(),
                            codec: fmt_name.unwrap_or_else(|| "image".into()),
                            codec_id: None,
                            codec_token: None,
                            profile: None,
                            language: None,
                            channels: None,
                            channel_layout: None,
                            sample_rate: None,
                            width: Some(w),
                            height: Some(h),
                            frame_rate: None,
                        }],
                    };
                    return Ok(Some(clamp_metadata_budget(meta)?));
                }
            }
        }
        return Ok(None);
    }

    // Audio / Video: combine ffprobe enrichment (if present on PATH) with pure-Rust probing.
    let mut meta = probe_with_symphonia(path, &ext).unwrap_or(MediaMetadata {
        schema_version: 1,
        container: if ext.is_empty() { None } else { Some(ext.clone()) },
        duration_seconds: None,
        tracks: Vec::new(),
    });

    if matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "m4a")
        && !meta.tracks.iter().any(|t| t.kind == "video")
    {
        if let Some(video_tracks) = probe_mp4_video_tracks(path) {
            for vt in video_tracks {
                meta.tracks.push(vt);
            }
        }
    }

    if let Some(ff) = probe_with_ffprobe(path) {
        merge_ffprobe(&mut meta, ff);
    }

    if meta.tracks.is_empty() && meta.duration_seconds.is_none() {
        return Ok(None);
    }
    Ok(Some(clamp_metadata_budget(meta)?))
}

fn clamp_metadata_budget(mut meta: MediaMetadata) -> Result<MediaMetadata, MediaError> {
    while meta.to_json_bounded().is_err() && !meta.tracks.is_empty() {
        meta.tracks.pop();
    }
    if meta.to_json_bounded().is_err() {
        meta.container = meta.container.map(|c| c.chars().take(64).collect());
    }
    Ok(meta)
}

fn codec_type_name(codec: CodecType) -> String {
    let dbg = format!("{codec:?}");
    dbg.trim_start_matches("CODEC_TYPE_")
        .to_ascii_lowercase()
}

fn probe_with_symphonia(path: &Path, ext: &str) -> Option<MediaMetadata> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if !ext.is_empty() {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let format = probed.format;

    let mut max_duration: Option<f64> = None;
    let mut tracks = Vec::new();
    for track in format.tracks() {
        let p = &track.codec_params;
        if let (Some(n_frames), Some(tb)) = (p.n_frames, p.time_base) {
            let secs = tb.calc_time(n_frames).seconds as f64
                + tb.calc_time(n_frames).frac;
            if secs.is_finite() && secs > 0.0 {
                max_duration = Some(max_duration.map_or(secs, |prev| prev.max(secs)));
            }
        } else if let (Some(n_frames), Some(sr)) = (p.n_frames, p.sample_rate) {
            if sr > 0 {
                let secs = n_frames as f64 / f64::from(sr);
                max_duration = Some(max_duration.map_or(secs, |prev| prev.max(secs)));
            }
        }

        let channels = p
            .channels
            .map(|c| u16::try_from(c.count()).unwrap_or(u16::MAX));
        let sample_rate = p.sample_rate.map(f64::from);
        let codec_name = codec_type_name(p.codec);
        let is_audio = sample_rate.is_some()
            || channels.is_some()
            || codec_name.contains("pcm")
            || matches!(
                codec_name.as_str(),
                "aac" | "mp3" | "flac" | "vorbis" | "opus" | "alac"
            );

        tracks.push(MediaTrack {
            index: Some(track.id),
            kind: if is_audio {
                "audio".into()
            } else {
                "other".into()
            },
            codec: codec_name,
            codec_id: None,
            codec_token: None,
            profile: None,
            language: track.language.clone(),
            channels,
            channel_layout: None,
            sample_rate,
            width: None,
            height: None,
            frame_rate: None,
        });
    }

    Some(MediaMetadata {
        schema_version: 1,
        container: if ext.is_empty() { None } else { Some(ext.to_owned()) },
        duration_seconds: max_duration,
        tracks,
    })
}

/// Lightweight pure-Rust ISO-BMFF (MP4/MOV) video track scanner for video dimensions & codec.
fn probe_mp4_video_tracks(path: &Path) -> Option<Vec<MediaTrack>> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let moov = find_box(&mut file, 0, file_len, b"moov")?;
    let mut tracks = Vec::new();
    let mut offset = moov.payload_start;
    while offset + 8 <= moov.end {
        let Some(hdr) = read_box_header(&mut file, offset, moov.end) else {
            break;
        };
        if &hdr.kind == b"trak" {
            if let Some(vt) = parse_mp4_trak(&mut file, hdr.payload_start, hdr.end) {
                tracks.push(vt);
            }
        }
        if hdr.end <= offset {
            break;
        }
        offset = hdr.end;
    }
    if tracks.is_empty() {
        None
    } else {
        Some(tracks)
    }
}

struct Mp4Box {
    kind: [u8; 4],
    payload_start: u64,
    end: u64,
}

fn read_box_header(file: &mut File, pos: u64, limit: u64) -> Option<Mp4Box> {
    if pos + 8 > limit {
        return None;
    }
    file.seek(SeekFrom::Start(pos)).ok()?;
    let mut buf = [0u8; 8];
    file.read_exact(&mut buf).ok()?;
    let size32 = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64;
    let kind = [buf[4], buf[5], buf[6], buf[7]];
    let (header_len, total_size) = if size32 == 1 {
        if pos + 16 > limit {
            return None;
        }
        let mut ext = [0u8; 8];
        file.read_exact(&mut ext).ok()?;
        (16u64, u64::from_be_bytes(ext))
    } else if size32 == 0 {
        (8u64, limit - pos)
    } else {
        (8u64, size32)
    };
    if total_size < header_len || pos + total_size > limit {
        return None;
    }
    Some(Mp4Box {
        kind,
        payload_start: pos + header_len,
        end: pos + total_size,
    })
}

fn find_box(file: &mut File, start: u64, limit: u64, target: &[u8; 4]) -> Option<Mp4Box> {
    let mut pos = start;
    while pos + 8 <= limit {
        let hdr = read_box_header(file, pos, limit)?;
        if &hdr.kind == target {
            return Some(hdr);
        }
        if hdr.end <= pos {
            break;
        }
        pos = hdr.end;
    }
    None
}

fn parse_mp4_trak(file: &mut File, start: u64, limit: u64) -> Option<MediaTrack> {
    let mdia = find_box(file, start, limit, b"mdia")?;
    let hdlr = find_box(file, mdia.payload_start, mdia.end, b"hdlr")?;
    let hdlr_len = usize::try_from((hdlr.end - hdlr.payload_start).min(32)).ok()?;
    if hdlr_len < 12 {
        return None;
    }
    file.seek(SeekFrom::Start(hdlr.payload_start)).ok()?;
    let mut hdlr_buf = vec![0u8; hdlr_len];
    file.read_exact(&mut hdlr_buf).ok()?;
    if &hdlr_buf[8..12] != b"vide" {
        return None;
    }

    let (mut width, mut height) = (None, None);
    if let Some(tkhd) = find_box(file, start, limit, b"tkhd") {
        let len = usize::try_from((tkhd.end - tkhd.payload_start).min(96)).ok()?;
        if len >= 84 {
            file.seek(SeekFrom::Start(tkhd.payload_start)).ok()?;
            let mut tb = vec![0u8; len];
            file.read_exact(&mut tb).ok()?;
            let version = tb[0];
            let dim_off = if version == 1 { 88 } else { 76 };
            if tb.len() >= dim_off + 8 {
                let w = u16::from_be_bytes([tb[dim_off], tb[dim_off + 1]]);
                let h = u16::from_be_bytes([tb[dim_off + 4], tb[dim_off + 5]]);
                if w > 0 && h > 0 {
                    width = Some(u32::from(w));
                    height = Some(u32::from(h));
                }
            }
        }
    }

    let mut codec = "video".to_owned();
    let mut codec_id = None;
    if let Some(minf) = find_box(file, mdia.payload_start, mdia.end, b"minf") {
        if let Some(stbl) = find_box(file, minf.payload_start, minf.end, b"stbl") {
            if let Some(stsd) = find_box(file, stbl.payload_start, stbl.end, b"stsd") {
                if stsd.end - stsd.payload_start >= 16 {
                    file.seek(SeekFrom::Start(stsd.payload_start + 8)).ok()?;
                    let mut entry = [0u8; 8];
                    if file.read_exact(&mut entry).is_ok() {
                        let fourcc = String::from_utf8_lossy(&entry[4..8]).to_string();
                        codec = match fourcc.as_str() {
                            "avc1" | "avc3" => "h264".into(),
                            "hvc1" | "hev1" => "hevc".into(),
                            "vp09" => "vp9".into(),
                            "av01" => "av1".into(),
                            other => other.to_ascii_lowercase(),
                        };
                        codec_id = Some(fourcc);
                    }
                }
            }
        }
    }

    Some(MediaTrack {
        index: None,
        kind: "video".into(),
        codec,
        codec_id,
        codec_token: None,
        profile: None,
        language: None,
        channels: None,
        channel_layout: None,
        sample_rate: None,
        width,
        height,
        frame_rate: None,
    })
}

fn probe_with_ffprobe(path: &Path) -> Option<MediaMetadata> {
    let mut cmd = crate::bin_resolve::trusted_command("ffprobe")?;
    cmd.args([
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Wait: workspace enforces `#![forbid(unsafe_code)]`, and `creation_flags` is safe std API!
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            if !status.success() {
                return None;
            }
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let output = child.wait_with_output().ok()?;
    let root: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let container = root
        .get("format")
        .and_then(|f| f.get("format_name"))
        .and_then(|v| v.as_str())
        .map(|s| s.split(',').next().unwrap_or(s).to_owned());
    let duration_seconds = root
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d >= 0.0);

    let mut tracks = Vec::new();
    if let Some(streams) = root.get("streams").and_then(|s| s.as_array()) {
        for s in streams {
            let codec_type = s
                .get("codec_type")
                .and_then(|v| v.as_str())
                .unwrap_or("other");
            let kind = match codec_type {
                "video" | "audio" => codec_type.to_owned(),
                "subtitle" | "text" => "text".to_owned(),
                _ => "other".to_owned(),
            };
            let codec = s
                .get("codec_name")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_owned();
            let frame_rate = s
                .get("r_frame_rate")
                .and_then(|v| v.as_str())
                .and_then(parse_fraction);
            let sample_rate = s
                .get("sample_rate")
                .and_then(|v| v.as_str())
                .and_then(|n| n.parse::<f64>().ok());

            tracks.push(MediaTrack {
                index: s
                    .get("index")
                    .and_then(|v| v.as_u64())
                    .and_then(|n| u32::try_from(n).ok()),
                kind,
                codec,
                codec_id: s
                    .get("codec_tag_string")
                    .and_then(|v| v.as_str())
                    .filter(|t| *t != "[0][0][0][0]")
                    .map(ToOwned::to_owned),
                codec_token: None,
                profile: s.get("profile").and_then(|v| v.as_str()).map(ToOwned::to_owned),
                language: s
                    .get("tags")
                    .and_then(|t| t.get("language"))
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned),
                channels: s
                    .get("channels")
                    .and_then(|v| v.as_u64())
                    .and_then(|n| u16::try_from(n).ok()),
                channel_layout: s
                    .get("channel_layout")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned),
                sample_rate,
                width: s
                    .get("width")
                    .and_then(|v| v.as_u64())
                    .and_then(|n| u32::try_from(n).ok()),
                height: s
                    .get("height")
                    .and_then(|v| v.as_u64())
                    .and_then(|n| u32::try_from(n).ok()),
                frame_rate,
            });
        }
    }

    Some(MediaMetadata {
        schema_version: 1,
        container,
        duration_seconds,
        tracks,
    })
}

fn parse_fraction(s: &str) -> Option<f64> {
    let (num_s, den_s) = s.split_once('/')?;
    let num: f64 = num_s.parse().ok()?;
    let den: f64 = den_s.parse().ok()?;
    if den > 0.0 && num > 0.0 {
        Some((num / den * 1000.0).round() / 1000.0)
    } else {
        None
    }
}

fn merge_ffprobe(dst: &mut MediaMetadata, ff: MediaMetadata) {
    if ff.container.is_some() {
        dst.container = ff.container;
    }
    if ff.duration_seconds.is_some() {
        dst.duration_seconds = ff.duration_seconds;
    }
    if !ff.tracks.is_empty() {
        dst.tracks = ff.tracks;
    }
}
