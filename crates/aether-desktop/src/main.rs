//! Native pure-Rust desktop binary entrypoint for Aether-OS (architecture §3 & §4).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod bridge;
mod metrics_http;
mod peer_server;
mod tray;

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aether_engine::AetherEngine;
use aether_store::{LocalSecretStore, MemorySecretStore, OsKeyringStore};
use aether_ui::UiChannels;
use aether_vfs::MountManager;
use clap::Parser;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct InstanceInfo {
    port: u16,
    #[serde(default)]
    focus_port: Option<u16>,
    secret: String,
}

#[derive(Parser)]
#[command(name = "aether-desktop", about = "Aether-OS pure-Rust zero-knowledge desktop app")]
struct Args {
    /// Override the SQLite catalog database path.
    #[arg(long)]
    db: Option<PathBuf>,

    /// Use an ephemeral in-memory secret store instead of the OS Keychain.
    #[arg(long)]
    ephemeral_keyring: bool,

    /// Idle auto-lock timeout in minutes (0 disables).
    #[arg(long, default_value_t = 15)]
    auto_lock_minutes: u64,

    /// Override the rolling log directory (default: `<local_data>/logs`).
    #[arg(long)]
    log_dir: Option<PathBuf>,

    /// Optional localhost HTTP address for Prometheus `/metrics` exposition (e.g. `127.0.0.1:9100`).
    #[arg(long)]
    metrics_bind: Option<SocketAddr>,

    /// Optional Mode B remote control-plane URL (`aether-server`, e.g. `http://127.0.0.1:8080`).
    #[arg(long)]
    remote_url: Option<String>,

    /// Bind address for the embedded TLS peer sync server (defaults to Tailscale IP or 127.0.0.1).
    #[arg(long)]
    peer_bind: Option<SocketAddr>,

    /// Opt in to binding the peer sync server on all interfaces (`0.0.0.0`) on LANs without Tailscale.
    #[arg(long, default_value_t = false)]
    peer_allow_lan: bool,

    /// Optional explicit advertised Tailscale or LAN base URL for mobile QR pairing.
    #[arg(long)]
    peer_url: Option<String>,

    /// Allow running an independent second instance alongside an already-running desktop app.
    #[arg(long)]
    allow_multiple: bool,
}

fn default_db_path() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("io", "aether-os", "AetherOS") {
        dirs.data_local_dir().join("aether.db")
    } else {
        PathBuf::from("./aether-desktop.db")
    }
}

fn default_log_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("io", "aether-os", "AetherOS") {
        dirs.data_local_dir().join("logs")
    } else {
        PathBuf::from("./aether-logs")
    }
}

fn default_staging_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("io", "aether-os", "AetherOS") {
        dirs.data_local_dir().join("vfs-staging")
    } else {
        PathBuf::from("./aether-vfs-staging")
    }
}

