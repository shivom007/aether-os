//! Embedded `iroh` QUIC P2P server runner serving an `axum::Router` over HTTP/1.1 streams.

use std::sync::Arc;
use std::time::Duration;

use aether_providers::{set_global_iroh_endpoint, IrohBiStream, IrohPeerEndpoint};
use aether_store::AetherStore;
use axum::body::Body;
use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::Request;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use rand::{rngs::OsRng, RngCore};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;
use zeroize::Zeroizing;

use crate::SyncError;

const MAX_CONCURRENT_IROH_CONNS: usize = 128;

/// Load this device's persistent 32-byte `iroh` identity from `store` (generating and sealing one
/// on first run), bind an `IrohPeerEndpoint`, and register it globally for outbound providers.
pub async fn load_or_create_iroh_endpoint(
    store: &AetherStore,
) -> Result<Arc<IrohPeerEndpoint>, SyncError> {
    let key_bytes = match store.load_sealed_iroh_secret_key().await? {
        Some(existing) => Zeroizing::new(existing),
        None => {
            let mut generated = Zeroizing::new([0u8; 32]);
            OsRng.fill_bytes(generated.as_mut());
            store.save_sealed_iroh_secret_key(&generated).await?;
            generated
        }
    };
    let ep = IrohPeerEndpoint::bind(*key_bytes)
        .await
        .map_err(|e| SyncError::Crypto(format!("iroh endpoint init failed: {e}")))?;
    let arc = Arc::new(ep);
    set_global_iroh_endpoint(Arc::clone(&arc));
    Ok(arc)
}

