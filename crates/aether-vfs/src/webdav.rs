//! Token-authenticated localhost RFC 4918 WebDAV server exposing an unlocked
//! [`AetherVfs`] volume as a mountable native OS drive (`127.0.0.1:<port>/<token>/`).

use std::sync::Arc;
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use rand::{rngs::OsRng, RngCore};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::fs::AetherVfs;
use crate::inode::{VfsAttr, VfsNodeKind};
use crate::VfsError;

const READ_FRAME_BYTES: usize = 256 * 1024;
const MAX_PUT_BYTES: usize = 256 * 1024 * 1024;
const MAX_XML_BODY_BYTES: usize = 1024 * 1024;
const MAX_WEBDAV_CONNS: usize = 64;
const MAX_HEADER_LINE_BYTES: usize = 8192;
const MAX_HEADERS: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Running localhost WebDAV server handle for a mounted volume.
pub struct LocalWebDavServer {
    endpoint_url: String,
    vfs: Arc<AetherVfs>,
    cancel: CancellationToken,
}

impl LocalWebDavServer {
    /// Start an authenticated WebDAV server bound to `127.0.0.1:0`.
    pub async fn start(vfs: Arc<AetherVfs>) -> Result<Self, VfsError> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let mut token_bytes = [0u8; 16];
        OsRng.fill_bytes(&mut token_bytes);
        let token = hex_encode(&token_bytes);
        let endpoint_url = format!("http://{addr}/{token}");
        let prefix = format!("/{token}");

        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        let vfs_bg = Arc::clone(&vfs);
        let bound_port = addr.port();
        let sem = Arc::new(Semaphore::new(MAX_WEBDAV_CONNS));

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel_bg.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else {
                            break;
                        };
                        let Ok(permit) = sem.clone().try_acquire_owned() else {
                            drop(socket);
                            continue;
                        };
                        let vfs_c = Arc::clone(&vfs_bg);
                        let pfx_c = prefix.clone();
                        let tok = cancel_bg.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = handle_connection(socket, bound_port, &pfx_c, vfs_c, tok).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            endpoint_url,
            vfs,
            cancel,
        })
    }

    /// Authenticated WebDAV root URL (`http://127.0.0.1:<port>/<token>`).
    pub fn endpoint_url(&self) -> &str {
        &self.endpoint_url
    }

    /// Stop serving requests and purge cached dentries/staging files.
    pub async fn shutdown(&self) {
        self.cancel.cancel();
        self.vfs.purge_caches().await;
    }

    /// Signal synchronous shutdown without awaiting async cleanup (used by `Drop`).
    pub fn cancel_sync(&self) {
        self.cancel.cancel();
        self.vfs.staging().purge();
    }
}

impl Drop for LocalWebDavServer {
    fn drop(&mut self) {
        self.cancel_sync();
    }
}

fn is_discovery_root_path(path_only: &str) -> bool {
    path_only == "/"
        || path_only == "*"
        || path_only.eq_ignore_ascii_case("/DavWWWRoot")
        || path_only.eq_ignore_ascii_case("/DavWWWRoot/")
}

fn is_loopback_webdav_host(raw: &str, expected_port: u16) -> bool {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                == Some(expected_port);
    }
    let (host, port_opt) = if let Some((h, p)) = trimmed.rsplit_once(':') {
        match p.parse::<u16>() {
            Ok(port) => (h, Some(port)),
            Err(_) => return false,
        }
    } else if let Some((h, p)) = trimmed.rsplit_once('@') {
        // Windows WebClient UNC Host format: `127.0.0.1@54321`
        match p.parse::<u16>() {
            Ok(port) => (h, Some(port)),
            Err(_) => return false,
        }
    } else {
        (trimmed, None)
    };
    if let Some(port) = port_opt {
        if port != expected_port {
            return false;
        }
    }
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

