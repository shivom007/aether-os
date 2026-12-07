//! Hexagonal UI-to-Engine boundary types (`UiCommand`, `UiEvent`, `UiChannels`).
//!
//! `aether-ui` depends **only** on `aether-domain` and this message contract;
//! it never touches `aether-store`, `aether-providers`, `aether-crypto`, or `aether-engine`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aether_domain::{
    CryptoVersion, File, Folder, Job, MediaMetadata, ProviderKind, Volume, VolumeHealthSummary,
    VolumeId, VolumeKind,
};
use secrecy::SecretString;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

/// OAuth provider kinds selectable in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiOAuthKind {
    /// Google Drive v3.
    GoogleDrive,
    /// Dropbox v2.
    Dropbox,
}

/// Commands dispatched by the UI thread to the async engine bridge.
#[derive(Debug)]
pub enum UiCommand {
    /// Refresh volumes, providers, jobs, and metrics.
    RefreshAll,
    /// Create a new Crypto v3 volume.
    CreateVolume {
        /// Display name.
        name: String,
        /// Optional description.
        description: String,
        /// Standard `K+M` vs Enterprise `1+0`.
        kind: VolumeKind,
        /// Required when `kind == VolumeKind::Enterprise`.
        target_provider_id: Option<i64>,
        /// Data shards (`K`).
        data_shards: u16,
        /// Parity shards (`M`).
        parity_shards: u16,
        /// Passphrase.
        passphrase: SecretString,
    },
    /// Unlock a volume with its passphrase.
    UnlockVolume {
        /// Target volume.
        volume_id: VolumeId,
        /// Passphrase.
        passphrase: SecretString,
        /// Whether to cache the derived VMK in the OS keychain.
        remember_in_keychain: bool,
    },
    /// Attempt quick unlock from the OS keychain.
    TryUnlockKeychain {
        /// Target volume.
        volume_id: VolumeId,
    },
    /// Lock a single volume.
    LockVolume {
        /// Target volume.
        volume_id: VolumeId,
    },
    /// Panic-lock every unlocked volume.
    LockAllVolumes,
    /// Delete an empty volume.
    DeleteVolume {
        /// Target volume.
        volume_id: VolumeId,
    },
    /// List folders and files in `volume_id` under `parent_id`.
    ListDirectory {
        /// Target volume.
        volume_id: VolumeId,
        /// Parent folder (`None` = root).
        parent_id: Option<i64>,
    },
    /// Create a new folder.
    CreateFolder {
        /// Target volume.
        volume_id: VolumeId,
        /// Parent folder (`None` = root).
        parent_id: Option<i64>,
        /// Folder name.
        name: String,
    },
    /// Delete an empty folder.
    DeleteFolder {
        /// Target volume.
        volume_id: VolumeId,
        /// Parent folder to refresh.
        parent_id: Option<i64>,
        /// Folder row id.
        folder_id: i64,
    },
    /// Delete a file transactionally.
    DeleteFile {
        /// Target volume.
        volume_id: VolumeId,
        /// Parent folder to refresh.
        parent_id: Option<i64>,
        /// File row id.
        file_id: i64,
    },
    /// Load chunk/shard details for a file inspector panel.
    InspectFile {
        /// File row id.
        file_id: i64,
    },
    /// Enqueue local file paths for encrypted upload.
    EnqueueUploads {
        /// Target volume.
        volume_id: VolumeId,
        /// Target folder (`None` = root).
        parent_id: Option<i64>,
        /// Local file paths.
        paths: Vec<PathBuf>,
    },
    /// Download and decrypt a file to a local path.
    EnqueueDownload {
        /// File row id.
        file_id: i64,
        /// Destination local file path.
        destination: PathBuf,
    },
    /// Cancel an active upload or download.
    CancelTransfer {
        /// Transfer UUID.
        transfer_id: Uuid,
    },
    /// Link a local/NAS directory storage provider.
    LinkLocalProvider {
        /// Display name.
        display_name: String,
        /// Root directory path.
        root_dir: PathBuf,
    },
    /// Link an S3-compatible provider (S3, R2, B2, MinIO).
    LinkS3Provider {
        /// Display name.
        display_name: String,
        /// Provider kind (`S3`, `R2`, `B2`).
        kind: ProviderKind,
        /// Optional custom endpoint URL.
        endpoint_url: Option<String>,
        /// Region.
        region: String,
        /// Bucket name.
        bucket: String,
        /// Access key id.
        access_key: String,
        /// Secret access key.
        secret_key: String,
        /// Allow plain HTTP (local MinIO).
        allow_http: bool,
    },
    /// Start an OAuth2 PKCE loopback flow for Google Drive or Dropbox.
    StartOAuthLink {
        /// Provider kind.
        provider: UiOAuthKind,
        /// OAuth client id.
        client_id: String,
        /// Optional client secret.
        client_secret: Option<String>,
    },
    /// Unlink a provider.
    UnlinkProvider {
        /// Provider row id.
        provider_id: i64,
    },
    /// Run authenticated health probes across all providers.
    ProbeAllProviders,
    /// Pause or resume the durable background job pool.
    SetWorkerPaused {
        /// `true` to pause.
        paused: bool,
    },
    /// Re-queue all failed background jobs.
    RetryFailedJobs,
    /// Drain all currently due background jobs.
    DrainJobs,
    /// Enqueue and run garbage collection (>24h pending shards).
    RunGc,
    /// Refresh Prometheus exposition text.
    RefreshMetrics,
    /// Update the idle auto-lock timeout in minutes (`0` disables).
    UpdateAutoLockMinutes {
        /// Minutes until idle auto-lock.
        minutes: u64,
    },
    /// Decrypt and return the sealed 200px JPEG thumbnail for `file_id`.
    LoadThumbnail {
        /// File row id.
        file_id: i64,
    },
    /// Open native zero-disk media playback for `file_id`.
    OpenMediaPlayer {
        /// File row id.
        file_id: i64,
    },
    /// Toggle play/pause on the active native media session.
    MediaTogglePlay,
    /// Seek active native media playback to `position_secs`.
    MediaSeek {
        /// Target timestamp in seconds.
        position_secs: f64,
    },
    /// Close active native media playback and purge its bridges.
    CloseMediaPlayer,
    /// Mount an unlocked volume as an authenticated local VFS/WebDAV drive.
    MountVolume {
        /// Target volume.
        volume_id: VolumeId,
    },
    /// Unmount an active VFS drive and purge staging/inode caches.
    UnmountVolume {
        /// Target volume.
        volume_id: VolumeId,
    },
    /// Unmount every active VFS drive immediately.
    UnmountAllVolumes,
    /// Enqueue proactive `ScrubChunk` self-healing jobs across `volume_id`.
    ScrubVolume {
        /// Target volume.
        volume_id: VolumeId,
    },
    /// Refresh Desktop Tailscale peer server status & paired devices list.
    RefreshPeerStatus,
    /// Update the advertised Tailscale or LAN URL shown in pairing QR codes.
    UpdatePeerUrl {
        /// Base URL (e.g. `https://100.x.y.z:17443`).
        url: String,
    },
    /// Enable or disable delegated pairing session generation from paired mobile devices.
    SetDelegatedPairingEnabled {
        /// Whether paired peers may request new Desktop QR pairing sessions remotely.
        enabled: bool,
    },
    /// Copy sensitive text (recovery key, pairing code, drive endpoint) to the OS clipboard
    /// with cloud-sync exclusion hints and automatic expiry clearing.
    CopySecretToClipboard {
        /// Sensitive string to copy.
        value: String,
    },
    /// Toggle OS screen-capture / screenshot exclusion on the active Desktop window (Windows).
    SetWindowCaptureProtected {
        /// When `true`, exclude Desktop window from capture while sensitive modals are open.
        protected: bool,
    },
    /// Generate a fresh single-use 2-minute pairing code for Android.
    GeneratePairingCode,
    /// Cancel any active unused pairing session.
    CancelPairingCode,
    /// Revoke an already-paired mobile device so its token stops working.
    RevokePairedDevice {
        /// Device identifier.
        device_id: String,
    },
    /// Sync catalog and providers with paired mobile peers and refresh local state.
    SyncPeers,
    /// Pin or unpin a file for encrypted offline access.
    SetFilePinned {
        /// Target file row id.
        file_id: i64,
        /// Desired pin state.
        pinned: bool,
    },
    /// Query chunk/shard redundancy health metrics for `volume_id`.
    LoadVolumeHealth {
        /// Target volume id.
        volume_id: VolumeId,
    },
    /// Generate (or rotate) a zero-knowledge recovery kit wrapping `volume_id`'s VMK.
    GenerateRecoveryKit {
        /// Target unlocked volume id.
        volume_id: VolumeId,
    },
    /// Check whether `volume_id` has a recovery kit stored in the catalog.
    CheckVolumeHasRecoveryKit {
        /// Target volume id.
        volume_id: VolumeId,
    },
    /// Unlock `volume_id` using a recovery key (`AETH-XXXX-...`).
    RecoverVolumeWithKit {
        /// Target volume id.
        volume_id: VolumeId,
        /// Printable recovery key string.
        recovery_key: String,
        /// Whether to cache the recovered VMK in OS keychain.
        remember_in_keychain: bool,
    },
    /// Re-encode and migrate all chunks of `volume_id` across storage topologies.
    MigrateVolumeStorage {
        /// Target volume id.
        volume_id: VolumeId,
        /// Target volume kind (`Standard` or `Enterprise`).
        kind: VolumeKind,
        /// Target provider id (`Some` for `Enterprise`).
        target_provider_id: Option<i64>,
        /// Target data shard count (`K`).
        data_shards: u16,
        /// Target parity shard count (`M`).
        parity_shards: u16,
    },
}

