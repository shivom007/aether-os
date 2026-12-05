//! CLI entrypoint for the pure-Rust Aether-OS remote control plane (`aether-server`).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use aether_server::{serve, AppState, RelayBlobStore, ServerDb};
use clap::Parser;
use rand::{rngs::OsRng, RngCore};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "aether-server", about = "Aether-OS pure-Rust remote control plane server")]
struct Args {
    /// TCP bind address for HTTP API (`/api/v1/*`, `/api/v2/*`).
    #[arg(long)]
    bind: Option<SocketAddr>,

    /// Database connection string (`sqlite://...` or `postgres://...`).
    #[arg(long)]
    database_url: Option<String>,

    /// HMAC-SHA256 secret for issuing session JWTs (random ephemeral 256-bit key if omitted).
    #[arg(long)]
    jwt_secret: Option<String>,

    /// Directory for optional relay shard storage.
    #[arg(long)]
    relay_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let bind: SocketAddr = match args.bind {
        Some(a) => a,
        None => std::env::var("AETHER_BIND")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8080))),
    };
    let database_url = args
        .database_url
        .or_else(|| std::env::var("DATABASE_URL").ok())
        .unwrap_or_else(|| "sqlite://./aether-server.db".to_owned());
    let relay_dir = args
        .relay_dir
        .or_else(|| std::env::var("AETHER_RELAY_DIR").ok().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("./aether-relay"));
    let jwt_raw = args
        .jwt_secret
        .or_else(|| std::env::var("AETHER_JWT_SECRET").ok());

    let db = ServerDb::connect_and_migrate(&database_url).await?;
    let relay = RelayBlobStore::new(relay_dir)?;
    let jwt_secret = match jwt_raw {
        Some(s) if !s.is_empty() => Arc::new(s.into_bytes()),
        _ => {
            let mut key = vec![0u8; 32];
            OsRng.fill_bytes(&mut key);
            Arc::new(key)
        }
    };

    let state = AppState {
        db,
        relay,
        jwt_secret,
    };
    let listener = TcpListener::bind(bind).await?;
    let bound = listener.local_addr()?;
    tracing::info!(%bound, "aether-server listening");

    let shutdown = CancellationToken::new();
    let shutdown_sig = shutdown.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        shutdown_sig.cancel();
    });

    serve(listener, state, shutdown).await?;
    Ok(())
}