async fn read_bounded_line(
    reader: &mut BufReader<OwnedReadHalf>,
) -> Result<Option<String>, std::io::Error> {
    let mut buf = Vec::with_capacity(256);
    loop {
        let chunk = match tokio::time::timeout(IO_TIMEOUT, reader.fill_buf()).await {
            Ok(res) => res?,
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "WebDAV read timeout",
                ))
            }
        };
        if chunk.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            if buf.len() + pos + 1 > MAX_HEADER_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "header line too large",
                ));
            }
            buf.extend_from_slice(&chunk[..=pos]);
            reader.consume(pos + 1);
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if buf.len() + chunk.len() > MAX_HEADER_LINE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "header line too large",
            ));
        }
        let n = chunk.len();
        buf.extend_from_slice(chunk);
        reader.consume(n);
    }
}

async fn handle_connection(
    socket: TcpStream,
    bound_port: u16,
    prefix: &str,
    vfs: Arc<AetherVfs>,
    cancel: CancellationToken,
) -> Result<(), VfsError> {
    let _ = socket.set_nodelay(true);
    let (read_half, mut write_half) = socket.into_split();
    let mut reader = BufReader::new(read_half);

    while !cancel.is_cancelled() {
        let mut request_line = match read_bounded_line(&mut reader).await {
            Ok(Some(l)) => l,
            Ok(None) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                write_simple(
                    &mut write_half,
                    "431 Request Header Fields Too Large",
                    b"header too large",
                    "close",
                )
                .await?;
                let _ = write_half.flush().await;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        // Tolerate stray CRLF before next keep-alive request
        while request_line.trim().is_empty() {
            request_line = match read_bounded_line(&mut reader).await {
                Ok(Some(l)) => l,
                Ok(None) => return Ok(()),
                Err(e) => return Err(e.into()),
            };
        }

        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let raw_target = parts.next().unwrap_or("");
        let version = parts.next().unwrap_or("HTTP/1.1");
        let path_only = raw_target.split('?').next().unwrap_or(raw_target).to_owned();

        let mut content_length = 0usize;
        let mut is_chunked = false;
        let mut expect_continue = false;
        let mut depth_one = true; // RFC 4918 default Depth for PROPFIND is infinity unless 0
        let mut range_header: Option<String> = None;
        let mut host_header: Option<String> = None;
        let mut header_count = 0usize;
        let mut wants_close = version.eq_ignore_ascii_case("HTTP/1.0");

        loop {
            let line = match read_bounded_line(&mut reader).await {
                Ok(Some(l)) => l,
                Ok(None) => {
                    wants_close = true;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    write_simple(
                        &mut write_half,
                        "431 Request Header Fields Too Large",
                        b"header too large",
                        "close",
                    )
                    .await?;
                    let _ = write_half.flush().await;
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            header_count += 1;
            if header_count > MAX_HEADERS {
                write_simple(
                    &mut write_half,
                    "431 Request Header Fields Too Large",
                    b"too many headers",
                    "close",
                )
                .await?;
                let _ = write_half.flush().await;
                return Ok(());
            }
            if let Some((name, val)) = trimmed.split_once(':') {
                let k = name.trim();
                let v = val.trim();
                if k.eq_ignore_ascii_case("host") {
                    host_header = Some(v.to_owned());
                } else if k.eq_ignore_ascii_case("content-length") {
                    content_length = v.parse::<usize>().unwrap_or(0);
                } else if k.eq_ignore_ascii_case("transfer-encoding") {
                    if v.to_ascii_lowercase().contains("chunked") {
                        is_chunked = true;
                    }
                } else if k.eq_ignore_ascii_case("expect") {
                    if v.to_ascii_lowercase().contains("100-continue") {
                        expect_continue = true;
                    }
                } else if k.eq_ignore_ascii_case("depth") {
                    depth_one = !v.eq_ignore_ascii_case("0");
                } else if k.eq_ignore_ascii_case("range") {
                    range_header = Some(v.to_owned());
                } else if k.eq_ignore_ascii_case("connection") {
                    if v.eq_ignore_ascii_case("close") {
                        wants_close = true;
                    } else if v.eq_ignore_ascii_case("keep-alive") {
                        wants_close = false;
                    }
                }
            }
        }

        if let Some(ref host) = host_header {
            if !is_loopback_webdav_host(host, bound_port) {
                write_simple(&mut write_half, "403 Forbidden", b"forbidden host", "close").await?;
                let _ = write_half.flush().await;
                break;
            }
        } else if version.eq_ignore_ascii_case("HTTP/1.1") {
            write_simple(&mut write_half, "400 Bad Request", b"missing host", "close").await?;
            let _ = write_half.flush().await;
            break;
        }

        let conn_hdr = if wants_close { "close" } else { "keep-alive" };

        // Windows WebClient probes "/" or "/DavWWWRoot" with OPTIONS and root PROPFIND (Depth: 0)
        // before accessing "/<token>/...". Never reveal vault contents or tokens on these probes.
        if is_discovery_root_path(&path_only) {
            if method == "OPTIONS" {
                tracing::debug!(method = "OPTIONS", scope = "root", status = 200);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nDAV: 1, 2\r\nMS-Author-Via: DAV\r\nAllow: OPTIONS, PROPFIND, PROPPATCH, GET, HEAD, PUT, DELETE, MKCOL, LOCK, UNLOCK\r\nPublic: OPTIONS, PROPFIND, PROPPATCH, GET, HEAD, PUT, DELETE, MKCOL, LOCK, UNLOCK\r\nContent-Length: 0\r\nConnection: {conn_hdr}\r\n\r\n"
                );
                write_half.write_all(resp.as_bytes()).await?;
                write_half.flush().await?;
                if wants_close {
                    break;
                }
                continue;
            }
            if method == "PROPFIND" {
                if expect_continue {
                    write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
                    write_half.flush().await?;
                }
                let _ = read_request_body(&mut reader, content_length, is_chunked, MAX_XML_BODY_BYTES).await;
                let now_str = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT");
                let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
                let href = if path_only == "*" { "/" } else { path_only.as_str() };
                let xml = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>{}</d:href><d:propstat><d:prop><d:displayname>Aether</d:displayname><d:resourcetype><d:collection/></d:resourcetype><d:creationdate>{now_iso}</d:creationdate><d:getlastmodified>{now_str}</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#,
                    xml_escape(href)
                );
                tracing::debug!(method = "PROPFIND", scope = "root", status = 207);
                let hdr = format!(
                    "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                    xml.len()
                );
                write_half.write_all(hdr.as_bytes()).await?;
                write_half.write_all(xml.as_bytes()).await?;
                write_half.flush().await?;
                if wants_close {
                    break;
                }
                continue;
            }
        }

        let Some((used_dav_root, rel_raw)) = strip_prefix_path(&path_only, prefix) else {
            tracing::debug!(method = %method, status = 403, "Rejected unauthorized WebDAV path");
            write_simple(&mut write_half, "403 Forbidden", b"forbidden", "close").await?;
            write_half.flush().await?;
            break;
        };

        let response_prefix = if used_dav_root {
            format!("/DavWWWRoot{prefix}")
        } else {
            prefix.to_owned()
        };

        let rel_decoded = urlencoding::decode(rel_raw)
            .map_err(|e| VfsError::InvalidPath(e.to_string()))?
            .into_owned();
        let vpath = if rel_decoded.is_empty() {
            "/".to_owned()
        } else if rel_decoded.starts_with('/') {
            rel_decoded
        } else {
            format!("/{rel_decoded}")
        };

        match method.as_str() {
            "OPTIONS" => {
                tracing::debug!(method = "OPTIONS", status = 200);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nDAV: 1, 2\r\nMS-Author-Via: DAV\r\nAllow: OPTIONS, PROPFIND, PROPPATCH, GET, HEAD, PUT, DELETE, MKCOL, LOCK, UNLOCK\r\nPublic: OPTIONS, PROPFIND, PROPPATCH, GET, HEAD, PUT, DELETE, MKCOL, LOCK, UNLOCK\r\nContent-Length: 0\r\nConnection: {conn_hdr}\r\n\r\n"
                );
                write_half.write_all(resp.as_bytes()).await?;
            }
            "PROPFIND" => {
                if expect_continue {
                    write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
                    write_half.flush().await?;
                }
                let _ = read_request_body(&mut reader, content_length, is_chunked, MAX_XML_BODY_BYTES).await;
                match vfs.resolve_path(&vpath).await {
                    Ok(attr) => {
                        let mut items = vec![(vpath.clone(), attr.clone())];
                        if depth_one && attr.kind == VfsNodeKind::Directory {
                            if let Ok(children) = vfs.readdir(&vpath).await {
                                for child in children {
                                    let cp = join_vpath(&vpath, &child.name);
                                    items.push((cp, child));
                                }
                            }
                        }
                        let xml = render_multistatus(&response_prefix, &items);
                        tracing::debug!(method = "PROPFIND", items = items.len(), status = 207);
                        let hdr = format!(
                            "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                            xml.len()
                        );
                        write_half.write_all(hdr.as_bytes()).await?;
                        write_half.write_all(xml.as_bytes()).await?;
                    }
                    Err(err) => {
                        tracing::debug!(method = "PROPFIND", error = %err);
                        send_vfs_error(&mut write_half, err, conn_hdr).await?;
                    }
                }
            }
            "PROPPATCH" => {
                if expect_continue {
                    write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
                    write_half.flush().await?;
                }
                let _ = read_request_body(&mut reader, content_length, is_chunked, MAX_XML_BODY_BYTES).await;
                let encoded_segments: String = vpath
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("/{}", urlencoding::encode(s)))
                    .collect();
                let href = format!("{response_prefix}{encoded_segments}");
                let xml = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>{}</d:href><d:propstat><d:prop/><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#,
                    xml_escape(&href)
                );
                tracing::debug!(method = "PROPPATCH", status = 207);
                let hdr = format!(
                    "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                    xml.len()
                );
                write_half.write_all(hdr.as_bytes()).await?;
                write_half.write_all(xml.as_bytes()).await?;
            }
            "GET" | "HEAD" => match vfs.resolve_path(&vpath).await {
                Ok(attr) => {
                    if attr.kind == VfsNodeKind::Directory {
                        tracing::debug!(method = %method, kind = "dir", status = 200);
                        write_simple(&mut write_half, "200 OK", b"", conn_hdr).await?;
                    } else {
                        let total = attr.size;
                        let etag = format_etag(&attr);
                        let last_mod = attr.modified.format("%a, %d %b %Y %H:%M:%S GMT");
                        if total == 0 {
                            tracing::debug!(method = %method, bytes = 0, status = 200);
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nETag: {etag}\r\nLast-Modified: {last_mod}\r\nAccept-Ranges: bytes\r\nContent-Length: 0\r\nConnection: {conn_hdr}\r\n\r\n",
                                attr.mime_type
                            );
                            write_half.write_all(hdr.as_bytes()).await?;
                        } else if let Some(rh) = range_header {
                            if let Some((s, e)) = parse_http_range(&rh, total) {
                                let clen = e - s + 1;
                                tracing::debug!(method = %method, bytes = clen, status = 206);
                                let hdr = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Type: {}\r\nETag: {etag}\r\nLast-Modified: {last_mod}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {clen}\r\nConnection: {conn_hdr}\r\n\r\n",
                                    attr.mime_type
                                );
                                write_half.write_all(hdr.as_bytes()).await?;
                                if method == "GET" {
                                    let mut cursor = s;
                                    while cursor <= e && !cancel.is_cancelled() {
                                        let want = ((e - cursor + 1) as usize).min(READ_FRAME_BYTES);
                                        let chunk = vfs.read_range(&vpath, cursor, want).await?;
                                        if chunk.is_empty() {
                                            break;
                                        }
                                        write_half.write_all(&chunk).await?;
                                        cursor = cursor.saturating_add(chunk.len() as u64);
                                    }
                                }
                            } else {
                                let hdr = format!(
                                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: {conn_hdr}\r\n\r\n"
                                );
                                write_half.write_all(hdr.as_bytes()).await?;
                            }
                        } else {
                            tracing::debug!(method = %method, bytes = total, status = 200);
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nETag: {etag}\r\nLast-Modified: {last_mod}\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: {conn_hdr}\r\n\r\n",
                                attr.mime_type
                            );
                            write_half.write_all(hdr.as_bytes()).await?;
                            if method == "GET" {
                                let mut cursor = 0u64;
                                while cursor < total && !cancel.is_cancelled() {
                                    let want = ((total - cursor) as usize).min(READ_FRAME_BYTES);
                                    let chunk = vfs.read_range(&vpath, cursor, want).await?;
                                    if chunk.is_empty() {
                                        break;
                                    }
                                    write_half.write_all(&chunk).await?;
                                    cursor = cursor.saturating_add(chunk.len() as u64);
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(method = %method, error = %err);
                    send_vfs_error(&mut write_half, err, conn_hdr).await?;
                }
            },
            "PUT" => {
                if !is_chunked && content_length > MAX_PUT_BYTES {
                    write_simple(&mut write_half, "413 Payload Too Large", b"too large", "close").await?;
                    write_half.flush().await?;
                    break;
                }
                if expect_continue {
                    write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
                    write_half.flush().await?;
                }
                let body = match read_request_body(&mut reader, content_length, is_chunked, MAX_PUT_BYTES).await {
                    Ok(b) => b,
                    Err(_) => {
                        write_simple(&mut write_half, "413 Payload Too Large", b"too large", "close").await?;
                        write_half.flush().await?;
                        break;
                    }
                };
                let existed = vfs.resolve_path(&vpath).await.is_ok();
                match vfs.write_file_via_staging(&vpath, &body).await {
                    Ok(_) => {
                        let status = if existed { "204 No Content" } else { "201 Created" };
                        tracing::debug!(method = "PUT", bytes = body.len(), status = %status);
                        write_simple(&mut write_half, status, b"", conn_hdr).await?;
                    }
                    Err(err) => {
                        tracing::debug!(method = "PUT", error = %err);
                        send_vfs_error(&mut write_half, err, conn_hdr).await?;
                    }
                }
            }
            "MKCOL" => match vfs.mkdir(&vpath).await {
                Ok(_) => {
                    tracing::debug!(method = "MKCOL", status = 201);
                    write_simple(&mut write_half, "201 Created", b"", conn_hdr).await?;
                }
                Err(err) => {
                    tracing::debug!(method = "MKCOL", error = %err);
                    send_vfs_error(&mut write_half, err, conn_hdr).await?;
                }
            },
            "DELETE" => match vfs.delete_path(&vpath).await {
                Ok(()) => {
                    tracing::debug!(method = "DELETE", status = 204);
                    write_simple(&mut write_half, "204 No Content", b"", conn_hdr).await?;
                }
                Err(err) => {
                    tracing::debug!(method = "DELETE", error = %err);
                    send_vfs_error(&mut write_half, err, conn_hdr).await?;
                }
            },
            "LOCK" => {
                if expect_continue {
                    write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
                    write_half.flush().await?;
                }
                let _ = read_request_body(&mut reader, content_length, is_chunked, MAX_XML_BODY_BYTES).await;
                let lock_token = format!("opaquelocktoken:{}", Uuid::new_v4());
                let xml = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?><d:prop xmlns:d="DAV:"><d:lockdiscovery><d:activelock><d:locktype><d:write/></d:locktype><d:lockscope><d:exclusive/></d:lockscope><d:depth>0</d:depth><d:timeout>Second-3600</d:timeout><d:locktoken><d:href>{lock_token}</d:href></d:locktoken></d:activelock></d:lockdiscovery></d:prop>"#
                );
                tracing::debug!(method = "LOCK", status = 200);
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/xml; charset=utf-8\r\nLock-Token: <{lock_token}>\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                    xml.len()
                );
                write_half.write_all(hdr.as_bytes()).await?;
                write_half.write_all(xml.as_bytes()).await?;
            }
            "UNLOCK" => {
                tracing::debug!(method = "UNLOCK", status = 204);
                write_simple(&mut write_half, "204 No Content", b"", conn_hdr).await?;
            }
            _ => {
                tracing::debug!(method = %method, status = 405);
                write_simple(&mut write_half, "405 Method Not Allowed", b"", conn_hdr).await?;
            }
        }

        write_half.flush().await?;
        if wants_close {
            break;
        }
    }

    Ok(())
}