/// Active single-use QR pairing session summary.
#[derive(Debug, Clone)]
pub struct UiPairingSession {
    /// Compact `aether-pair://...` URI encoded into the QR code.
    pub pairing_uri: String,
    /// RFC 3339 expiration timestamp.
    pub expires_at: String,
}

/// Paired mobile/peer device shown in Desktop Settings.
#[derive(Debug, Clone)]
pub struct UiPairedDevice {
    /// Device UUID.
    pub device_id: String,
    /// Friendly name (e.g. `"I2401"`).
    pub device_name: String,
    /// Last synced RFC 3339 timestamp, if any.
    pub last_seen_at: Option<String>,
    /// Whether this device has been revoked.
    pub revoked: bool,
    /// Optional trust delegation provenance (e.g. `"Paired via OnePlus 12"`).
    pub paired_via: Option<String>,
}

/// Snapshot of the embedded Tailscale/LAN peer sync server & paired devices.
#[derive(Debug, Clone)]
pub struct UiPeerState {
    /// Local listen address (e.g. `0.0.0.0:17443`).
    pub listen_addr: String,
    /// Advertised Tailscale or LAN URL baked into pairing codes.
    pub advertised_url: String,
    /// Active single-use pairing code, if generated and still valid.
    pub active_pairing: Option<UiPairingSession>,
    /// Whether paired mobile devices are allowed to mint delegated pairing QR sessions.
    pub delegated_pairing_enabled: bool,
    /// Known paired mobile devices.
    pub paired_devices: Vec<UiPairedDevice>,
}