fn notify_existing_instance(instance_path: &Path) {
    let Ok(raw) = std::fs::read_to_string(instance_path) else {
        return;
    };
    let Ok(info) = serde_json::from_str::<InstanceInfo>(&raw) else {
        return;
    };
    let port = info.focus_port.unwrap_or(info.port);
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) {
        let req = format!(
            "POST /local/focus HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Aether-Focus: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            port, info.secret
        );
        let _ = stream.write_all(req.as_bytes());
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    aether_crypto::harden_process_search_path();
    // Prefer discrete GPU (e.g. NVIDIA RTX) over integrated graphics when available.
    if std::env::var_os("WGPU_POWER_PREFERENCE").is_none() {
        std::env::set_var("WGPU_POWER_PREFERENCE", "high");
    }
    let args = Args::parse();
    let db_path = args.db.unwrap_or_else(default_db_path);
    let db_dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let _ = std::fs::create_dir_all(&db_dir);
    let _ = aether_crypto::restrict_path_owner_only(&db_dir);
    let lock_path = db_dir.join("aether-desktop.lock");
    let instance_info_path = db_dir.join("desktop-instance.json");

    let mut _instance_lock: Option<std::fs::File> = None;
    if !args.allow_multiple {
        if let Ok(lock_file) = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
        {
            match fs4::FileExt::try_lock(&lock_file) {
                Ok(()) => {
                    _instance_lock = Some(lock_file);
                }
                Err(_) => {
                    notify_existing_instance(&instance_info_path);
                    return Ok(());
                }
            }
        }
    }

    let log_dir = args.log_dir.unwrap_or_else(default_log_dir);
    let log_display = log_dir.display().to_string();
    let _ = std::fs::create_dir_all(&log_dir);
    let _ = aether_crypto::restrict_path_owner_only(&log_dir);

    let file_appender = tracing_appender::rolling::daily(&log_dir, "aether-desktop.log");
    let (non_blocking, _log_guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(non_blocking),
        )
        .init();

    let db_display = db_path.display().to_string();
    if let Some(ref url) = args.remote_url {
        tracing::info!(remote_url = %url, "Starting Aether Desktop in Mode B (remote delta sync)");
    } else {
        tracing::info!("Starting Aether Desktop in Mode A (standalone SQLite WAL)");
    }

    let secrets: Arc<dyn LocalSecretStore> = if args.ephemeral_keyring {
        Arc::new(MemorySecretStore::random())
    } else {
        Arc::new(OsKeyringStore::new())
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let engine = rt.block_on(AetherEngine::open(&db_path, secrets))?;
    let _ = aether_crypto::restrict_path_owner_only(&db_path);
    let shutdown = CancellationToken::new();

    let (_worker_handle, _maintenance_handle) = {
        let _guard = rt.enter();
        (
            engine.spawn_worker_loop(shutdown.clone()),
            engine.spawn_maintenance_loop(
                Duration::from_secs(12 * 3600),
                Duration::from_secs(24 * 3600),
                shutdown.clone(),
            ),
        )
    };

    if let Some(bind_addr) = args.metrics_bind {
        let bound = rt.block_on(metrics_http::spawn_metrics_server(
            bind_addr,
            engine.clone(),
            shutdown.clone(),
        ))?;
        tracing::info!(%bound, "Prometheus /metrics endpoint listening");
    }

    let mount_manager = Arc::new(MountManager::with_os_drive());
    let staging_dir = default_staging_dir();
    let _ = std::fs::create_dir_all(&staging_dir);
    let _ = aether_crypto::restrict_path_owner_only(&staging_dir);

    let peer_bind = args.peer_bind.unwrap_or_else(|| {
        let ip = if args.peer_allow_lan {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        } else if let Some(ts_ip) = peer_server::detect_tailscale_ipv4() {
            IpAddr::V4(ts_ip)
        } else {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        };
        SocketAddr::new(ip, peer_server::DEFAULT_PEER_PORT)
    });
    let peer_server = match rt.block_on(peer_server::PeerServerHandle::start(
        engine.clone(),
        peer_bind,
        args.peer_url.clone(),
        shutdown.clone(),
    )) {
        Ok(ps) => Some(ps),
        Err(e) => {
            tracing::warn!(%peer_bind, error = %e, "Primary peer sync port busy; binding loopback fallback port");
            let fallback_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
            rt.block_on(peer_server::PeerServerHandle::start(
                engine.clone(),
                fallback_bind,
                args.peer_url.clone(),
                shutdown.clone(),
            ))
            .map_err(|err| {
                tracing::error!(error = %err, "Failed to start embedded peer sync server");
                err
            })
            .ok()
        }
    };
    if let Some(ref ps) = peer_server {
        tracing::info!(url = %ps.advertised_url(), "Embedded P2P peer sync server active");
    }

    let (cmd_tx, cmd_rx) = mpsc::channel(128);
    let (evt_tx, evt_rx) = mpsc::unbounded_channel();
    let (transfers_tx, transfers_rx) = watch::channel(HashMap::new());
    let (media_frame_tx, media_frame_rx) = watch::channel(None);
    let auto_lock = Arc::new(AtomicU64::new(args.auto_lock_minutes));

    if let Some(ref ps) = peer_server {
        let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        ps.enable_local_focus(secret.clone(), evt_tx.clone());
        if !args.allow_multiple {
            let focus_port = ps.focus_port();
            let info = InstanceInfo {
                port: focus_port,
                focus_port: Some(focus_port),
                secret,
            };
            if let Ok(json) = serde_json::to_vec(&info) {
                if std::fs::write(&instance_info_path, json).is_ok() {
                    let _ = aether_crypto::restrict_path_owner_only(&instance_info_path);
                }
            }
        }
    }

    let tray_handle = tray::TrayHandle::build(evt_tx.clone(), cmd_tx.clone());

    let engine_bridge = engine.clone();
    let shutdown_bridge = shutdown.clone();
    let mount_bridge = Arc::clone(&mount_manager);
    rt.spawn(bridge::run_engine_bridge(
        engine_bridge,
        cmd_rx,
        evt_tx,
        transfers_tx,
        media_frame_tx,
        mount_bridge,
        Some(staging_dir),
        auto_lock,
        peer_server,
        shutdown_bridge,
    ));

    let channels = UiChannels {
        cmd_tx,
        evt_rx: Arc::new(Mutex::new(Some(evt_rx))),
        transfers_rx,
        media_frame_rx,
        log_display_path: log_display,
    };

    let ui_res = aether_ui::run_desktop_app(channels, db_display);
    tray_handle.shutdown();
    if !args.allow_multiple {
        let _ = std::fs::remove_file(&instance_info_path);
    }

    shutdown.cancel();
    rt.block_on(mount_manager.unmount_all());
    engine.lock_all_volumes();
    rt.shutdown_timeout(Duration::from_secs(2));

    ui_res?;
    Ok(())
}