async fn read_request_body(
    reader: &mut BufReader<OwnedReadHalf>,
    content_length: usize,
    is_chunked: bool,
    max_bytes: usize,
) -> Result<Vec<u8>, VfsError> {
    if is_chunked {
        let mut out = Vec::new();
        loop {
            let Some(size_line) = read_bounded_line(reader).await? else {
                break;
            };
            let hex_part = size_line.split(';').next().unwrap_or("").trim();
            let chunk_size = usize::from_str_radix(hex_part, 16)
                .map_err(|e| VfsError::Mount(format!("invalid chunk size: {e}")))?;
            if chunk_size == 0 {
                // Consume trailing headers until empty line
                for _ in 0..MAX_HEADERS {
                    let Some(trailer) = read_bounded_line(reader).await? else {
                        break;
                    };
                    if trailer.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            if out.len().saturating_add(chunk_size) > max_bytes {
                return Err(VfsError::Mount("request body exceeds maximum size".into()));
            }
            let start = out.len();
            out.resize(start + chunk_size, 0);
            read_exact_timed(reader, &mut out[start..]).await?;
            // Consume trailing CRLF after chunk payload
            let mut crlf = [0u8; 2];
            read_exact_timed(reader, &mut crlf).await?;
        }
        return Ok(out);
    }

    if content_length == 0 {
        return Ok(Vec::new());
    }
    if content_length > max_bytes {
        return Err(VfsError::Mount("request body exceeds maximum size".into()));
    }
    let mut body = vec![0u8; content_length];
    read_exact_timed(reader, &mut body).await?;
    Ok(body)
}

async fn read_exact_timed(
    reader: &mut BufReader<OwnedReadHalf>,
    mut buf: &mut [u8],
) -> Result<(), VfsError> {
    while !buf.is_empty() {
        let n = match tokio::time::timeout(IO_TIMEOUT, reader.read(buf)).await {
            Ok(Ok(0)) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "unexpected EOF reading WebDAV body",
                )
                .into())
            }
            Ok(Ok(n)) => n,
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out reading WebDAV body",
                )
                .into())
            }
        };
        buf = &mut buf[n..];
    }
    Ok(())
}

