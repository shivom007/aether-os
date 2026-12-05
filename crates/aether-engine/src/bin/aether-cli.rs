//! Headless `aether-cli` for exercising Phase 2 storage, crypto, erasure,
//! hedged fetch, durable jobs, and self-healing without a GUI.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;

use aether_domain::{ProviderKind, VolumeId, VolumeKind};
use aether_engine::{AetherEngine, UploadOptions};
use aether_providers::ProviderConfig;
use aether_store::{LocalSecretStore, MemorySecretStore, OsKeyringStore};
use clap::{Parser, Subcommand};
use secrecy::SecretString;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "aether-cli", about = "Headless Aether-OS engine CLI")]
struct Cli {
    /// Path to the SQLite catalog database.
    #[arg(long, default_value = "./aether-desktop.db")]
    db: PathBuf,

    /// Use ephemeral in-memory wrapping key instead of the OS keychain (for CI/testing).
    #[arg(long)]
    ephemeral_keyring: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Manage linked storage providers.
    Provider {
        #[command(subcommand)]
        action: ProviderAction,
    },
    /// Manage encrypted volumes.
    Volume {
        #[command(subcommand)]
        action: VolumeAction,
    },
    /// List folders and files in a volume.
    Ls {
        /// Volume ID.
        volume_id: String,
        /// Optional parent folder ID.
        #[arg(long)]
        parent_id: Option<i64>,
        /// Optional passphrase to decrypt v3 filenames.
        #[arg(long)]
        passphrase: Option<String>,
    },
    /// Create a folder in an unlocked volume.
    Mkdir {
        /// Volume ID.
        volume_id: String,
        /// Folder name.
        name: String,
        /// Passphrase to unlock the volume.
        #[arg(long)]
        passphrase: String,
        /// Optional parent folder ID.
        #[arg(long)]
        parent_id: Option<i64>,
    },
    /// Encrypt, erasure-code, and upload a local file.
    Upload {
        /// Volume ID.
        volume_id: String,
        /// Local source file path.
        source: PathBuf,
        /// Passphrase to unlock the volume.
        #[arg(long)]
        passphrase: String,
        /// Optional parent folder ID.
        #[arg(long)]
        folder_id: Option<i64>,
        /// Optional MIME type.
        #[arg(long, default_value = "application/octet-stream")]
        mime: String,
    },
    /// Download, verify, reconstruct, and decrypt a file.
    Download {
        /// File row ID.
        file_id: i64,
        /// Destination local file path.
        destination: PathBuf,
        /// Passphrase to unlock the owning volume.
        #[arg(long)]
        passphrase: String,
    },
    /// Transactionally delete a file and drain physical shard deletion jobs.
    Rm {
        /// File row ID.
        file_id: i64,
    },
    /// Run a garbage collection sweep for stale pending shards (>24h).
    Gc {
        /// Age threshold in hours.
        #[arg(long, default_value_t = 24)]
        max_age_hours: u64,
    },
    /// Verify and self-heal a chunk by ID.
    Scrub {
        /// Chunk row ID.
        chunk_id: i64,
    },
    /// Inspect or drain durable background jobs.
    Jobs {
        /// Drain all currently due jobs.
        #[arg(long)]
        drain: bool,
    },
    /// Print Prometheus metrics exposition text.
    Metrics,
}

#[derive(Subcommand)]
enum ProviderAction {
    /// Add a local directory storage provider.
    AddLocal {
        /// Display name.
        name: String,
        /// Directory path.
        root_dir: PathBuf,
    },
    /// Add an S3-compatible storage provider (S3, R2, B2, MinIO).
    AddS3 {
        /// Display name.
        name: String,
        /// Bucket name.
        #[arg(long)]
        bucket: String,
        /// Region.
        #[arg(long, default_value = "us-east-1")]
        region: String,
        /// Access key ID.
        #[arg(long)]
        access_key: String,
        /// Secret access key.
        #[arg(long)]
        secret_key: String,
        /// Custom endpoint URL.
        #[arg(long)]
        endpoint: Option<String>,
        /// Allow HTTP endpoints.
        #[arg(long)]
        allow_http: bool,
    },
    /// List linked providers.
    List,
    /// Run authenticated health probes across all providers.
    Health,
}

#[derive(Subcommand)]
enum VolumeAction {
    /// Create a new Crypto v3 volume.
    Create {
        /// Volume name.
        name: String,
        /// Passphrase.
        #[arg(long)]
        passphrase: String,
        /// Volume kind: standard | enterprise.
        #[arg(long, default_value = "standard")]
        kind: String,
        /// Target provider id (required for enterprise).
        #[arg(long)]
        target_provider_id: Option<i64>,
        /// Data shards (K).
        #[arg(long, default_value_t = 10)]
        data_shards: u16,
        /// Parity shards (M).
        #[arg(long, default_value_t = 4)]
        parity_shards: u16,
    },
    /// List all volumes.
    List,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let secrets: Arc<dyn LocalSecretStore> = if cli.ephemeral_keyring {
        Arc::new(MemorySecretStore::from_bytes([0x42; 32]))
    } else {
        Arc::new(OsKeyringStore::new())
    };
    let engine = AetherEngine::open(&cli.db, secrets).await?;