/// Active mounted virtual drive summary displayed in Volumes and Settings views.
#[derive(Debug, Clone)]
pub struct UiMountInfo {
    /// Mounted volume id.
    pub volume_id: VolumeId,
    /// Display name.
    pub volume_name: String,
    /// Token-authenticated localhost WebDAV URL.
    pub endpoint_url: String,
    /// Platform-specific native mount command hint.
    pub os_mount_hint: String,
    /// Attached OS drive letter or mount path (e.g. `"Z:"` on Windows).
    pub mount_point: Option<String>,
}

/// Live decoded media frame + transport + cache telemetry streamed to the Iced UI.
#[derive(Debug, Clone)]
pub struct UiMediaFrame {
    /// Active file row id.
    pub file_id: i64,
    /// Decrypted file name.
    pub file_name: String,
    /// File MIME type.
    pub mime_type: String,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Tightly packed RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
    /// Current playback position in seconds.
    pub position_secs: f64,
    /// Total duration in seconds, if known.
    pub duration_secs: Option<f64>,
    /// Whether playback is currently running.
    pub playing: bool,
    /// Decoder backend label (`pure-rust-image`, `symphonia-native`, `ffmpeg-hwaccel`, etc.).
    pub backend: String,
    /// Optional status note banner.
    pub status_note: Option<String>,
    /// RAM ring hit count on the seekable stream.
    pub ram_hits: u64,
    /// Encrypted local SSD cache hit count on the seekable stream.
    pub ssd_hits: u64,
    /// Remote/chunk fetch count on the seekable stream.
    pub network_fetches: u64,
    /// Decrypted `MediaMetadata` v1 for track inspection.
    pub metadata: Option<MediaMetadata>,
}

