//! 200px JPEG thumbnail generation and AES-256-GCM sealing (architecture §8.3).

use std::io::Cursor;
use std::path::Path;
use std::time::Duration;

use aether_crypto::{open_thumbnail_v1, seal_thumbnail_v1, KEY_LEN};
use aether_domain::VolumeId;
use image::codecs::jpeg::JpegEncoder;
use image::ImageReader;
use zeroize::Zeroizing;

use crate::MediaError;

/// Maximum thumbnail edge dimension in pixels (architecture §8.3).
pub const THUMBNAIL_MAX_DIM: u32 = 200;

/// Generate a <=200px JPEG thumbnail for an image or video file without writing
/// plaintext thumbnails to disk.
pub async fn generate_jpeg_thumbnail(
    path: &Path,
    mime_hint: &str,
) -> Result<Option<Vec<u8>>, MediaError> {
    let path_owned = path.to_path_buf();
    let mime_owned = mime_hint.to_ascii_lowercase();
    tokio::task::spawn_blocking(move || generate_blocking(&path_owned, &mime_owned))
        .await
        .map_err(|e| MediaError::Image(image::ImageError::IoError(std::io::Error::other(e.to_string()))))?
}

fn generate_blocking(path: &Path, mime_hint: &str) -> Result<Option<Vec<u8>>, MediaError> {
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
    if is_image {
        let img = ImageReader::open(path)?.with_guessed_format()?.decode()?;
        let thumb = img.thumbnail(THUMBNAIL_MAX_DIM, THUMBNAIL_MAX_DIM);
        let rgb = thumb.to_rgb8();
        let mut buf = Vec::new();
        let mut cursor = Cursor::new(&mut buf);
        let encoder = JpegEncoder::new_with_quality(&mut cursor, 78);
        rgb.write_with_encoder(encoder)?;
        return Ok(Some(buf));
    }

    let is_video = mime_hint.starts_with("video/")
        || matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "mkv" | "webm");
    if is_video {
        if let Some(bytes) = extract_video_frame_jpeg(path, "00:00:01") {
            return Ok(Some(bytes));
        }
        if let Some(bytes) = extract_video_frame_jpeg(path, "00:00:00") {
            return Ok(Some(bytes));
        }
    }

    Ok(None)
}

fn extract_video_frame_jpeg(path: &Path, seek_ts: &str) -> Option<Vec<u8>> {
    let mut cmd = crate::bin_resolve::trusted_command("ffmpeg")?;
    cmd.args([
        "-v",
        "error",
        "-ss",
        seek_ts,
        "-i",
    ])
    .arg(path)
    .args([
        "-frames:v",
        "1",
        "-vf",
        "scale='min(200,iw)':'min(200,ih)':force_original_aspect_ratio=decrease",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "pipe:1",
    ])
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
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
    if output.stdout.len() < 32 {
        return None;
    }
    Some(output.stdout)
}

/// Encrypt JPEG thumbnail bytes using Aether chunk key index `999_999` (`"ivB64:ctB64"`).
pub fn seal_thumbnail(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    jpeg_bytes: &[u8],
) -> Result<String, MediaError> {
    Ok(seal_thumbnail_v1(vmk, volume_id, jpeg_bytes)?)
}

/// Decrypt an encrypted `"ivB64:ctB64"` thumbnail payload.
pub fn open_thumbnail(
    vmk: &[u8; KEY_LEN],
    volume_id: &VolumeId,
    sealed: &str,
) -> Result<Zeroizing<Vec<u8>>, MediaError> {
    Ok(open_thumbnail_v1(vmk, volume_id, sealed)?)
}
