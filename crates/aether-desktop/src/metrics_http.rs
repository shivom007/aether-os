//! Optional localhost-only Prometheus `/metrics` endpoint (architecture §11.1).

use std::net::SocketAddr;

use aether_engine::AetherEngine;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// Spawn an HTTP/1.1 Prometheus exposition listener bound to `addr`.
pub async fn spawn_metrics_server(
    addr: SocketAddr,
    engine: AetherEngine,
    shutdown: CancellationToken,
) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((socket, _)) = accepted else {
                        break;
                    };
                    let eng = engine.clone();
                    tokio::spawn(async move {
                        let _ = serve_one(socket, &eng).await;
                    });
                }
            }
        }
    });

    Ok(bound)
}

async fn serve_one(socket: TcpStream, engine: &AetherEngine) -> std::io::Result<()> {
    let (read_half, mut write_half) = socket.into_split();
    let mut reader = BufReader::new(read_half);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).await? == 0 {
        return Ok(());
    }
    let path = req_line.split_whitespace().nth(1).unwrap_or("/");
    if path == "/metrics" {
        let body = engine.render_prometheus_metrics();
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        write_half.write_all(hdr.as_bytes()).await?;
        write_half.write_all(body.as_bytes()).await?;
    } else {
        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        write_half.write_all(resp.as_bytes()).await?;
    }
    let _ = write_half.flush().await;
    Ok(())
}