fn strip_prefix_path<'a>(path: &'a str, prefix: &str) -> Option<(bool, &'a str)> {
    let (used_dav_root, trimmed) = if path.len() >= "/DavWWWRoot".len()
        && path[.."/DavWWWRoot".len()].eq_ignore_ascii_case("/DavWWWRoot")
        && (path.len() == "/DavWWWRoot".len()
            || path.as_bytes().get("/DavWWWRoot".len()) == Some(&b'/'))
    {
        (true, &path["/DavWWWRoot".len()..])
    } else {
        (false, path)
    };

    if trimmed == prefix {
        Some((used_dav_root, "/"))
    } else {
        trimmed
            .strip_prefix(prefix)
            .filter(|rest| rest.starts_with('/'))
            .map(|rest| (used_dav_root, rest))
    }
}

fn join_vpath(base: &str, name: &str) -> String {
    if base == "/" {
        format!("/{name}")
    } else {
        format!("{}/{name}", base.trim_end_matches('/'))
    }
}

fn format_etag(attr: &VfsAttr) -> String {
    format!(
        "\"{:x}-{}-{}\"",
        attr.inode,
        attr.size,
        attr.modified.timestamp()
    )
}

fn render_multistatus(prefix: &str, items: &[(String, VfsAttr)]) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:">"#,
    );
    for (vpath, attr) in items {
        let encoded_segments: String = vpath
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|s| format!("/{}", urlencoding::encode(s)))
            .collect();
        let mut href = format!("{prefix}{encoded_segments}");
        if attr.kind == VfsNodeKind::Directory && !href.ends_with('/') {
            href.push('/');
        }
        let modified = attr.modified.format("%a, %d %b %Y %H:%M:%S GMT");
        let created = attr.modified.to_rfc3339_opts(SecondsFormat::Secs, true);
        let display = xml_escape(&attr.name);
        let etag = xml_escape(&format_etag(attr));
        let props = if attr.kind == VfsNodeKind::Directory {
            format!(
                "<d:displayname>{display}</d:displayname><d:resourcetype><d:collection/></d:resourcetype><d:creationdate>{created}</d:creationdate><d:getlastmodified>{modified}</d:getlastmodified><d:getetag>{etag}</d:getetag>"
            )
        } else {
            let mime = xml_escape(&attr.mime_type);
            format!(
                "<d:displayname>{display}</d:displayname><d:resourcetype/><d:creationdate>{created}</d:creationdate><d:getcontentlength>{}</d:getcontentlength><d:getcontenttype>{mime}</d:getcontenttype><d:getlastmodified>{modified}</d:getlastmodified><d:getetag>{etag}</d:getetag>",
                attr.size
            )
        };
        xml.push_str(&format!(
            "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
        ));
    }
    xml.push_str("</d:multistatus>");
    xml
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