/// Sanitized provider card data shown in the UI.
#[derive(Debug, Clone)]
pub struct UiProviderView {
    /// Row id.
    pub id: i64,
    /// Family.
    pub kind: ProviderKind,
    /// Human label.
    pub display_name: String,
    /// Health status string.
    pub status: String,
    /// EWMA latency in milliseconds.
    pub latency_ms: Option<u32>,
}

/// Transfer direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiTransferKind {
    /// Upload.
    Upload,
    /// Download.
    Download,
}

/// Transfer lifecycle stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiTransferStage {
    /// Queued.
    Queued,
    /// Encrypting.
    Encrypting,
    /// Streaming shards.
    Transferring,
    /// Done.
    Complete,
    /// Failed.
    Error,
    /// Cancelled.
    Cancelled,
}

/// Throttled transfer progress snapshot.
#[derive(Debug, Clone)]
pub struct UiTransferSnapshot {
    /// Transfer UUID.
    pub transfer_id: Uuid,
    /// Owning volume.
    pub volume_id: VolumeId,
    /// File name.
    pub name: String,
    /// Direction.
    pub kind: UiTransferKind,
    /// Stage.
    pub stage: UiTransferStage,
    /// Total bytes.
    pub total_bytes: u64,
    /// Completed bytes.
    pub completed_bytes: u64,
    /// Optional error message.
    pub error: Option<String>,
}

/// Summary job counts for the Workers view.
#[derive(Debug, Clone, Default)]
pub struct UiJobCounts {
    /// Queued count.
    pub queued: u64,
    /// Running count.
    pub running: u64,
    /// Completed count.
    pub completed: u64,
    /// Failed count.
    pub failed: u64,
}

/// Inspected file metadata & shard distribution summary.
#[derive(Debug, Clone)]
pub struct UiFileDetails {
    /// File row.
    pub file: File,
    /// Number of chunks.
    pub chunk_count: usize,
    /// Total allocated shards across chunks.
    pub shard_count: usize,
    /// Healthy shards count.
    pub healthy_shards: usize,
    /// Crypto envelope version.
    pub crypto_version: CryptoVersion,
    /// Reed-Solomon profile label (e.g. `10+4 leopard_simd`).
    pub codec_label: String,
}

/// Toast notification severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiToastLevel {
    /// Info.
    Info,
    /// Success.
    Success,
    /// Warning.
    Warning,
    /// Error.
    Error,
}