    match cli.command {
        Commands::Provider { action } => match action {
            ProviderAction::AddLocal { name, root_dir } => {
                let p = engine
                    .add_provider(
                        ProviderKind::Local,
                        &name,
                        &ProviderConfig::Local { root_dir },
                    )
                    .await?;
                println!("Added local provider id={} name={}", p.id, p.display_name);
            }
            ProviderAction::AddS3 {
                name,
                bucket,
                region,
                access_key,
                secret_key,
                endpoint,
                allow_http,
            } => {
                let p = engine
                    .add_provider(
                        ProviderKind::S3,
                        &name,
                        &ProviderConfig::S3 {
                            endpoint_url: endpoint,
                            region,
                            bucket,
                            access_key,
                            secret_key,
                            allow_http,
                            kind: ProviderKind::S3,
                        },
                    )
                    .await?;
                println!("Added S3 provider id={} name={}", p.id, p.display_name);
            }
            ProviderAction::List => {
                for p in engine.store().list_providers().await? {
                    println!(
                        "id={} kind={:?} name={} status={} ewma_ms={:?}",
                        p.id, p.provider_kind, p.display_name, p.status, p.ewma_latency_ms
                    );
                }
            }
            ProviderAction::Health => {
                for h in engine.check_all_providers_health().await? {
                    println!(
                        "id={} name={} status={} latency_ms={:?}",
                        h.provider_id, h.display_name, h.status, h.latency_ms
                    );
                }
            }
        },
        Commands::Volume { action } => match action {
            VolumeAction::Create {
                name,
                passphrase,
                kind,
                target_provider_id,
                data_shards,
                parity_shards,
            } => {
                let vk = match kind.as_str() {
                    "enterprise" => VolumeKind::Enterprise,
                    _ => VolumeKind::Standard,
                };
                let vol = engine
                    .create_volume(
                        &name,
                        "",
                        vk,
                        target_provider_id,
                        data_shards,
                        parity_shards,
                        &SecretString::from(passphrase),
                    )
                    .await?;
                println!("Created volume id={} name={}", vol.id, vol.name);
            }
            VolumeAction::List => {
                for v in engine.store().list_volumes().await? {
                    println!(
                        "id={} name={} kind={:?} v{} ({}+{})",
                        v.id,
                        v.name,
                        v.volume_kind,
                        u8::from(v.crypto_version),
                        v.default_data_shards,
                        v.default_parity_shards
                    );
                }
            }
        },
        Commands::Ls {
            volume_id,
            parent_id,
            passphrase,
        } => {
            let vid: VolumeId = volume_id.parse()?;
            if let Some(pw) = passphrase {
                engine.unlock_volume(&vid, &SecretString::from(pw)).await?;
            }
            let listing = engine.list_directory(&vid, parent_id).await?;
            for d in listing.folders {
                println!("DIR  id={} name={}", d.id, d.name);
            }
            for f in listing.files {
                println!("FILE id={} size={} name={}", f.id, f.size_bytes, f.name);
            }
        }
        Commands::Mkdir {
            volume_id,
            name,
            passphrase,
            parent_id,
        } => {
            let vid: VolumeId = volume_id.parse()?;
            engine
                .unlock_volume(&vid, &SecretString::from(passphrase))
                .await?;
            let folder = engine.create_folder(&vid, parent_id, &name).await?;
            println!("Created folder id={} name={}", folder.id, folder.name);
        }
        Commands::Upload {
            volume_id,
            source,
            passphrase,
            folder_id,
            mime,
        } => {
            let vid: VolumeId = volume_id.parse()?;
            engine
                .unlock_volume(&vid, &SecretString::from(passphrase))
                .await?;
            let file = engine
                .upload_file(
                    &vid,
                    folder_id,
                    &source,
                    &mime,
                    UploadOptions::default(),
                    CancellationToken::new(),
                )
                .await?;
            println!(
                "Uploaded file id={} uuid={} size={}",
                file.id, file.uuid, file.size_bytes
            );
        }
        Commands::Download {
            file_id,
            destination,
            passphrase,
        } => {
            let details = engine.store().get_file_details(file_id).await?;
            engine
                .unlock_volume(&details.file.volume_id, &SecretString::from(passphrase))
                .await?;
            engine
                .download_file(file_id, &destination, CancellationToken::new())
                .await?;
            println!("Downloaded file id={} -> {}", file_id, destination.display());
        }
        Commands::Rm { file_id } => {
            let queued = engine.delete_file(file_id).await?;
            let drained = engine.drain_jobs().await?;
            println!("Deleted file id={file_id}; queued={queued}, drained={drained}");
        }
        Commands::Gc { max_age_hours } => {
            engine.enqueue_gc_sweep(max_age_hours).await?;
            let drained = engine.drain_jobs().await?;
            println!("GC sweep complete (processed {drained} jobs)");
        }
        Commands::Scrub { chunk_id } => {
            engine.enqueue_scrub_chunk(chunk_id).await?;
            let drained = engine.drain_jobs().await?;
            println!("Scrub complete (processed {drained} jobs)");
        }
        Commands::Jobs { drain } => {
            if drain {
                let n = engine.drain_jobs().await?;
                println!("Drained {n} jobs");
            }
            let (counts, jobs) = engine.job_status(20).await?;
            println!(
                "queued={} running={} completed={} failed={}",
                counts.queued, counts.running, counts.completed, counts.failed
            );
            for j in jobs {
                println!(
                    "job id={} type={:?} status={:?} attempts={}/{}",
                    j.id, j.job_type, j.status, j.attempts, j.max_attempts
                );
            }
        }
        Commands::Metrics => {
            print!("{}", engine.render_prometheus_metrics());
        }
    }

    Ok(())
}
