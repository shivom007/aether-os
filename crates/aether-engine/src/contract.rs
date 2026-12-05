//! Typed UI-to-Engine command/event/snapshot contracts (architecture §4.2).

use std::path::PathBuf;

use aether_domain::{
    File, Folder, JobStatus, JobType, ProviderKind, Volume, VolumeId, VolumeKind,
};
use aether_providers::{OAuthProviderKind, ProviderConfig};
use secrecy::SecretString;
use uuid::Uuid;

/// Commands sent from `aether-ui` (or CLI) into `aether-engine`.
#[derive(Debug)]
pub enum EngineCommand {
    /// Create a new volume.
    CreateVolume {
        /// Human-readable name.
        name: String,
        /// Optional description.
        description: String,
        /// Standard vs Enterprise.
        kind: VolumeKind,
        /// Required for Enterprise vaults.
        target_provider_id: Option<i64>,
        /// Volume passphrase.
        passphrase: SecretString,
    },
    /// Unlock a volume into memory.
    UnlockVolume {
        /// Target volume.
        volume_id: VolumeId,
        /// Volume passphrase.
        passphrase: SecretString,
    },
    /// Lock a single volume and wipe its key.
    LockVolume {
        /// Target volume.
        volume_id: VolumeId,
    },
    /// Panic-lock all unlocked volumes.
    LockAllVolumes,
    /// List folders & files in a volume directory.
    ListDirectory {
        /// Target volume.
        volume_id: VolumeId,
        /// Parent folder id (`None` = root).
        parent_id: Option<i64>,
    },
    /// Create a folder.
    CreateFolder {
        /// Target volume.
        volume_id: VolumeId,
        /// Parent folder id (`None` = root).
        parent_id: Option<i64>,
        /// Folder name.
        name: String,
    },
    /// Delete an empty folder.
    DeleteFolder {
        /// Folder row id.
        folder_id: i64,
    },
    /// Delete a file transactionally.
    DeleteFile {
        /// File row id.
        file_id: i64,
    },
    /// Enqueue file uploads.
    EnqueueUploads {
        /// Target volume.
        volume_id: VolumeId,
        /// Target folder (`None` = root).
        parent_id: Option<i64>,
        /// Local file paths.
        paths: Vec<PathBuf>,
    },
    /// Cancel an active transfer.
    CancelTransfer {
        /// Transfer UUID.
        transfer_id: Uuid,
    },
    /// Download a file to a local destination path.
    EnqueueDownload {
        /// File row id.
        file_id: i64,
        /// Destination file path.
        destination: PathBuf,
    },
    /// Start OAuth PKCE browser flow.
    StartOAuthLink {
        /// Provider kind.
        provider: OAuthProviderKind,
        /// OAuth client id.
        client_id: String,
    },
    /// Link a provider using decrypted config.
    LinkProvider {
        /// Display name.
        display_name: String,
        /// Provider configuration.
        config: ProviderConfig,
    },
    /// Unlink a provider.
    UnlinkProvider {
        /// Provider row id.
        provider_id: i64,
    },
    /// Probe health of all linked providers.
    ProbeAllProviders,
    /// Pause or resume the background durable job worker pool.
    SetWorkerPoolPaused {
        /// `true` to pause, `false` to resume.
        paused: bool,
    },
    /// Re-queue all failed durable jobs.
    RetryFailedJobs,
    /// Trigger manual garbage collection sweep.
    RunGarbageCollection,
}

/// Transfer direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    /// Local -> Cloud.
    Upload,
    /// Cloud -> Local.
    Download,
}

/// Transfer lifecycle stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferStage {
    /// Waiting in queue.
    Queued,
    /// Encrypting / Reed-Solomon encoding.
    Encrypting,
    /// Streaming shards to/from providers.
    Transferring,
    /// Completed successfully.
    Complete,
    /// Failed with an error.
    Error,
    /// Cancelled by user.
    Cancelled,
}

/// Snapshot of one active or recently completed transfer (broadcast at <=20 Hz).
#[derive(Debug, Clone)]
pub struct TransferSnapshot {
    /// Unique transfer id.
    pub transfer_id: Uuid,
    /// Target volume id.
    pub volume_id: VolumeId,
    /// Display file name.
    pub name: String,
    /// Upload vs Download.
    pub kind: TransferKind,
    /// Current stage.
    pub stage: TransferStage,
    /// Total bytes (or units) expected.
    pub total_bytes: u64,
    /// Bytes transferred so far.
    pub completed_bytes: u64,
    /// Optional error message.
    pub error: Option<String>,
}

/// Provider health view sent to the UI.
#[derive(Debug, Clone)]
pub struct ProviderHealthView {
    /// Provider row id.
    pub provider_id: i64,
    /// Kind.
    pub kind: ProviderKind,
    /// Label.
    pub display_name: String,
    /// Status string.
    pub status: String,
    /// EWMA latency in ms.
    pub latency_ms: Option<u32>,
}

/// Live worker job event sent to the Workers view.
#[derive(Debug, Clone)]
pub struct JobEventView {
    /// Job row id.
    pub job_id: i64,
    /// Type.
    pub job_type: JobType,
    /// New status.
    pub status: JobStatus,
    /// Attempts so far.
    pub attempts: u32,
    /// Optional error note.
    pub error: Option<String>,
}

/// Toast notification severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    /// Informational.
    Info,
    /// Success.
    Success,
    /// Warning.
    Warning,
    /// Error.
    Error,
}

/// Events pushed from `aether-engine` to `aether-ui`.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// A volume was locked or unlocked.
    VolumeStateChanged {
        /// Volume id.
        volume_id: VolumeId,
        /// `true` if unlocked.
        unlocked: bool,
    },
    /// Volume list refreshed.
    VolumesLoaded(Vec<Volume>),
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
    /// Transfer progress update.
    TransferUpdated(TransferSnapshot),
    /// Provider health updated.
    ProviderHealthUpdated(Vec<ProviderHealthView>),
    /// Background job transition.
    WorkerJobEvent(JobEventView),
    /// Toast notification.
    Toast {
        /// Severity.
        level: ToastLevel,
        /// Message.
        message: String,
    },
}
