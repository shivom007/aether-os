//! Reusable TLS (`tokio-rustls` + `hyper-util`) HTTP/1.1 + HTTP/2 server runner
//! for serving an `axum::Router` on Desktop and Android peer hosts.

use std::sync::Arc;
use std::time::Duration;

use aether_providers::PeerTlsIdentity;
use aether_store::AetherStore;
use axum::body::Body;
use axum::Router;
use hyper::body::Incoming;
use hyper::Request;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use rustls::ServerConfig;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

use crate::SyncError;

const MAX_CONCURRENT_PEER_CONNS: usize = 128;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Load the persistent node Ed25519 TLS identity from `store`, generating and
/// sealing one on first startup.
pub async fn load_or_create_node_tls_identity(
    store: &AetherStore,
) -> Result<PeerTlsIdentity, SyncError> {
    if let Some(plain_json) = store.load_sealed_node_tls().await? {
        if let Ok(identity) = serde_json::from_slice::<PeerTlsIdentity>(&plain_json) {
            return Ok(identity);
        }
    }
    let identity = PeerTlsIdentity::generate()
        .map_err(|e| SyncError::Crypto(format!("TLS identity generation failed: {e}")))?;
    let json = serde_json::to_vec(&identity)?;
    store.save_sealed_node_tls(&json).await?;
    Ok(identity)
}

/// Serve `app` over TLS (`ServerConfig`) on an already-bound `TcpListener` until `shutdown`.
pub async fn serve_tls_router(
    listener: TcpListener,
    tls_config: Arc<ServerConfig>,
    app: Router,
    shutdown: CancellationToken,
) {
    let acceptor = TlsAcceptor::from(tls_config);
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_PEER_CONNS));

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            accepted = listener.accept() => {
                let Ok((stream, _peer_addr)) = accepted else {
                    break;
                };
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let acc = acceptor.clone();
                let router = app.clone();
                let conn_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let tls_stream = match tokio::time::timeout(
                        TLS_HANDSHAKE_TIMEOUT,
                        acc.accept(stream),
                    )
                    .await
                    {
                        Ok(Ok(s)) => s,
                        Ok(Err(err)) => {
                            tracing::warn!(error = %err, "Peer TLS handshake rejected or failed");
                            return;
                        }
                        Err(_) => {
                            tracing::warn!("Peer TLS handshake timed out");
                            return;
                        }
                    };

                    let io = TokioIo::new(tls_stream);
                    let svc = router.map_request(|req: Request<Incoming>| req.map(Body::new));
                    let hyper_svc = TowerToHyperService::new(svc);
                    let mut builder = Builder::new(TokioExecutor::new());
                    builder
                        .http1()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(15));
                    builder
                        .http2()
                        .timer(TokioTimer::new())
                        .enable_connect_protocol();

                    let conn = builder.serve_connection_with_upgrades(io, hyper_svc);
                    tokio::pin!(conn);
                    tokio::select! {
                        biased;
                        _ = conn.as_mut() => {}
                        _ = conn_shutdown.cancelled() => {
                            conn.as_mut().graceful_shutdown();
                            let _ = tokio::time::timeout(Duration::from_secs(2), conn).await;
                        }
                    }
                });
            }
        }
    }
}