/// Events pushed from the async engine bridge to the Iced UI.
#[derive(Debug, Clone)]
pub enum UiEvent {
    /// Full volume list and currently unlocked volume ids.
    VolumesLoaded {
        /// All volumes.
        volumes: Vec<Volume>,
        /// Unlocked ids.
        unlocked_ids: Vec<VolumeId>,
    },
    /// Lock state changed for one volume.
    VolumeLockChanged {
        /// Volume id.
        volume_id: VolumeId,
        /// `true` if unlocked.
        unlocked: bool,
    },
    /// Directory contents loaded.
    DirectoryLoaded {
        /// Volume id.
        volume_id: VolumeId,
        /// Parent folder id.
        parent_id: Option<i64>,
        /// Folders.
        folders: Vec<Folder>,
        /// Files.
        files: Vec<File>,
    },
    /// File details loaded for the inspector drawer.
    FileDetailsLoaded(Box<UiFileDetails>),
    /// Provider list & health loaded.
    ProvidersLoaded(Vec<UiProviderView>),
    /// Whether built-in or reusable OAuth app credentials are available for 1-click linking.
    OAuthAvailability {
        /// True when Google Drive can be connected without entering a manual Client ID.
        google_drive: bool,
        /// True when Dropbox can be connected without entering a manual Client ID.
        dropbox: bool,
    },
    /// Durable job summary & recent rows loaded.
    JobsLoaded {
        /// Aggregate counts.
        counts: UiJobCounts,
        /// Recent jobs.
        jobs: Vec<Job>,
        /// Whether worker pool is paused.
        paused: bool,
    },
    /// Prometheus exposition text loaded.
    MetricsLoaded(String),
    /// OAuth loopback server is listening and the browser URL is ready to open.
    OAuthUrlReady {
        /// Provider display label.
        provider_name: String,
        /// Authorization URL to open in system browser.
        authorize_url: String,
    },
    /// Decrypted 200px JPEG thumbnail loaded from `thumbnail_ref`.
    ThumbnailLoaded {
        /// File row id.
        file_id: i64,
        /// Raw JPEG bytes for GPU texture upload.
        jpeg_bytes: Vec<u8>,
    },
    /// Active media playback session closed cleanly.
    MediaPlayerClosed,
    /// Active VFS drive mount list refreshed.
    MountsUpdated(Vec<UiMountInfo>),
    /// Desktop peer sync status, active QR session, or paired devices updated.
    PeerStateUpdated(UiPeerState),
    /// An incoming peer sync updated the local catalog and providers.
    CatalogSynced,
    /// Desktop-initiated peer sync completed.
    PeerSyncFinished,
    /// Restore and focus the hidden desktop window (e.g., from system tray or duplicate launch).
    RestoreWindow,
    /// Terminate the desktop process cleanly (e.g., from system tray Quit).
    QuitApp,
    /// Updated set of file row ids pinned for offline encrypted access.
    PinnedFilesUpdated(Vec<i64>),
    /// Aggregated chunk & shard health metrics loaded for a volume.
    VolumeHealthLoaded {
        /// Target volume id.
        volume_id: VolumeId,
        /// Redundancy summary.
        summary: VolumeHealthSummary,
    },
    /// Whether `volume_id` has a recovery kit stored in the catalog.
    RecoveryKitStatus {
        /// Target volume id.
        volume_id: VolumeId,
        /// True when a recovery kit exists.
        has_kit: bool,
    },
    /// Newly generated printable recovery kit key for `volume_id`.
    RecoveryKitGenerated {
        /// Target volume id.
        volume_id: VolumeId,
        /// Vault name for presentation.
        volume_name: String,
        /// Secret key (`AETH-XXXX-...`).
        recovery_key: String,
    },
    /// Storage topology migration finished for `volume_id`.
    StorageMigrationCompleted {
        /// Target volume id.
        volume_id: VolumeId,
        /// Number of chunks migrated.
        migrated_chunks: usize,
    },
    /// User-facing notification toast.
    Toast {
        /// Severity.
        level: UiToastLevel,
        /// Message.
        message: String,
    },
}

/// Channel bundle passed from `aether-desktop` into `aether-ui::run_desktop_app`.
#[derive(Clone)]
pub struct UiChannels {
    /// Sender for UI commands.
    pub cmd_tx: mpsc::Sender<UiCommand>,
    /// Receiver for engine events (taken once by the UI subscription).
    pub evt_rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<UiEvent>>>>,
    /// Watch receiver for throttled transfer progress snapshots.
    pub transfers_rx: watch::Receiver<HashMap<Uuid, UiTransferSnapshot>>,
    /// Watch receiver for live native media player frames.
    pub media_frame_rx: watch::Receiver<Option<UiMediaFrame>>,
    /// Display path of the rolling log directory shown in Settings.
    pub log_display_path: String,
}
