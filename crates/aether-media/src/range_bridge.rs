//! Authenticated localhost HTTP/1.1 Range bridge over `AetherSeekableStream`.
//!
//! Feeds zero-disk decrypted media bytes directly into native decoders (such as
//! OS-hardware-accelerated `ffmpeg`) with full `206 Partial Content` seeking.

use std::sync::Arc;

use rand::{rngs::OsRng, RngCore};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use crate::stream::AetherSeekableStream;
use crate::MediaError;

const RANGE_READ_FRAME: usize = 256 * 1024;

/// Localhost-only HTTP/1.1 Range server authenticated by a per-session 128-bit token.
pub struct LocalRangeBridge {
    url: String,
    cancel: CancellationToken,
}

impl LocalRangeBridge {
    /// Bind on `127.0.0.1:0` and serve `stream` on `/<random_token>`.
    pub async fn start(stream: AetherSeekableStream, mime_type: String) -> Result<Self, MediaError> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let mut token_bytes = [0u8; 16];
        OsRng.fill_bytes(&mut token_bytes);
        let token = hex_encode(&token_bytes);
        let url = format!("http://{addr}/{token}");
        let expected_path = format!("/{token}");

        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        let stream_arc = Arc::new(stream);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel_bg.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else {
                            break;
                        };
                        let path_c = expected_path.clone();
                        let mime_c = mime_type.clone();
                        let st = stream_arc.clone_handle();
                        let tok = cancel_bg.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(socket, &path_c, &mime_c, st, tok).await;
                        });
                    }
                }
            }
        });

        Ok(Self { url, cancel })
    }

    /// Authenticated localhost URL for this session (`http://127.0.0.1:<port>/<token>`).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Stop accepting requests and cancel active bridge streams.
    pub fn shutdown(&self) {
        self.cancel.cancel();
    }
}

impl Drop for LocalRangeBridge {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn handle_connection(
    socket: TcpStream,
    expected_path: &str,
    mime_type: &str,
    stream: AetherSeekableStream,
    cancel: CancellationToken,
) -> Result<(), MediaError> {
    let (read_half, mut write_half) = socket.into_split();
    let mut reader = BufReader::new(read_half);

    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line).await?;
    if n == 0 {
        return Ok(());
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("");
    let req_path = raw_target.split('?').next().unwrap_or(raw_target);

    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range_header = Some(val.trim().to_owned());
            }
        }
    }

    if req_path != expected_path {
        let body = b"forbidden";
        let resp = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        write_half.write_all(resp.as_bytes()).await?;
        write_half.write_all(body).await?;
        return Ok(());
    }

    if method != "GET" && method != "HEAD" {
        let resp = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        write_half.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let total = stream.total_size();
    if total == 0 {
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime_type}\r\nAccept-Ranges: bytes\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        write_half.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let (status_line, start, end, extra_range_hdr) = if let Some(raw_range) = range_header {
        let Some((s, e)) = parse_http_range(&raw_range, total) else {
            let resp = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            write_half.write_all(resp.as_bytes()).await?;
            return Ok(());
        };
        (
            "HTTP/1.1 206 Partial Content",
            s,
            e,
            format!("Content-Range: bytes {s}-{e}/{total}\r\n"),
        )
    } else {
        ("HTTP/1.1 200 OK", 0, total - 1, String::new())
    };

    let content_len = end - start + 1;
    let headers = format!(
        "{status_line}\r\nContent-Type: {mime_type}\r\nAccept-Ranges: bytes\r\n{extra_range_hdr}Content-Length: {content_len}\r\nConnection: close\r\n\r\n"
    );

    if method == "HEAD" {
        write_half.write_all(headers.as_bytes()).await?;
        let _ = write_half.flush().await;
        return Ok(());
    }

    let first_to_read = (content_len as usize).min(RANGE_READ_FRAME);
    let first_chunk = match stream.read_range(start, first_to_read).await {
        Ok(chunk) => chunk,
        Err(err) => {
            tracing::warn!(error = %err, offset = start, "Range bridge failed reading initial frame");
            let body = format!("Upstream stream read failed: {err}");
            let err_headers = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = write_half.write_all(err_headers.as_bytes()).await;
            let _ = write_half.write_all(body.as_bytes()).await;
            let _ = write_half.flush().await;
            return Err(err);
        }
    };

    write_half.write_all(headers.as_bytes()).await?;
    if first_chunk.is_empty() {
        let _ = write_half.flush().await;
        return Ok(());
    }
    write_half.write_all(&first_chunk).await?;

    let mut cursor = start.saturating_add(first_chunk.len() as u64);
    while cursor <= end && !cancel.is_cancelled() {
        let remaining = (end - cursor + 1) as usize;
        let to_read = remaining.min(RANGE_READ_FRAME);
        let chunk = stream.read_range(cursor, to_read).await?;
        if chunk.is_empty() {
            break;
        }
        write_half.write_all(&chunk).await?;
        cursor = cursor.saturating_add(chunk.len() as u64);
    }
    let _ = write_half.flush().await;
    Ok(())
}

fn parse_http_range(header: &str, total: u64) -> Option<(u64, u64)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (left, right) = first.split_once('-')?;

    if left.is_empty() {
        let suffix_len: u64 = right.parse().ok()?;
        if suffix_len == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix_len);
        return Some((start, total - 1));
    }

    let start: u64 = left.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if right.is_empty() {
        total - 1
    } else {
        let parsed_end: u64 = right.parse().ok()?;
        if parsed_end < start {
            return None;
        }
        parsed_end.min(total - 1)
    };
    Some((start, end))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}
