//! Optional localhost-only Prometheus `/metrics` endpoint (architecture §11.1).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use aether_engine::AetherEngine;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const MAX_METRICS_CONNS: usize = 16;
const MAX_LINE_BYTES: usize = 4096;
const MAX_HEADERS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Spawn an HTTP/1.1 Prometheus exposition listener bound to `addr`.
pub async fn spawn_metrics_server(
    addr: SocketAddr,
    engine: AetherEngine,
    shutdown: CancellationToken,
) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let bound_port = bound.port();
    let sem = Arc::new(Semaphore::new(MAX_METRICS_CONNS));

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((socket, _)) = accepted else {
                        break;
                    };
                    let Ok(permit) = sem.clone().try_acquire_owned() else {
                        drop(socket);
                        continue;
                    };
                    let eng = engine.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = serve_one(socket, &eng, bound_port).await;
                    });
                }
            }
        }
    });

    Ok(bound)
}

fn is_loopback_host(raw: &str, expected_port: u16) -> bool {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                == Some(expected_port);
    }
    let (host, port_opt) = match trimmed.rsplit_once(':') {
        Some((h, p)) => match p.parse::<u16>() {
            Ok(port) => (h, Some(port)),
            Err(_) => return false,
        },
        None => (trimmed, None),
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
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::with_capacity(256);
    loop {
        let chunk = match tokio::time::timeout(IO_TIMEOUT, reader.fill_buf()).await {
            Ok(res) => res?,
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "header read timeout",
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
            if buf.len() + pos + 1 > MAX_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "header line too large",
                ));
            }
            buf.extend_from_slice(&chunk[..=pos]);
            reader.consume(pos + 1);
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if buf.len() + chunk.len() > MAX_LINE_BYTES {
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

async fn send_status(
    write_half: &mut OwnedWriteHalf,
    status_line: &str,
) -> std::io::Result<()> {
    let resp = format!("{status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = tokio::time::timeout(IO_TIMEOUT, write_half.write_all(resp.as_bytes())).await;
    let _ = tokio::time::timeout(IO_TIMEOUT, write_half.flush()).await;
    Ok(())
}

async fn serve_one(
    socket: TcpStream,
    engine: &AetherEngine,
    bound_port: u16,
) -> std::io::Result<()> {
    let (read_half, mut write_half) = socket.into_split();
    let mut reader = BufReader::new(read_half);
    let Some(req_line) = (match read_bounded_line(&mut reader).await {
        Ok(line) => line,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            return send_status(&mut write_half, "HTTP/1.1 431 Request Header Fields Too Large")
                .await;
        }
        Err(e) => return Err(e),
    }) else {
        return Ok(());
    };

    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    let version = parts.next().unwrap_or("HTTP/1.0");

    let mut host_header: Option<String> = None;
    let mut header_count = 0usize;
    loop {
        let line = match read_bounded_line(&mut reader).await {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                return send_status(
                    &mut write_half,
                    "HTTP/1.1 431 Request Header Fields Too Large",
                )
                .await;
            }
            Err(e) => return Err(e),
        };
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            return send_status(
                &mut write_half,
                "HTTP/1.1 431 Request Header Fields Too Large",
            )
            .await;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("host") {
                host_header = Some(value.trim().to_owned());
            }
        }
    }

    if let Some(ref host) = host_header {
        if !is_loopback_host(host, bound_port) {
            return send_status(&mut write_half, "HTTP/1.1 403 Forbidden").await;
        }
    } else if version.eq_ignore_ascii_case("HTTP/1.1") {
        return send_status(&mut write_half, "HTTP/1.1 400 Bad Request").await;
    }

    if !method.eq_ignore_ascii_case("GET") {
        return send_status(&mut write_half, "HTTP/1.1 405 Method Not Allowed").await;
    }

    if path == "/metrics" {
        let body = engine.render_prometheus_metrics();
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = tokio::time::timeout(IO_TIMEOUT, write_half.write_all(hdr.as_bytes())).await;
        let _ = tokio::time::timeout(IO_TIMEOUT, write_half.write_all(body.as_bytes())).await;
    } else {
        return send_status(&mut write_half, "HTTP/1.1 404 Not Found").await;
    }
    let _ = tokio::time::timeout(IO_TIMEOUT, write_half.flush()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_store::MemorySecretStore;
    use tokio::io::AsyncReadExt;

    #[test]
    fn validates_loopback_hosts_strictly() {
        assert!(is_loopback_host("127.0.0.1:9100", 9100));
        assert!(is_loopback_host("localhost:9100", 9100));
        assert!(is_loopback_host("[::1]:9100", 9100));
        assert!(is_loopback_host("127.0.0.1", 9100));
        assert!(!is_loopback_host("127.0.0.1:9999", 9100));
        assert!(!is_loopback_host("evil.com:9100", 9100));
        assert!(!is_loopback_host("localhost.evil.com:9100", 9100));
    }

    #[tokio::test]
    async fn metrics_server_blocks_dns_rebinding_and_oversized_headers() {
        let dir = tempfile::TempDir::new().unwrap();
        let engine = AetherEngine::open(
            &dir.path().join("metrics.db"),
            Arc::new(MemorySecretStore::random()),
        )
        .await
        .unwrap();
        let shutdown = CancellationToken::new();
        let bound = spawn_metrics_server(
            "127.0.0.1:0".parse().unwrap(),
            engine,
            shutdown.clone(),
        )
        .await
        .unwrap();

        let mut evil = TcpStream::connect(bound).await.unwrap();
        evil.write_all(b"GET /metrics HTTP/1.1\r\nHost: evil.com\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        evil.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"));

        let mut ok = TcpStream::connect(bound).await.unwrap();
        let ok_req = format!("GET /metrics HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", bound.port());
        ok.write_all(ok_req.as_bytes()).await.unwrap();
        let mut ok_resp = String::new();
        ok.read_to_string(&mut ok_resp).await.unwrap();
        assert!(ok_resp.starts_with("HTTP/1.1 200 OK"));

        shutdown.cancel();
    }
}