/// Accept incoming `iroh` QUIC connections and serve `app` over bidirectional streams
/// until `shutdown` is cancelled.
pub async fn serve_iroh_router(
    endpoint: Arc<IrohPeerEndpoint>,
    app: Router,
    shutdown: CancellationToken,
) {
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_IROH_CONNS));

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            accepted = endpoint.endpoint().accept() => {
                let Some(incoming) = accepted else {
                    break;
                };
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                    drop(incoming);
                    continue;
                };
                let router = app.clone();
                let conn_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let conn = match tokio::select! {
                        biased;
                        _ = conn_shutdown.cancelled() => return,
                        res = incoming => res,
                    } {
                        Ok(c) => c,
                        Err(err) => {
                            tracing::debug!(error = %err, "Incoming iroh handshake failed");
                            return;
                        }
                    };

                    loop {
                        let stream_pair = tokio::select! {
                            biased;
                            _ = conn_shutdown.cancelled() => break,
                            res = conn.accept_bi() => res,
                        };
                        let Ok((send, recv)) = stream_pair else {
                            break;
                        };
                        let stream_router = router.clone();
                        let stream_shutdown = conn_shutdown.clone();
                        tokio::spawn(async move {
                            let io = TokioIo::new(IrohBiStream::new(send, recv));
                            let svc = stream_router.map_request(|req: Request<Incoming>| req.map(Body::new));
                            let hyper_svc = TowerToHyperService::new(svc);
                            let mut builder = http1::Builder::new();
                            builder
                                .timer(TokioTimer::new())
                                .header_read_timeout(Duration::from_secs(15));
                            let conn_fut = builder.serve_connection(io, hyper_svc);
                            tokio::pin!(conn_fut);
                            tokio::select! {
                                biased;
                                _ = conn_fut.as_mut() => {}
                                _ = stream_shutdown.cancelled() => {
                                    conn_fut.as_mut().graceful_shutdown();
                                    let _ = tokio::time::timeout(Duration::from_secs(2), conn_fut).await;
                                }
                            }
                        });
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use aether_providers::{
        open_peer_transport_blob, seal_peer_transport_blob, ProviderConfig, RemotePeerProvider,
        StorageProvider, PEER_BLOB_ACCEPT_ENC_HEADER, PEER_BLOB_ENC_HEADER,
    };
    use aether_store::{AetherStore, MemorySecretStore};
    use axum::extract::{Path as AxumPath, State};
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use axum::Json;
    use bytes::Bytes;
    use tokio::sync::Mutex;

    use crate::{PairResponseBundle, PairingPayload, PeerClient, PeerHealthResponse};

    #[tokio::test]
    async fn persist_iroh_identity_key_is_stable() {
        let store = AetherStore::open_in_memory(Arc::new(MemorySecretStore::from_bytes([0x11; 32])))
            .await
            .unwrap();
        let mut key = [0x42u8; 32];
        store.save_sealed_iroh_secret_key(&key).await.unwrap();
        key = [0u8; 32];
        let _ = key;
        let loaded = store.load_sealed_iroh_secret_key().await.unwrap().unwrap();
        assert_eq!(loaded, [0x42u8; 32]);
    }

    #[tokio::test]
    async fn iroh_p2p_serves_health_pairing_and_remote_peer_blobs_without_tcp_server() {
        #[derive(Clone)]
        struct MockState {
            blobs: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
        }

        async fn health() -> Json<PeerHealthResponse> {
            Json(PeerHealthResponse {
                ok: true,
                app: "aether-os".into(),
                version: "0.1.0".into(),
                desktop_name: "IrohNodeA".into(),
                iroh_node_id: None,
                iroh_relay_url: None,
            })
        }

        async fn put_blob(
            State(st): State<MockState>,
            AxumPath((_pid, name)): AxumPath<(i64, String)>,
            body: Bytes,
        ) -> StatusCode {
            let plain = open_peer_transport_blob("tok-1", &name, &body).unwrap();
            st.blobs.lock().await.insert(name, plain);
            StatusCode::CREATED
        }

        async fn get_blob(
            State(st): State<MockState>,
            headers: HeaderMap,
            AxumPath((_pid, name)): AxumPath<(i64, String)>,
        ) -> Result<Response, StatusCode> {
            let plain = st
                .blobs
                .lock()
                .await
                .get(&name)
                .cloned()
                .ok_or(StatusCode::NOT_FOUND)?;
            if let Some(r) = headers.get("range").and_then(|v| v.to_str().ok()) {
                if let Some(spec) = r.strip_prefix("bytes=") {
                    if let Some((s, e)) = spec.split_once('-') {
                        let start: usize = s.parse().unwrap_or(0);
                        let end: usize = e.parse::<usize>().map(|v| v + 1).unwrap_or(plain.len());
                        return Ok(Bytes::copy_from_slice(&plain[start..end.min(plain.len())]).into_response());
                    }
                }
            }
            if headers
                .get(PEER_BLOB_ACCEPT_ENC_HEADER)
                .and_then(|v| v.to_str().ok())
                == Some("1")
            {
                let sealed = seal_peer_transport_blob("tok-1", &name, &plain).unwrap();
                return Ok((
                    [(PEER_BLOB_ENC_HEADER, HeaderValue::from_static("1"))],
                    Bytes::from(sealed),
                )
                    .into_response());
            }
            Ok(Bytes::from(plain).into_response())
        }

        async fn del_blob(
            State(st): State<MockState>,
            AxumPath((_pid, name)): AxumPath<(i64, String)>,
        ) -> StatusCode {
            st.blobs.lock().await.remove(&name);
            StatusCode::NO_CONTENT
        }

        let ep_a = Arc::new(IrohPeerEndpoint::bind_local([0x1Au8; 32]).await.unwrap());
        let ep_b = Arc::new(IrohPeerEndpoint::bind_local([0x2Bu8; 32]).await.unwrap());
        ep_b.add_peer_addr(ep_a.addr());

        let app = Router::new()
            .route("/peer/health", get(health))
            .route(
                "/peer/blobs/{provider_id}/{shard_name}",
                get(get_blob).put(put_blob).delete(del_blob),
            )
            .with_state(MockState {
                blobs: Arc::new(Mutex::new(std::collections::HashMap::new())),
            });

        let shutdown = CancellationToken::new();
        let srv_ep = Arc::clone(&ep_a);
        let srv_shutdown = shutdown.clone();
        tokio::spawn(async move {
            serve_iroh_router(srv_ep, app, srv_shutdown).await;
        });

        let iroh_url = format!("iroh://{}", ep_a.node_id());
        let client = PeerClient::new().with_iroh_endpoint(Arc::clone(&ep_b));
        let (h, _) = client.check_health_authed(&iroh_url, "tok-1").await.unwrap();
        assert!(h.ok);
        assert_eq!(h.desktop_name, "IrohNodeA");

        // Validate PairingPayload accepts iroh:// URLs and ProviderConfig::RemotePeer works end-to-end
        let payload = PairingPayload {
            url: iroh_url.clone(),
            pairing_id: "p-1".into(),
            pairing_secret_b64: crate::generate_random_secret_b64url().to_string(),
            desktop_name: "IrohNodeA".into(),
            cert_sha256: None,
            iroh_node_id: Some(ep_a.node_id()),
            iroh_relay_url: None,
        };
        let parsed = PairingPayload::parse(&payload.to_uri().unwrap()).unwrap();
        assert_eq!(parsed.url, iroh_url);
        let _bundle = PairResponseBundle {
            device_token: "tok-1".into(),
            transport_key_b64: None,
            cert_sha256: None,
            iroh_node_id: Some(ep_a.node_id()),
            iroh_relay_url: None,
            providers: vec![],
            catalog: Default::default(),
        };

        let remote_cfg = ProviderConfig::RemotePeer {
            base_url: iroh_url,
            remote_provider_id: 1,
            auth_token: "tok-1".into(),
            cert_sha256: None,
            wire_key_b64: None,
            iroh_node_id: Some(ep_a.node_id()),
            iroh_relay_url: None,
        };
        assert!(matches!(
            remote_cfg,
            ProviderConfig::RemotePeer {
                iroh_node_id: Some(_),
                ..
            }
        ));

        let prov = RemotePeerProvider::new_with_iroh(
            format!("iroh://{}", ep_a.node_id()),
            1,
            "tok-1".into(),
            None,
            None,
            Some(ep_a.node_id()),
            None,
        )
        .unwrap()
        .with_iroh_endpoint(Arc::clone(&ep_b));

        assert!(prov.check_health().await.unwrap().healthy);
        let data = b"encrypted shard over iroh quic".to_vec();
        let stream = aether_providers::bytes_to_stream(Bytes::from(data.clone()), 1024);
        prov.upload_shard("shard_0.bin", data.len() as u64, stream, CancellationToken::new())
            .await
            .unwrap();
        let dl = aether_providers::collect_stream(
            prov.download_shard("shard_0.bin", None, CancellationToken::new())
                .await
                .unwrap(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(dl.as_ref(), data.as_slice());

        let ranged = aether_providers::collect_stream(
            prov.download_shard("shard_0.bin", Some(10..15), CancellationToken::new())
                .await
                .unwrap(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(ranged.as_ref(), &data[10..15]);

        prov.delete_shard("shard_0.bin").await.unwrap();
        shutdown.cancel();
        ep_a.close().await;
        ep_b.close().await;
    }
}