async fn write_simple(
    write_half: &mut tokio::net::tcp::OwnedWriteHalf,
    status: &str,
    body: &[u8],
    conn_hdr: &str,
) -> Result<(), VfsError> {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
        body.len()
    );
    write_half.write_all(hdr.as_bytes()).await?;
    if !body.is_empty() {
        write_half.write_all(body).await?;
    }
    Ok(())
}

async fn send_vfs_error(
    write_half: &mut tokio::net::tcp::OwnedWriteHalf,
    err: VfsError,
    conn_hdr: &str,
) -> Result<(), VfsError> {
    let status = match err {
        VfsError::NotFound(_) => "404 Not Found",
        VfsError::AlreadyExists(_) => "405 Method Not Allowed",
        VfsError::NotEmpty(_) | VfsError::IsDirectory(_) | VfsError::NotDirectory(_) => {
            "409 Conflict"
        }
        VfsError::VolumeLocked(_) => "423 Locked",
        VfsError::InvalidPath(_) => "400 Bad Request",
        _ => "500 Internal Server Error",
    };
    write_simple(write_half, status, err.to_string().as_bytes(), conn_hdr).await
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
        return Some((total.saturating_sub(suffix_len), total - 1));
    }
    let start: u64 = left.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if right.is_empty() {
        total - 1
    } else {
        let parsed: u64 = right.parse().ok()?;
        if parsed < start {
            return None;
        }
        parsed.min(total - 1)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webdav_host_allows_loopback_and_webclient_syntax_blocks_external() {
        assert!(is_loopback_webdav_host("127.0.0.1:54321", 54321));
        assert!(is_loopback_webdav_host("localhost:54321", 54321));
        assert!(is_loopback_webdav_host("127.0.0.1@54321", 54321));
        assert!(is_loopback_webdav_host("localhost@54321", 54321));
        assert!(is_loopback_webdav_host("[::1]:54321", 54321));
        assert!(!is_loopback_webdav_host("127.0.0.1@99999", 54321));
        assert!(!is_loopback_webdav_host("evil.com:54321", 54321));
        assert!(!is_loopback_webdav_host("evil.com@54321", 54321));
    }
}
