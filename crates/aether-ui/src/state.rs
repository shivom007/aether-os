//! Pure MVU application state & deterministic `update` logic.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aether_domain::{
    File, Folder, Job, ProviderKind, Volume, VolumeHealthSummary, VolumeId, VolumeKind,
};
use iced::Task;
use secrecy::SecretString;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::bridge::{
    UiCommand, UiEvent, UiFileDetails, UiJobCounts, UiMediaFrame, UiMountInfo, UiOAuthKind,
    UiPeerState, UiProviderView, UiToastLevel, UiTransferSnapshot, UiTransferStage,
};
use crate::theme::{
    self, AccentPreset, AppearanceSettings, CornerPreset, FontFamilyPreset, FontSizePreset,
    FontStylePreset, FontWeightPreset, ThemeMode,
};

const TOAST_TTL: Duration = Duration::from_secs(4);
const MAX_TOASTS: usize = 3;

/// Active navigation destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Overview dashboard.
    Dashboard,
    /// Multi-provider erasure-coded volumes (`K+M`).
    Volumes,
    /// Single-provider Enterprise vaults (`1+0`).
    EnterpriseVaults,
    /// Directory & file browser for a specific volume.
    Browser(VolumeId),
    /// Native zero-disk media player for a file inside an unlocked volume.
    MediaPlayer {
        /// Owning volume id.
        volume_id: VolumeId,
        /// Target file row id.
        file_id: i64,
    },
    /// Linked cloud providers.
    Providers,
    /// Background durable job workers.
    Workers,
    /// In-process Prometheus exposition & metrics.
    Observability,
    /// Vault auto-lock & database settings.
    Settings,
}

/// Active GPU-ready frame & transport state for [`Route::MediaPlayer`].
#[derive(Debug, Clone)]
pub struct MediaPlayerState {
    /// Latest frame & playback metadata received from `aether-media`.
    pub frame: UiMediaFrame,
    /// Cached Iced GPU image handle built from `frame.rgba`.
    pub handle: Option<iced::widget::image::Handle>,
}

/// Active modal dialog.
#[derive(Debug, Clone)]
pub enum Modal {
    /// No modal shown.
    None,
    /// Create a new Standard or Enterprise volume.
    CreateVolume {
        /// Volume name input.
        name: String,
        /// Description input.
        description: String,
        /// Standard vs Enterprise.
        kind: VolumeKind,
        /// Selected target provider id (for Enterprise).
        target_provider_id: Option<i64>,
        /// `K` input string.
        data_shards: String,
        /// `M` input string.
        parity_shards: String,
        /// Passphrase input.
        passphrase: String,
    },
    /// Unlock a locked volume.
    UnlockVolume {
        /// Volume id.
        volume_id: VolumeId,
        /// Volume name for display.
        volume_name: String,
        /// Passphrase input.
        passphrase: String,
        /// Cache key in OS keychain.
        remember_in_keychain: bool,
        /// Whether recovery-key mode is active instead of passphrase.
        use_recovery_key: bool,
        /// Recovery key input (`AETH-XXXX-...`).
        recovery_key: String,
    },
    /// Create a new folder in the current directory.
    CreateFolder {
        /// Volume id.
        volume_id: VolumeId,
        /// Parent folder id (`None` = root).
        parent_id: Option<i64>,
        /// Folder name input.
        name: String,
    },
    /// Link a local directory provider.
    AddLocalProvider {
        /// Display name input.
        display_name: String,
        /// Directory path input.
        root_dir: String,
    },
    /// Link an S3 / R2 / B2 / MinIO provider.
    AddS3Provider {
        /// Display name.
        display_name: String,
        /// Flavor (`S3`, `R2`, `B2`).
        kind: ProviderKind,
        /// Endpoint URL.
        endpoint_url: String,
        /// Region.
        region: String,
        /// Bucket name.
        bucket: String,
        /// Access key id.
        access_key: String,
        /// Secret access key.
        secret_key: String,
        /// Allow HTTP.
        allow_http: bool,
    },
    /// Start an OAuth2 PKCE loopback flow.
    StartOAuth {
        /// Google Drive vs Dropbox.
        provider: UiOAuthKind,
        /// OAuth client id.
        client_id: String,
        /// Optional OAuth client secret.
        client_secret: String,
    },
    /// Confirm permanent deletion of a vault.
    ConfirmDeleteVault {
        /// Target volume id.
        volume_id: VolumeId,
        /// Display name for confirmation copy.
        volume_name: String,
    },
    /// Present a newly minted printable Vault Recovery Kit secret once.
    RecoveryKitModal {
        /// Target volume id.
        volume_id: VolumeId,
        /// Vault name.
        volume_name: String,
        /// Printable `AETH-XXXX-...` secret key.
        recovery_key: String,
    },
    /// Configure storage migration across Single-cloud (`1+0`) and Multi-cloud (`K+M`).
    MigrateStorageModal {
        /// Target volume id.
        volume_id: VolumeId,
        /// Vault name.
        volume_name: String,
        /// Target storage kind.
        kind: VolumeKind,
        /// Selected provider id for Single-cloud (`Enterprise`).
        target_provider_id: Option<i64>,
        /// Target data shard count (`K`) input.
        data_shards: String,
        /// Target parity shard count (`M`) input.
        parity_shards: String,
    },
}

/// Optional quick action button attached to a toast notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastAction {
    /// Copy a mounted drive address to clipboard.
    CopyAddress(String),
    /// Open an attached OS drive folder in the system file explorer.
    OpenDrive(String),
}

/// Ephemeral toast notification.
#[derive(Debug, Clone)]
pub struct ToastItem {
    /// Unique id.
    pub id: u64,
    /// Severity.
    pub level: UiToastLevel,
    /// Message text (never contains URLs or raw ids).
    pub message: String,
    /// Creation timestamp for 4s auto-dismissal.
    pub created_at: Instant,
    /// Optional inline action button.
    pub action: Option<ToastAction>,
}

/// Recently viewed or uploaded file summary displayed on the Home screen.
#[derive(Debug, Clone)]
pub struct RecentFileItem {
    /// Owning vault id.
    pub volume_id: VolumeId,
    /// Owning vault display name.
    pub volume_name: String,
    /// File catalog row.
    pub file: File,
}

/// Complete UI state held on the Iced thread.
pub struct AppState {
    /// Active route.
    pub route: Route,
    /// Display path of the local SQLite database.
    pub db_display_path: String,
    /// Known volumes.
    pub volumes: Vec<Volume>,
    /// Currently unlocked volume ids.
    pub unlocked_volumes: HashSet<VolumeId>,
    /// Current folder breadcrumb trail: `(folder_id, display_name)`.
    pub breadcrumbs: Vec<(Option<i64>, String)>,
    /// Current folders in the open browser directory.
    pub folders: Vec<Folder>,
    /// Current files in the open browser directory.
    pub files: Vec<File>,
    /// Recent files seen across open vaults for Home.
    pub recent_files: Vec<RecentFileItem>,
    /// Inspected file detail panel, if open.
    pub inspected_file: Option<UiFileDetails>,
    /// Linked providers.
    pub providers: Vec<UiProviderView>,
    /// Durable job counts.
    pub job_counts: UiJobCounts,
    /// Recent durable jobs.
    pub jobs: Vec<Job>,
    /// Whether the durable job pool is paused.
    pub worker_paused: bool,
    /// Prometheus exposition text.
    pub metrics_text: String,
    /// Active & recent transfers keyed by `transfer_id`.
    pub transfers: HashMap<Uuid, UiTransferSnapshot>,
    /// Whether the floating transfer manager is expanded.
    pub transfer_drawer_open: bool,
    /// Active modal dialog.
    pub modal: Modal,
    /// Idle auto-lock timeout in minutes (`0` = disabled).
    pub auto_lock_minutes: u64,
    /// Toast stack (capped at 3, auto-dismissed after 4s).
    pub toasts: Vec<ToastItem>,
    /// Decrypted 200px JPEG thumbnail handles keyed by `file_id`.
    pub thumbnails: HashMap<i64, iced::widget::image::Handle>,
    /// Active native media player state, if open.
    pub media_player: Option<MediaPlayerState>,
    /// Currently mounted virtual drives keyed by `volume_id`.
    pub mounts: HashMap<VolumeId, UiMountInfo>,
    /// Rolling log directory path shown in Settings.
    pub log_display_path: String,
    /// Vault currently showing its inline `"More"` action menu.
    pub open_vault_menu: Option<VolumeId>,
    /// Vault currently shown in the slide-over Details drawer.
    pub details_vault_id: Option<VolumeId>,
    /// Mounted vaults whose Windows command is currently revealed.
    pub revealed_mount_commands: HashSet<VolumeId>,
    /// Whether the 24px bottom performance strip is visible (Settings > Show performance).
    pub show_performance: bool,
    /// Explicit quit flag so closing while `minimize_to_tray` is active exits cleanly when requested from the tray.
    pub quitting: bool,
    /// Client-side search filter for Vaults and File Browser.
    pub search_query: String,
    /// Visual card grid (`true`) vs hairline list table (`false`) for file views.
    pub grid_view: bool,
    /// File currently showing its inline action menu (`⋮`).
    pub open_file_menu: Option<i64>,
    /// Smoothed frame rate when performance strip is visible.
    pub perf_fps: f32,
    /// Smoothed frame render duration in milliseconds.
    pub perf_frame_ms: f32,
    /// Persistent theme, accent, typography & corner customization.
    pub appearance: AppearanceSettings,
    /// Embedded Tailscale/LAN peer sync server & paired mobile devices.
    pub peer_state: Option<UiPeerState>,
    /// Editable advertised peer URL shown in Settings.
    pub peer_url_input: String,
    /// Pre-rendered SVG bytes for the active QR pairing code.
    pub pairing_qr_svg: Option<Vec<u8>>,
    /// Pre-rendered crisp RGBA image handle for the active QR pairing code.
    pub pairing_qr_image: Option<iced::widget::image::Handle>,
    /// Whether a Desktop peer sync is currently running.
    pub sync_in_progress: bool,
    /// File row ids currently pinned for offline encrypted access.
    pub pinned_file_ids: HashSet<i64>,
    /// Loaded vault redundancy health metrics keyed by `volume_id`.
    pub vault_health: HashMap<VolumeId, VolumeHealthSummary>,
    /// Cached flag indicating whether each vault has a stored recovery kit.
    pub recovery_kit_known: HashMap<VolumeId, bool>,
    /// True when Google Drive 1-click OAuth credentials are available.
    pub builtin_oauth_gdrive: bool,
    /// True when Dropbox 1-click OAuth credentials are available.
    pub builtin_oauth_dropbox: bool,
    appearance_path: Option<PathBuf>,
    last_frame_instant: Option<Instant>,
    next_toast_id: u64,
    capture_protected: bool,
    cmd_tx: mpsc::Sender<UiCommand>,
}

/// All Iced UI messages.
#[derive(Debug, Clone)]
pub enum Message {
    /// Navigate to a route.
    Navigate(Route),
    /// Refresh all engine state.
    RefreshAll,
    /// Close active modal.
    CloseModal,

    /// Open the volume creation modal for the specified kind.
    OpenCreateVolume(VolumeKind),
    /// Update the create-volume name field.
    CreateVolNameChanged(String),
    /// Update the create-volume description field.
    CreateVolDescChanged(String),
    /// Select or toggle a provider in the create-volume modal.
    CreateVolProviderSelected(i64),
    /// Update the data shard count input.
    CreateVolDataShardsChanged(String),
    /// Update the parity shard count input.
    CreateVolParityShardsChanged(String),
    /// Update the volume passphrase input.
    CreateVolPassphraseChanged(String),
    /// Submit the volume creation form.
    SubmitCreateVolume,

    /// Open the unlock passphrase modal for a volume.
    OpenUnlockModal(VolumeId),
    /// Update the unlock passphrase field.
    UnlockPassphraseChanged(String),
    /// Toggle saving the unlocked DEK in the OS keychain.
    UnlockRememberToggled(bool),
    /// Submit the unlock passphrase form.
    SubmitUnlockVolume,
    /// Attempt keychain-backed unlock for a volume.
    TryKeychainUnlock(VolumeId),
    /// Lock an unlocked volume and wipe its cached key.
    LockVolume(VolumeId),
    /// Panic-lock all currently unlocked volumes.
    PanicLockAll,
    /// Delete a volume.
    DeleteVolume(VolumeId),

    /// Open a folder inside the active volume browser.
    OpenBrowserFolder(Option<i64>, String),
    /// Navigate back to a breadcrumb depth.
    NavigateBreadcrumb(usize),
    /// Open the new-folder modal.
    OpenCreateFolderModal,
    /// Update the new-folder name input.
    FolderNameChanged(String),
    /// Submit folder creation.
    SubmitCreateFolder,
    /// Delete a folder by ID.
    DeleteFolder(i64),
    /// Delete a file by ID.
    DeleteFile(i64),
    /// Inspect file chunk and encryption details.
    InspectFile(i64),
    /// Close the file inspector drawer.
    CloseInspector,
    /// Open native file picker to upload files.
    PickUploadFiles,
    /// Handle files chosen in the upload picker.
    UploadFilesPicked(Vec<PathBuf>),
    /// Handle a host OS file dropped onto the window.
    FileDropped(PathBuf),
    /// Open native save dialog to download a file.
    PickDownloadPath(i64, String),
    /// Handle destination chosen in the download dialog.
    DownloadPathPicked(i64, Option<PathBuf>),

    /// Toggle visibility of the floating transfer manager.
    ToggleTransferDrawer,
    /// Cancel an active transfer by ID.
    CancelTransfer(Uuid),
    /// Remove completed and failed transfers from the drawer.
    ClearCompletedTransfers,

    /// Open modal to link a local directory provider.
    OpenAddLocalProvider,
    /// Update local provider display name input.
    LocalProvNameChanged(String),
    /// Update local provider path input.
    LocalProvDirChanged(String),
    /// Open native folder picker for a local provider.
    PickLocalProviderDir,
    /// Handle folder chosen for a local provider.
    LocalProviderDirPicked(Option<PathBuf>),
    /// Submit linking a local provider.
    SubmitAddLocalProvider,

    /// Open modal to link an S3-compatible provider.
    OpenAddS3Provider,
    /// Update S3 provider name input.
    S3NameChanged(String),
    /// Select S3 provider variant (S3 / R2 / MinIO / Custom).
    S3KindChanged(ProviderKind),
    /// Update S3 endpoint URL input.
    S3EndpointChanged(String),
    /// Update S3 region input.
    S3RegionChanged(String),
    /// Update S3 bucket input.
    S3BucketChanged(String),
    /// Update S3 access key input.
    S3AccessKeyChanged(String),
    /// Update S3 secret key input.
    S3SecretKeyChanged(String),
    /// Toggle allowing plain HTTP endpoints for S3/MinIO.
    S3AllowHttpToggled(bool),
    /// Submit linking an S3-compatible provider.
    SubmitAddS3Provider,

    /// Open modal to start an OAuth PKCE flow.
    OpenOAuthModal(UiOAuthKind),
    /// Update OAuth client ID input.
    OAuthClientIdChanged(String),
    /// Update OAuth client secret input.
    OAuthClientSecretChanged(String),
    /// Start browser-based OAuth loopback login.
    SubmitOAuthStart,
    /// Probe health for all linked providers.
    CheckProvidersHealth,
    /// Unlink a provider by ID.
    UnlinkProvider(i64),

    /// Pause or resume the background worker pool.
    ToggleWorkerPool,
    /// Retry failed background jobs.
    RetryFailedJobs,
    /// Drain all queued jobs to completion.
    DrainJobs,
    /// Run unreferenced chunk garbage collection.
    RunGc,
    /// Refresh Prometheus observability metrics.
    RefreshMetrics,
    /// Configure the idle auto-lock timeout in minutes.
    SetAutoLockMinutes(u64),

    /// Dismiss a notification toast by ID.
    DismissToast(u64),
    /// Deliver an asynchronous event from the engine bridge.
    EngineEvent(Box<UiEvent>),
    /// Update mirrored transfer snapshots from the watch channel.
    TransfersUpdated(HashMap<Uuid, UiTransferSnapshot>),

    /// Open native zero-disk media playback for a file row.
    OpenMediaPlayer(i64),
    /// Toggle play/pause on the active native media session.
    MediaTogglePlay,
    /// Seek active native media playback to `f64` seconds.
    MediaSeek(f64),
    /// Close active native media playback and return to browser.
    CloseMediaPlayer,
    /// Deliver the latest decoded media frame from the watch channel.
    MediaFrameUpdated(Box<Option<UiMediaFrame>>),

    /// Mount an unlocked volume as an authenticated local drive.
    MountVolume(VolumeId),
    /// Unmount an active drive.
    UnmountVolume(VolumeId),
    /// Unmount all active drives.
    UnmountAllVolumes,
    /// Trigger proactive piece verification across all chunks of a volume.
    ScrubVolume(VolumeId),

    /// Auto-dismiss toasts older than 4 seconds.
    ExpireToasts,
    /// Copy `value` to clipboard and show confirmation toast `confirm_msg`.
    CopyToClipboard(String, String),
    /// Open a mounted OS drive path in the system file explorer.
    OpenMountedDrive(String),
    /// Toggle visibility of the bottom performance status bar.
    ToggleShowPerformance(bool),
    /// Record a rendered frame timestamp when performance stats are visible.
    PerfFrameTick(Instant),
    /// Toggle the inline `"More"` action menu on a vault row.
    ToggleVaultMenu(VolumeId),
    /// Open the Vault Details drawer (the only surface displaying vault IDs).
    OpenVaultDetails(VolumeId),
    /// Close the Vault Details drawer.
    CloseVaultDetails,
    /// Toggle displaying the Windows `net use` mount command for a mounted vault.
    ToggleShowMountCommand(VolumeId),
    /// Ask confirmation before deleting a vault.
    RequestDeleteVault(VolumeId),
    /// Confirm and execute vault deletion.
    ConfirmDeleteVault,
    /// Update the client-side search filter string.
    SearchQueryChanged(String),
    /// Switch between visual card grid (`true`) and table list (`false`).
    SetGridView(bool),
    /// Toggle the inline action menu on a file card.
    ToggleFileMenu(i64),
    /// Change the active surface theme preset.
    SetThemeMode(ThemeMode),
    /// Change the active brand & highlight accent color.
    SetAccentPreset(AccentPreset),
    /// Change the active UI font family.
    SetFontFamily(FontFamilyPreset),
    /// Change the active UI font style (normal vs italic).
    SetFontStyle(FontStylePreset),
    /// Change the active UI base font weight.
    SetFontWeight(FontWeightPreset),
    /// Change the global UI text size scale.
    SetFontSize(FontSizePreset),
    /// Change the corner radius preset.
    SetCornerPreset(CornerPreset),
    /// Reset all appearance & typography settings back to defaults.
    ResetAppearance,
    /// Edit the advertised Tailscale/LAN peer URL input.
    PeerUrlInputChanged(String),
    /// Save the edited peer URL to Desktop peer server.
    SavePeerUrl,
    /// Request a fresh single-use 2-minute QR pairing code.
    GeneratePairingCode,
    /// Cancel any active pairing session.
    CancelPairingCode,
    /// Revoke an already-paired mobile device.
    RevokePairedDevice(String),
    /// Trigger an immediate peer sync & catalog refresh from Desktop.
    SyncPeers,
    /// Toggle whether paired mobile phones are allowed to mint delegated sub-pairings.
    ToggleDelegatedPairing(bool),
    /// Toggle minimize-to-tray behavior on window close.
    ToggleMinimizeToTray(bool),
    /// Window close event intercepted from Iced (`exit_on_close_request(false)`).
    WindowCloseRequested(iced::window::Id),
    /// Restore and focus the hidden desktop window.
    RestoreWindow,
    /// Exit the desktop application immediately (e.g., tray menu Quit).
    QuitApp,
    /// Switch between passphrase and recovery-key unlock modes in the modal.
    ToggleUnlockRecoveryMode(bool),
    /// Update the recovery key string inside the unlock modal.
    UnlockRecoveryKeyChanged(String),
    /// Toggle persistent offline pinning for `file_id`.
    ToggleFilePinned(i64, bool),
    /// Generate (or rotate) a zero-knowledge recovery kit for `volume_id`.
    GenerateRecoveryKit(VolumeId),
    /// Save an offline HTML recovery sheet and open it in the browser/print viewer.
    ExportRecoveryKitHtml(String, String),
    /// Open the storage topology migration dialog for `volume_id`.
    OpenMigrateStorageModal(VolumeId),
    /// Select target vault kind (`Standard` vs `Enterprise`) inside migrate modal.
    MigrateKindSelected(VolumeKind),
    /// Select target storage provider inside migrate modal.
    MigrateProviderSelected(i64),
    /// Edit target `K` shard count inside migrate modal.
    MigrateDataShardsChanged(String),
    /// Edit target `M` parity shard count inside migrate modal.
    MigrateParityShardsChanged(String),
    /// Execute storage topology migration for the selected vault.
    SubmitMigrateStorage,
}

impl AppState {
    /// Construct initial UI state and dispatch an initial `RefreshAll` command.
    pub fn new(cmd_tx: mpsc::Sender<UiCommand>, db_display_path: String) -> (Self, Task<Message>) {
        let appearance_path = if db_display_path == "test.db" {
            None
        } else {
            Path::new(&db_display_path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.join("appearance.json"))
        };
        let appearance = appearance_path
            .as_deref()
            .map(AppearanceSettings::load_from_path)
            .unwrap_or_default();
        theme::set_active_appearance(appearance);

        let state = Self {
            route: Route::Dashboard,
            db_display_path,
            volumes: Vec::new(),
            unlocked_volumes: HashSet::new(),
            breadcrumbs: vec![(None, "Root".to_owned())],
            folders: Vec::new(),
            files: Vec::new(),
            recent_files: Vec::new(),
            inspected_file: None,
            providers: Vec::new(),
            job_counts: UiJobCounts::default(),
            jobs: Vec::new(),
            worker_paused: false,
            metrics_text: "No metrics loaded.".to_owned(),
            transfers: HashMap::new(),
            transfer_drawer_open: true,
            modal: Modal::None,
            auto_lock_minutes: 15,
            toasts: Vec::new(),
            thumbnails: HashMap::new(),
            media_player: None,
            mounts: HashMap::new(),
            log_display_path: "./logs".to_owned(),
            open_vault_menu: None,
            details_vault_id: None,
            revealed_mount_commands: HashSet::new(),
            show_performance: false,
            quitting: false,
            search_query: String::new(),
            grid_view: true,
            open_file_menu: None,
            perf_fps: 0.0,
            perf_frame_ms: 0.0,
            appearance,
            peer_state: None,
            peer_url_input: String::new(),
            pairing_qr_svg: None,
            pairing_qr_image: None,
            sync_in_progress: false,
            pinned_file_ids: HashSet::new(),
            vault_health: HashMap::new(),
            recovery_kit_known: HashMap::new(),
            builtin_oauth_gdrive: false,
            builtin_oauth_dropbox: false,
            appearance_path,
            last_frame_instant: None,
            next_toast_id: 1,
            capture_protected: false,
            cmd_tx,
        };
        state.send_cmd(UiCommand::RefreshAll);
        (state, Task::none())
    }

    fn apply_and_save_appearance(&self) {
        theme::set_active_appearance(self.appearance);
        if let Some(ref path) = self.appearance_path {
            self.appearance.save_to_path(path);
        }
    }

    fn send_cmd(&self, cmd: UiCommand) {
        let _ = self.cmd_tx.try_send(cmd);
    }

    fn push_toast(&mut self, level: UiToastLevel, message: impl Into<String>) {
        self.push_toast_with_action(level, message, None);
    }

    fn push_toast_with_action(
        &mut self,
        level: UiToastLevel,
        message: impl Into<String>,
        action: Option<ToastAction>,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        let clean = sanitize_toast_text(&message.into());
        self.toasts.push(ToastItem {
            id,
            level,
            message: clean,
            created_at: Instant::now(),
            action,
        });
        if self.toasts.len() > MAX_TOASTS {
            let overflow = self.toasts.len() - MAX_TOASTS;
            self.toasts.drain(..overflow);
        }
    }

    fn current_parent_id(&self) -> Option<i64> {
        self.breadcrumbs.last().and_then(|(id, _)| *id)
    }

    fn should_exclude_capture(&self) -> bool {
        matches!(
            &self.modal,
            Modal::CreateVolume { .. }
                | Modal::UnlockVolume { .. }
                | Modal::AddS3Provider { .. }
                | Modal::StartOAuth { .. }
                | Modal::RecoveryKitModal { .. }
        ) || (self.route == Route::Settings
            && self
                .peer_state
                .as_ref()
                .and_then(|p| p.active_pairing.as_ref())
                .is_some())
    }

    fn sync_capture_protection(&mut self) {
        let desired = self.should_exclude_capture();
        if desired != self.capture_protected {
            self.capture_protected = desired;
            self.send_cmd(UiCommand::SetWindowCaptureProtected { protected: desired });
        }
    }

    /// Pure MVU state reducer.
    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.update_inner(message);
        self.sync_capture_protection();
        task
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Navigate(route) => {
                self.open_vault_menu = None;
                self.open_file_menu = None;
                self.details_vault_id = None;
                self.search_query.clear();
                if !matches!(route, Route::MediaPlayer { .. }) && self.media_player.is_some() {
                    self.media_player = None;
                    self.send_cmd(UiCommand::CloseMediaPlayer);
                }
                if let Route::Browser(ref vol_id) = route {
                    self.breadcrumbs = vec![(None, "Root".to_owned())];
                    self.inspected_file = None;
                    if !self.unlocked_volumes.contains(vol_id) {
                        self.send_cmd(UiCommand::TryUnlockKeychain {
                            volume_id: vol_id.clone(),
                        });
                    }
                    self.send_cmd(UiCommand::ListDirectory {
                        volume_id: vol_id.clone(),
                        parent_id: None,
                    });
                } else if route == Route::Observability {
                    self.send_cmd(UiCommand::RefreshMetrics);
                } else if route == Route::Workers || route == Route::Settings {
                    self.send_cmd(UiCommand::RefreshAll);
                }
                self.route = route;
                Task::none()
            }
            Message::RefreshAll => {
                self.send_cmd(UiCommand::RefreshAll);
                Task::none()
            }
            Message::CloseModal => {
                self.modal = Modal::None;
                Task::none()
            }

            // --- Create Volume ---
            Message::OpenCreateVolume(kind) => {
                let default_provider = self.providers.first().map(|p| p.id);
                self.modal = Modal::CreateVolume {
                    name: String::new(),
                    description: String::new(),
                    kind,
                    target_provider_id: default_provider,
                    data_shards: if kind == VolumeKind::Enterprise {
                        "1".into()
                    } else {
                        "10".into()
                    },
                    parity_shards: if kind == VolumeKind::Enterprise {
                        "0".into()
                    } else {
                        "4".into()
                    },
                    passphrase: String::new(),
                };
                Task::none()
            }
            Message::CreateVolNameChanged(v) => {
                if let Modal::CreateVolume { name, .. } = &mut self.modal {
                    *name = v;
                }
                Task::none()
            }
            Message::CreateVolDescChanged(v) => {
                if let Modal::CreateVolume { description, .. } = &mut self.modal {
                    *description = v;
                }
                Task::none()
            }
            Message::CreateVolProviderSelected(pid) => {
                if let Modal::CreateVolume {
                    target_provider_id, ..
                } = &mut self.modal
                {
                    *target_provider_id = Some(pid);
                }
                Task::none()
            }
            Message::CreateVolDataShardsChanged(v) => {
                if let Modal::CreateVolume { data_shards, .. } = &mut self.modal {
                    *data_shards = v;
                }
                Task::none()
            }
            Message::CreateVolParityShardsChanged(v) => {
                if let Modal::CreateVolume { parity_shards, .. } = &mut self.modal {
                    *parity_shards = v;
                }
                Task::none()
            }
            Message::CreateVolPassphraseChanged(v) => {
                if let Modal::CreateVolume { passphrase, .. } = &mut self.modal {
                    *passphrase = v;
                }
                Task::none()
            }
            Message::SubmitCreateVolume => {
                if let Modal::CreateVolume {
                    name,
                    description,
                    kind,
                    target_provider_id,
                    data_shards,
                    parity_shards,
                    passphrase,
                } = &self.modal
                {
                    let trimmed_name = name.trim();
                    if trimmed_name.is_empty() || passphrase.is_empty() {
                        self.push_toast(
                            UiToastLevel::Warning,
                            "Volume name and passphrase are required.",
                        );
                        return Task::none();
                    }
                    if *kind == VolumeKind::Enterprise && target_provider_id.is_none() {
                        self.push_toast(
                            UiToastLevel::Warning,
                            "Enterprise Vault requires a linked target provider.",
                        );
                        return Task::none();
                    }
                    let k = data_shards.trim().parse::<u16>().unwrap_or(10).max(1);
                    let m = parity_shards.trim().parse::<u16>().unwrap_or(4);
                    self.send_cmd(UiCommand::CreateVolume {
                        name: trimmed_name.to_owned(),
                        description: description.trim().to_owned(),
                        kind: *kind,
                        target_provider_id: *target_provider_id,
                        data_shards: k,
                        parity_shards: m,
                        passphrase: SecretString::from(passphrase.clone()),
                    });
                    self.modal = Modal::None;
                }
                Task::none()
            }

            // --- Unlock / Lock ---
            Message::OpenUnlockModal(vol_id) => {
                let vol_name = self
                    .volumes
                    .iter()
                    .find(|v| v.id == vol_id)
                    .map(|v| v.name.clone())
                    .unwrap_or_else(|| vol_id.to_string());
                self.send_cmd(UiCommand::CheckVolumeHasRecoveryKit {
                    volume_id: vol_id.clone(),
                });
                self.modal = Modal::UnlockVolume {
                    volume_id: vol_id,
                    volume_name: vol_name,
                    passphrase: String::new(),
                    remember_in_keychain: false,
                    use_recovery_key: false,
                    recovery_key: String::new(),
                };
                Task::none()
            }
            Message::UnlockPassphraseChanged(v) => {
                if let Modal::UnlockVolume { passphrase, .. } = &mut self.modal {
                    *passphrase = v;
                }
                Task::none()
            }
            Message::UnlockRememberToggled(flag) => {
                if let Modal::UnlockVolume {
                    remember_in_keychain,
                    ..
                } = &mut self.modal
                {
                    *remember_in_keychain = flag;
                }
                Task::none()
            }
            Message::SubmitUnlockVolume => {
                if let Modal::UnlockVolume {
                    volume_id,
                    passphrase,
                    remember_in_keychain,
                    use_recovery_key,
                    recovery_key,
                    ..
                } = &self.modal
                {
                    if *use_recovery_key {
                        if recovery_key.trim().is_empty() {
                            self.push_toast(
                                UiToastLevel::Warning,
                                "Enter your recovery key (AETH-XXXX-...).",
                            );
                            return Task::none();
                        }
                        self.send_cmd(UiCommand::RecoverVolumeWithKit {
                            volume_id: volume_id.clone(),
                            recovery_key: recovery_key.trim().to_owned(),
                            remember_in_keychain: *remember_in_keychain,
                        });
                    } else {
                        if passphrase.is_empty() {
                            self.push_toast(
                                UiToastLevel::Warning,
                                "Enter your volume passphrase.",
                            );
                            return Task::none();
                        }
                        self.send_cmd(UiCommand::UnlockVolume {
                            volume_id: volume_id.clone(),
                            passphrase: SecretString::from(passphrase.clone()),
                            remember_in_keychain: *remember_in_keychain,
                        });
                    }
                    self.modal = Modal::None;
                }
                Task::none()
            }
            Message::TryKeychainUnlock(vol_id) => {
                self.send_cmd(UiCommand::TryUnlockKeychain { volume_id: vol_id });
                Task::none()
            }
            Message::LockVolume(vol_id) => {
                self.open_vault_menu = None;
                self.revealed_mount_commands.remove(&vol_id);
                self.send_cmd(UiCommand::LockVolume { volume_id: vol_id });
                Task::none()
            }
            Message::PanicLockAll => {
                self.open_vault_menu = None;
                self.thumbnails.clear();
                self.media_player = None;
                self.mounts.clear();
                self.revealed_mount_commands.clear();
                self.recent_files.clear();
                self.send_cmd(UiCommand::LockAllVolumes);
                Task::none()
            }
            Message::MountVolume(vol_id) => {
                self.open_vault_menu = None;
                self.send_cmd(UiCommand::MountVolume { volume_id: vol_id });
                Task::none()
            }
            Message::UnmountVolume(vol_id) => {
                self.open_vault_menu = None;
                self.revealed_mount_commands.remove(&vol_id);
                self.send_cmd(UiCommand::UnmountVolume { volume_id: vol_id });
                Task::none()
            }
            Message::UnmountAllVolumes => {
                self.open_vault_menu = None;
                self.revealed_mount_commands.clear();
                self.send_cmd(UiCommand::UnmountAllVolumes);
                Task::none()
            }
            Message::ScrubVolume(vol_id) => {
                self.open_vault_menu = None;
                self.send_cmd(UiCommand::ScrubVolume { volume_id: vol_id });
                Task::none()
            }
            Message::DeleteVolume(vol_id) => {
                self.open_vault_menu = None;
                self.send_cmd(UiCommand::DeleteVolume { volume_id: vol_id });
                Task::none()
            }

            // --- Browser & Transfers ---
            Message::OpenBrowserFolder(folder_id, label) => {
                if let Route::Browser(ref vol_id) = self.route {
                    self.breadcrumbs.push((folder_id, label));
                    self.inspected_file = None;
                    self.send_cmd(UiCommand::ListDirectory {
                        volume_id: vol_id.clone(),
                        parent_id: folder_id,
                    });
                }
                Task::none()
            }
            Message::NavigateBreadcrumb(idx) => {
                if let Route::Browser(ref vol_id) = self.route {
                    if idx < self.breadcrumbs.len() {
                        self.breadcrumbs.truncate(idx + 1);
                        let pid = self.current_parent_id();
                        self.inspected_file = None;
                        self.send_cmd(UiCommand::ListDirectory {
                            volume_id: vol_id.clone(),
                            parent_id: pid,
                        });
                    }
                }
                Task::none()
            }
            Message::OpenCreateFolderModal => {
                if let Route::Browser(ref vol_id) = self.route {
                    self.modal = Modal::CreateFolder {
                        volume_id: vol_id.clone(),
                        parent_id: self.current_parent_id(),
                        name: String::new(),
                    };
                }
                Task::none()
            }
            Message::FolderNameChanged(v) => {
                if let Modal::CreateFolder { name, .. } = &mut self.modal {
                    *name = v;
                }
                Task::none()
            }
            Message::SubmitCreateFolder => {
                if let Modal::CreateFolder {
                    volume_id,
                    parent_id,
                    name,
                } = &self.modal
                {
                    let trimmed = name.trim();
                    if trimmed.is_empty() {
                        self.push_toast(UiToastLevel::Warning, "Folder name must not be empty.");
                        return Task::none();
                    }
                    self.send_cmd(UiCommand::CreateFolder {
                        volume_id: volume_id.clone(),
                        parent_id: *parent_id,
                        name: trimmed.to_owned(),
                    });
                    self.modal = Modal::None;
                }
                Task::none()
            }
            Message::DeleteFolder(folder_id) => {
                if let Route::Browser(ref vol_id) = self.route {
                    self.send_cmd(UiCommand::DeleteFolder {
                        volume_id: vol_id.clone(),
                        parent_id: self.current_parent_id(),
                        folder_id,
                    });
                }
                Task::none()
            }
            Message::DeleteFile(file_id) => {
                self.open_file_menu = None;
                if let Route::Browser(ref vol_id) = self.route {
                    self.inspected_file = None;
                    self.send_cmd(UiCommand::DeleteFile {
                        volume_id: vol_id.clone(),
                        parent_id: self.current_parent_id(),
                        file_id,
                    });
                }
                Task::none()
            }
            Message::InspectFile(file_id) => {
                self.open_file_menu = None;
                self.send_cmd(UiCommand::InspectFile { file_id });
                if self
                    .files
                    .iter()
                    .any(|f| f.id == file_id && f.thumbnail_ref.is_some())
                    && !self.thumbnails.contains_key(&file_id)
                {
                    self.send_cmd(UiCommand::LoadThumbnail { file_id });
                }
                Task::none()
            }
            Message::OpenMediaPlayer(file_id) => {
                self.open_file_menu = None;
                let vol_id = match &self.route {
                    Route::Browser(v) => v.clone(),
                    Route::MediaPlayer { volume_id, .. } => volume_id.clone(),
                    _ => match self
                        .recent_files
                        .iter()
                        .find(|r| r.file.id == file_id)
                        .map(|r| r.volume_id.clone())
                    {
                        Some(v) => v,
                        None => return Task::none(),
                    },
                };
                self.media_player = None;
                self.route = Route::MediaPlayer {
                    volume_id: vol_id,
                    file_id,
                };
                self.send_cmd(UiCommand::OpenMediaPlayer { file_id });
                Task::none()
            }
            Message::MediaTogglePlay => {
                self.send_cmd(UiCommand::MediaTogglePlay);
                Task::none()
            }
            Message::MediaSeek(pos) => {
                self.send_cmd(UiCommand::MediaSeek { position_secs: pos });
                Task::none()
            }
            Message::CloseMediaPlayer => {
                self.media_player = None;
                self.send_cmd(UiCommand::CloseMediaPlayer);
                if let Route::MediaPlayer { ref volume_id, .. } = self.route {
                    let v = volume_id.clone();
                    self.route = Route::Browser(v);
                }
                Task::none()
            }
            Message::CloseInspector => {
                self.inspected_file = None;
                Task::none()
            }
            Message::PickUploadFiles => Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Select files to encrypt & upload")
                        .pick_files()
                        .await
                        .map(|handles| handles.into_iter().map(|h| h.path().to_path_buf()).collect())
                        .unwrap_or_default()
                },
                Message::UploadFilesPicked,
            ),
            Message::UploadFilesPicked(paths) => {
                if !paths.is_empty() {
                    self.enqueue_paths(paths);
                }
                Task::none()
            }
            Message::FileDropped(path) => {
                self.enqueue_paths(vec![path]);
                Task::none()
            }
            Message::PickDownloadPath(file_id, suggested_name) => {
                self.open_file_menu = None;
                Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_title("Save decrypted file")
                            .set_file_name(&suggested_name)
                            .save_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    move |path| Message::DownloadPathPicked(file_id, path),
                )
            }
            Message::DownloadPathPicked(file_id, Some(dest)) => {
                self.transfer_drawer_open = true;
                self.send_cmd(UiCommand::EnqueueDownload {
                    file_id,
                    destination: dest,
                });
                Task::none()
            }
            Message::DownloadPathPicked(_, None) => Task::none(),
            Message::ToggleTransferDrawer => {
                self.transfer_drawer_open = !self.transfer_drawer_open;
                Task::none()
            }
            Message::CancelTransfer(id) => {
                self.send_cmd(UiCommand::CancelTransfer { transfer_id: id });
                Task::none()
            }
            Message::ClearCompletedTransfers => {
                self.transfers.retain(|_, t| {
                    matches!(
                        t.stage,
                        UiTransferStage::Queued
                            | UiTransferStage::Encrypting
                            | UiTransferStage::Transferring
                    )
                });
                Task::none()
            }

            // --- Providers ---
            Message::OpenAddLocalProvider => {
                self.modal = Modal::AddLocalProvider {
                    display_name: "Local Storage".into(),
                    root_dir: String::new(),
                };
                Task::none()
            }
            Message::LocalProvNameChanged(v) => {
                if let Modal::AddLocalProvider { display_name, .. } = &mut self.modal {
                    *display_name = v;
                }
                Task::none()
            }
            Message::LocalProvDirChanged(v) => {
                if let Modal::AddLocalProvider { root_dir, .. } = &mut self.modal {
                    *root_dir = v;
                }
                Task::none()
            }
            Message::PickLocalProviderDir => Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Choose storage folder")
                        .pick_folder()
                        .await
                        .map(|h| h.path().to_path_buf())
                },
                Message::LocalProviderDirPicked,
            ),
            Message::LocalProviderDirPicked(Some(path)) => {
                if let Modal::AddLocalProvider { root_dir, .. } = &mut self.modal {
                    *root_dir = path.display().to_string();
                }
                Task::none()
            }
            Message::LocalProviderDirPicked(None) => Task::none(),
            Message::SubmitAddLocalProvider => {
                if let Modal::AddLocalProvider {
                    display_name,
                    root_dir,
                } = &self.modal
                {
                    if display_name.trim().is_empty() || root_dir.trim().is_empty() {
                        self.push_toast(
                            UiToastLevel::Warning,
                            "Provider name and directory are required.",
                        );
                        return Task::none();
                    }
                    self.send_cmd(UiCommand::LinkLocalProvider {
                        display_name: display_name.trim().to_owned(),
                        root_dir: PathBuf::from(root_dir.trim()),
                    });
                    self.modal = Modal::None;
                }
                Task::none()
            }
            Message::OpenAddS3Provider => {
                self.modal = Modal::AddS3Provider {
                    display_name: "S3 Bucket".into(),
                    kind: ProviderKind::S3,
                    endpoint_url: String::new(),
                    region: "us-east-1".into(),
                    bucket: String::new(),
                    access_key: String::new(),
                    secret_key: String::new(),
                    allow_http: false,
                };
                Task::none()
            }
            Message::S3NameChanged(v) => {
                if let Modal::AddS3Provider { display_name, .. } = &mut self.modal {
                    *display_name = v;
                }
                Task::none()
            }
            Message::S3KindChanged(k) => {
                if let Modal::AddS3Provider { kind, .. } = &mut self.modal {
                    *kind = k;
                }
                Task::none()
            }
            Message::S3EndpointChanged(v) => {
                if let Modal::AddS3Provider { endpoint_url, .. } = &mut self.modal {
                    *endpoint_url = v;
                }
                Task::none()
            }
            Message::S3RegionChanged(v) => {
                if let Modal::AddS3Provider { region, .. } = &mut self.modal {
                    *region = v;
                }
                Task::none()
            }
            Message::S3BucketChanged(v) => {
                if let Modal::AddS3Provider { bucket, .. } = &mut self.modal {
                    *bucket = v;
                }
                Task::none()
            }
            Message::S3AccessKeyChanged(v) => {
                if let Modal::AddS3Provider { access_key, .. } = &mut self.modal {
                    *access_key = v;
                }
                Task::none()
            }
            Message::S3SecretKeyChanged(v) => {
                if let Modal::AddS3Provider { secret_key, .. } = &mut self.modal {
                    *secret_key = v;
                }
                Task::none()
            }
            Message::S3AllowHttpToggled(flag) => {
                if let Modal::AddS3Provider { allow_http, .. } = &mut self.modal {
                    *allow_http = flag;
                }
                Task::none()
            }
            Message::SubmitAddS3Provider => {
                if let Modal::AddS3Provider {
                    display_name,
                    kind,
                    endpoint_url,
                    region,
                    bucket,
                    access_key,
                    secret_key,
                    allow_http,
                } = &self.modal
                {
                    if bucket.trim().is_empty()
                        || access_key.trim().is_empty()
                        || secret_key.trim().is_empty()
                    {
                        self.push_toast(
                            UiToastLevel::Warning,
                            "Bucket, access key, and secret key are required.",
                        );
                        return Task::none();
                    }
                    let ep = endpoint_url.trim();
                    self.send_cmd(UiCommand::LinkS3Provider {
                        display_name: display_name.trim().to_owned(),
                        kind: *kind,
                        endpoint_url: if ep.is_empty() {
                            None
                        } else {
                            Some(ep.to_owned())
                        },
                        region: region.trim().to_owned(),
                        bucket: bucket.trim().to_owned(),
                        access_key: access_key.trim().to_owned(),
                        secret_key: secret_key.trim().to_owned(),
                        allow_http: *allow_http,
                    });
                    self.modal = Modal::None;
                }
                Task::none()
            }
            Message::OpenOAuthModal(provider) => {
                let has_auto = match provider {
                    UiOAuthKind::GoogleDrive => self.builtin_oauth_gdrive,
                    UiOAuthKind::Dropbox => self.builtin_oauth_dropbox,
                };
                if has_auto {
                    self.send_cmd(UiCommand::StartOAuthLink {
                        provider,
                        client_id: String::new(),
                        client_secret: None,
                    });
                } else {
                    self.modal = Modal::StartOAuth {
                        provider,
                        client_id: String::new(),
                        client_secret: String::new(),
                    };
                }
                Task::none()
            }
            Message::OAuthClientIdChanged(v) => {
                if let Modal::StartOAuth { client_id, .. } = &mut self.modal {
                    *client_id = v;
                }
                Task::none()
            }
            Message::OAuthClientSecretChanged(v) => {
                if let Modal::StartOAuth { client_secret, .. } = &mut self.modal {
                    *client_secret = v;
                }
                Task::none()
            }
            Message::SubmitOAuthStart => {
                if let Modal::StartOAuth {
                    provider,
                    client_id,
                    client_secret,
                } = &self.modal
                {
                    let has_auto = match provider {
                        UiOAuthKind::GoogleDrive => self.builtin_oauth_gdrive,
                        UiOAuthKind::Dropbox => self.builtin_oauth_dropbox,
                    };
                    if client_id.trim().is_empty() && !has_auto {
                        self.push_toast(UiToastLevel::Warning, "OAuth Client ID is required.");
                        return Task::none();
                    }
                    self.send_cmd(UiCommand::StartOAuthLink {
                        provider: *provider,
                        client_id: client_id.trim().to_owned(),
                        client_secret: if client_secret.trim().is_empty() {
                            None
                        } else {
                            Some(client_secret.trim().to_owned())
                        },
                    });
                    self.modal = Modal::None;
                }
                Task::none()
            }
            Message::CheckProvidersHealth => {
                self.send_cmd(UiCommand::ProbeAllProviders);
                Task::none()
            }
            Message::UnlinkProvider(provider_id) => {
                self.send_cmd(UiCommand::UnlinkProvider { provider_id });
                Task::none()
            }

            // --- Workers / Observability / Settings ---
            Message::ToggleWorkerPool => {
                let next = !self.worker_paused;
                self.worker_paused = next;
                self.send_cmd(UiCommand::SetWorkerPaused { paused: next });
                Task::none()
            }
            Message::RetryFailedJobs => {
                self.send_cmd(UiCommand::RetryFailedJobs);
                Task::none()
            }
            Message::DrainJobs => {
                self.send_cmd(UiCommand::DrainJobs);
                Task::none()
            }
            Message::RunGc => {
                self.send_cmd(UiCommand::RunGc);
                Task::none()
            }
            Message::RefreshMetrics => {
                self.send_cmd(UiCommand::RefreshMetrics);
                Task::none()
            }
            Message::SetAutoLockMinutes(minutes) => {
                self.auto_lock_minutes = minutes;
                self.send_cmd(UiCommand::UpdateAutoLockMinutes { minutes });
                Task::none()
            }

            // --- Events ---
            Message::DismissToast(id) => {
                self.toasts.retain(|t| t.id != id);
                Task::none()
            }
            Message::ExpireToasts => {
                self.toasts.retain(|t| t.created_at.elapsed() < TOAST_TTL);
                Task::none()
            }
            Message::CopyToClipboard(value, confirm_msg) => {
                self.push_toast(UiToastLevel::Success, confirm_msg);
                #[cfg(windows)]
                {
                    self.send_cmd(UiCommand::CopySecretToClipboard { value });
                    Task::none()
                }
                #[cfg(not(windows))]
                {
                    iced::clipboard::write(value)
                }
            }
            Message::OpenMountedDrive(path) => {
                #[cfg(not(test))]
                let _ = open::that(path);
                #[cfg(test)]
                let _ = path;
                Task::none()
            }
            Message::ToggleShowPerformance(enabled) => {
                self.show_performance = enabled;
                if !enabled {
                    self.last_frame_instant = None;
                    self.perf_fps = 0.0;
                    self.perf_frame_ms = 0.0;
                }
                Task::none()
            }
            Message::ToggleMinimizeToTray(enabled) => {
                self.appearance.minimize_to_tray = enabled;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::WindowCloseRequested(id) => {
                if self.quitting || !self.appearance.minimize_to_tray {
                    self.quitting = true;
                    self.send_cmd(UiCommand::UnmountAllVolumes);
                    iced::exit()
                } else {
                    iced::window::change_mode(id, iced::window::Mode::Hidden)
                }
            }
            Message::RestoreWindow => iced::window::get_latest().and_then(|id| {
                Task::batch([
                    iced::window::change_mode(id, iced::window::Mode::Windowed),
                    iced::window::gain_focus(id),
                ])
            }),
            Message::QuitApp => {
                self.quitting = true;
                self.send_cmd(UiCommand::UnmountAllVolumes);
                iced::exit()
            }
            Message::PerfFrameTick(now) => {
                if self.show_performance {
                    if let Some(prev) = self.last_frame_instant {
                        let dt = now.saturating_duration_since(prev).as_secs_f32();
                        if dt > 0.0005 && dt < 2.0 {
                            let ms = dt * 1000.0;
                            let fps = 1.0 / dt;
                            if self.perf_fps <= 0.0 {
                                self.perf_fps = fps;
                                self.perf_frame_ms = ms;
                            } else {
                                self.perf_fps = self.perf_fps * 0.85 + fps * 0.15;
                                self.perf_frame_ms = self.perf_frame_ms * 0.85 + ms * 0.15;
                            }
                        }
                    }
                    self.last_frame_instant = Some(now);
                }
                Task::none()
            }
            Message::ToggleVaultMenu(vol_id) => {
                if self.open_vault_menu.as_ref() == Some(&vol_id) {
                    self.open_vault_menu = None;
                } else {
                    self.open_vault_menu = Some(vol_id);
                }
                Task::none()
            }
            Message::OpenVaultDetails(vol_id) => {
                self.open_vault_menu = None;
                self.send_cmd(UiCommand::LoadVolumeHealth {
                    volume_id: vol_id.clone(),
                });
                self.details_vault_id = Some(vol_id);
                Task::none()
            }
            Message::CloseVaultDetails => {
                self.details_vault_id = None;
                Task::none()
            }
            Message::ToggleShowMountCommand(vol_id) => {
                if !self.revealed_mount_commands.remove(&vol_id) {
                    self.revealed_mount_commands.insert(vol_id);
                }
                Task::none()
            }
            Message::RequestDeleteVault(vol_id) => {
                self.open_vault_menu = None;
                let volume_name = self
                    .volumes
                    .iter()
                    .find(|v| v.id == vol_id)
                    .map(|v| v.name.clone())
                    .unwrap_or_else(|| "this vault".to_owned());
                self.modal = Modal::ConfirmDeleteVault {
                    volume_id: vol_id,
                    volume_name,
                };
                Task::none()
            }
            Message::ConfirmDeleteVault => {
                if let Modal::ConfirmDeleteVault { volume_id, .. } =
                    std::mem::replace(&mut self.modal, Modal::None)
                {
                    self.revealed_mount_commands.remove(&volume_id);
                    if self.details_vault_id.as_ref() == Some(&volume_id) {
                        self.details_vault_id = None;
                    }
                    self.send_cmd(UiCommand::DeleteVolume { volume_id });
                }
                Task::none()
            }
            Message::SearchQueryChanged(q) => {
                self.search_query = q;
                Task::none()
            }
            Message::SetGridView(grid) => {
                self.grid_view = grid;
                self.open_file_menu = None;
                Task::none()
            }
            Message::ToggleFileMenu(file_id) => {
                if self.open_file_menu == Some(file_id) {
                    self.open_file_menu = None;
                } else {
                    self.open_file_menu = Some(file_id);
                }
                Task::none()
            }
            Message::SetThemeMode(mode) => {
                self.appearance.theme = mode;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::SetAccentPreset(accent) => {
                self.appearance.accent = accent;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::SetFontFamily(family) => {
                self.appearance.font_family = family;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::SetFontStyle(style) => {
                self.appearance.font_style = style;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::SetFontWeight(weight) => {
                self.appearance.font_weight = weight;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::SetFontSize(size) => {
                self.appearance.font_size = size;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::SetCornerPreset(corners) => {
                self.appearance.corners = corners;
                self.apply_and_save_appearance();
                Task::none()
            }
            Message::ResetAppearance => {
                self.appearance = AppearanceSettings::default();
                self.apply_and_save_appearance();
                self.push_toast(UiToastLevel::Info, "Appearance reset to defaults");
                Task::none()
            }
            Message::PeerUrlInputChanged(v) => {
                self.peer_url_input = v;
                Task::none()
            }
            Message::SavePeerUrl => {
                let url = self.peer_url_input.trim().to_owned();
                if url.is_empty() {
                    self.push_toast(UiToastLevel::Warning, "Peer address is required");
                } else {
                    self.send_cmd(UiCommand::UpdatePeerUrl { url });
                }
                Task::none()
            }
            Message::GeneratePairingCode => {
                self.send_cmd(UiCommand::GeneratePairingCode);
                Task::none()
            }
            Message::CancelPairingCode => {
                self.send_cmd(UiCommand::CancelPairingCode);
                Task::none()
            }
            Message::RevokePairedDevice(device_id) => {
                self.send_cmd(UiCommand::RevokePairedDevice { device_id });
                Task::none()
            }
            Message::SyncPeers => {
                if !self.sync_in_progress {
                    self.sync_in_progress = true;
                    self.send_cmd(UiCommand::SyncPeers);
                }
                Task::none()
            }
            Message::ToggleDelegatedPairing(enabled) => {
                self.send_cmd(UiCommand::SetDelegatedPairingEnabled { enabled });
                Task::none()
            }
            Message::ToggleUnlockRecoveryMode(flag) => {
                if let Modal::UnlockVolume {
                    use_recovery_key, ..
                } = &mut self.modal
                {
                    *use_recovery_key = flag;
                }
                Task::none()
            }
            Message::UnlockRecoveryKeyChanged(val) => {
                if let Modal::UnlockVolume { recovery_key, .. } = &mut self.modal {
                    *recovery_key = val;
                }
                Task::none()
            }
            Message::ToggleFilePinned(file_id, pinned) => {
                self.open_file_menu = None;
                self.send_cmd(UiCommand::SetFilePinned { file_id, pinned });
                Task::none()
            }
            Message::GenerateRecoveryKit(volume_id) => {
                self.open_vault_menu = None;
                self.send_cmd(UiCommand::GenerateRecoveryKit { volume_id });
                Task::none()
            }
            Message::ExportRecoveryKitHtml(volume_name, recovery_key) => {
                match render_recovery_sheet_html(&volume_name, &recovery_key)
                    .and_then(spawn_one_time_recovery_preview)
                {
                    Ok(url) => {
                        #[cfg(not(test))]
                        let _ = open::that(&url);
                        #[cfg(test)]
                        let _ = url;
                        self.push_toast(
                            UiToastLevel::Success,
                            "Opened printable recovery sheet (one-time preview)",
                        );
                    }
                    Err(e) => self.push_toast(UiToastLevel::Error, e),
                }
                Task::none()
            }
            Message::OpenMigrateStorageModal(volume_id) => {
                self.open_vault_menu = None;
                if let Some(vol) = self.volumes.iter().find(|v| v.id == volume_id) {
                    let default_pid = vol
                        .target_provider_id
                        .or_else(|| self.providers.first().map(|p| p.id));
                    self.modal = Modal::MigrateStorageModal {
                        volume_id: vol.id.clone(),
                        volume_name: vol.name.clone(),
                        kind: vol.volume_kind,
                        target_provider_id: default_pid,
                        data_shards: vol.default_data_shards.max(2).to_string(),
                        parity_shards: vol.default_parity_shards.max(1).to_string(),
                    };
                }
                Task::none()
            }
            Message::MigrateKindSelected(new_kind) => {
                if let Modal::MigrateStorageModal {
                    kind,
                    target_provider_id,
                    ..
                } = &mut self.modal
                {
                    *kind = new_kind;
                    if new_kind == VolumeKind::Enterprise && target_provider_id.is_none() {
                        *target_provider_id = self.providers.first().map(|p| p.id);
                    }
                }
                Task::none()
            }
            Message::MigrateProviderSelected(pid) => {
                if let Modal::MigrateStorageModal {
                    target_provider_id, ..
                } = &mut self.modal
                {
                    *target_provider_id = Some(pid);
                }
                Task::none()
            }
            Message::MigrateDataShardsChanged(v) => {
                if let Modal::MigrateStorageModal { data_shards, .. } = &mut self.modal {
                    *data_shards = v;
                }
                Task::none()
            }
            Message::MigrateParityShardsChanged(v) => {
                if let Modal::MigrateStorageModal { parity_shards, .. } = &mut self.modal {
                    *parity_shards = v;
                }
                Task::none()
            }
            Message::SubmitMigrateStorage => {
                if let Modal::MigrateStorageModal {
                    volume_id,
                    kind,
                    target_provider_id,
                    data_shards,
                    parity_shards,
                    ..
                } = &self.modal
                {
                    if *kind == VolumeKind::Enterprise && target_provider_id.is_none() {
                        self.push_toast(
                            UiToastLevel::Warning,
                            "Select a target provider for Single-cloud migration.",
                        );
                        return Task::none();
                    }
                    let k = data_shards.trim().parse::<u16>().unwrap_or(10).max(1);
                    let m = parity_shards.trim().parse::<u16>().unwrap_or(4);
                    self.send_cmd(UiCommand::MigrateVolumeStorage {
                        volume_id: volume_id.clone(),
                        kind: *kind,
                        target_provider_id: *target_provider_id,
                        data_shards: k,
                        parity_shards: m,
                    });
                    self.modal = Modal::None;
                }
                Task::none()
            }
            Message::TransfersUpdated(snapshot) => {
                self.transfers = snapshot;
                Task::none()
            }
            Message::MediaFrameUpdated(boxed) => {
                if matches!(self.route, Route::MediaPlayer { .. }) {
                    self.media_player = (*boxed).map(|frame| {
                        let handle = if !frame.rgba.is_empty() && frame.width > 0 && frame.height > 0
                        {
                            Some(iced::widget::image::Handle::from_rgba(
                                frame.width,
                                frame.height,
                                frame.rgba.clone(),
                            ))
                        } else {
                            None
                        };
                        MediaPlayerState { frame, handle }
                    });
                }
                Task::none()
            }
            Message::EngineEvent(ev) => {
                match *ev {
                    UiEvent::VolumesLoaded {
                        volumes,
                        unlocked_ids,
                    } => {
                        let valid_ids: HashSet<VolumeId> =
                            volumes.iter().map(|v| v.id.clone()).collect();
                        self.volumes = volumes;
                        self.unlocked_volumes = unlocked_ids.into_iter().collect();
                        self.recent_files.retain(|r| valid_ids.contains(&r.volume_id));
                        self.mounts.retain(|k, _| valid_ids.contains(k));
                        self.revealed_mount_commands
                            .retain(|k| valid_ids.contains(k));
                        if self
                            .open_vault_menu
                            .as_ref()
                            .is_some_and(|v| !valid_ids.contains(v))
                        {
                            self.open_vault_menu = None;
                        }
                        if self
                            .details_vault_id
                            .as_ref()
                            .is_some_and(|v| !valid_ids.contains(v))
                        {
                            self.details_vault_id = None;
                        }
                        let active_removed = match &self.route {
                            Route::Browser(active) => !valid_ids.contains(active),
                            Route::MediaPlayer { volume_id, .. } => {
                                !valid_ids.contains(volume_id)
                            }
                            _ => false,
                        };
                        if active_removed {
                            self.media_player = None;
                            self.breadcrumbs.clear();
                            self.folders.clear();
                            self.files.clear();
                            self.route = Route::Volumes;
                        }
                    }
                    UiEvent::VolumeLockChanged {
                        volume_id,
                        unlocked,
                    } => {
                        if unlocked {
                            self.unlocked_volumes.insert(volume_id.clone());
                            if let Route::Browser(ref active) = self.route {
                                if active == &volume_id {
                                    self.send_cmd(UiCommand::ListDirectory {
                                        volume_id,
                                        parent_id: self.current_parent_id(),
                                    });
                                }
                            }
                        } else {
                            self.unlocked_volumes.remove(&volume_id);
                            self.thumbnails.clear();
                            self.mounts.remove(&volume_id);
                            self.revealed_mount_commands.remove(&volume_id);
                            self.recent_files.retain(|r| r.volume_id != volume_id);
                            if let Route::MediaPlayer { volume_id: ref active, .. } = self.route {
                                if active == &volume_id {
                                    self.media_player = None;
                                    self.route = Route::Browser(volume_id);
                                }
                            }
                        }
                    }
                    UiEvent::DirectoryLoaded {
                        volume_id,
                        parent_id,
                        folders,
                        files,
                    } => {
                        let vol_name = self
                            .volumes
                            .iter()
                            .find(|v| v.id == volume_id)
                            .map(|v| v.name.clone())
                            .unwrap_or_else(|| "Vault".to_owned());
                        for file in &files {
                            self.recent_files.retain(|r| r.file.id != file.id);
                            self.recent_files.push(RecentFileItem {
                                volume_id: volume_id.clone(),
                                volume_name: vol_name.clone(),
                                file: file.clone(),
                            });
                        }
                        self.recent_files
                            .sort_by_key(|item| std::cmp::Reverse(item.file.updated_at));
                        if self.recent_files.len() > 12 {
                            self.recent_files.truncate(12);
                        }

                        if let Route::Browser(ref active) = self.route {
                            if active == &volume_id && parent_id == self.current_parent_id() {
                                let thumb_ids: Vec<i64> = files
                                    .iter()
                                    .filter(|f| {
                                        f.thumbnail_ref.is_some()
                                            && !self.thumbnails.contains_key(&f.id)
                                    })
                                    .take(24)
                                    .map(|f| f.id)
                                    .collect();
                                self.folders = folders;
                                self.files = files;
                                for file_id in thumb_ids {
                                    self.send_cmd(UiCommand::LoadThumbnail { file_id });
                                }
                            }
                        }
                    }
                    UiEvent::FileDetailsLoaded(details) => {
                        self.inspected_file = Some(*details);
                    }
                    UiEvent::ProvidersLoaded(list) => {
                        self.providers = list;
                        if let Modal::CreateVolume {
                            ref mut target_provider_id,
                            ..
                        } = self.modal
                        {
                            let valid = target_provider_id
                                .is_some_and(|id| self.providers.iter().any(|p| p.id == id));
                            if !valid {
                                *target_provider_id = self.providers.first().map(|p| p.id);
                            }
                        }
                    }
                    UiEvent::JobsLoaded {
                        counts,
                        jobs,
                        paused,
                    } => {
                        self.job_counts = counts;
                        self.jobs = jobs;
                        self.worker_paused = paused;
                    }
                    UiEvent::MetricsLoaded(txt) => {
                        self.metrics_text = txt;
                    }
                    UiEvent::OAuthAvailability {
                        google_drive,
                        dropbox,
                    } => {
                        self.builtin_oauth_gdrive = google_drive;
                        self.builtin_oauth_dropbox = dropbox;
                    }
                    UiEvent::OAuthUrlReady {
                        provider_name,
                        authorize_url,
                    } => {
                        self.push_toast(
                            UiToastLevel::Info,
                            format!("Opening browser for {provider_name} authorization..."),
                        );
                        let _ = open::that(authorize_url);
                    }
                    UiEvent::ThumbnailLoaded {
                        file_id,
                        jpeg_bytes,
                    } => {
                        self.thumbnails
                            .insert(file_id, iced::widget::image::Handle::from_bytes(jpeg_bytes));
                    }
                    UiEvent::MediaPlayerClosed => {
                        self.media_player = None;
                        if let Route::MediaPlayer { ref volume_id, .. } = self.route {
                            self.route = Route::Browser(volume_id.clone());
                        }
                    }
                    UiEvent::MountsUpdated(list) => {
                        let newly_mounted: Vec<UiMountInfo> = list
                            .iter()
                            .filter(|m| !self.mounts.contains_key(&m.volume_id))
                            .cloned()
                            .collect();
                        self.mounts = list
                            .into_iter()
                            .map(|m| (m.volume_id.clone(), m))
                            .collect();
                        for m in newly_mounted {
                            if let Some(ref drive) = m.mount_point {
                                let open_target = format!("{drive}\\");
                                #[cfg(not(test))]
                                let _ = open::that(&open_target);
                                self.push_toast_with_action(
                                    UiToastLevel::Success,
                                    format!("Vault mounted as drive {drive}"),
                                    Some(ToastAction::OpenDrive(open_target)),
                                );
                            } else {
                                self.push_toast_with_action(
                                    UiToastLevel::Success,
                                    "Vault mounted as a drive",
                                    Some(ToastAction::CopyAddress(m.endpoint_url)),
                                );
                            }
                        }
                    }
                    UiEvent::PeerStateUpdated(peer_state) => {
                        if self.peer_url_input.is_empty() {
                            self.peer_url_input = peer_state.advertised_url.clone();
                        }
                        self.pairing_qr_image = peer_state
                            .active_pairing
                            .as_ref()
                            .and_then(|s| render_crisp_qr_image(&s.pairing_uri));
                        self.pairing_qr_svg = peer_state.active_pairing.as_ref().and_then(|s| {
                            qrcode::QrCode::with_error_correction_level(
                                s.pairing_uri.as_bytes(),
                                qrcode::EcLevel::L,
                            )
                            .or_else(|_| qrcode::QrCode::new(s.pairing_uri.as_bytes()))
                            .ok()
                            .map(|code| {
                                code.render::<qrcode::render::svg::Color<'_>>()
                                    .min_dimensions(260, 260)
                                    .quiet_zone(true)
                                    .dark_color(qrcode::render::svg::Color("#000000"))
                                    .light_color(qrcode::render::svg::Color("#ffffff"))
                                    .build()
                                    .into_bytes()
                            })
                        });
                        self.peer_state = Some(peer_state);
                    }
                    UiEvent::CatalogSynced => {
                        if let Route::Browser(ref active) = self.route {
                            self.send_cmd(UiCommand::ListDirectory {
                                volume_id: active.clone(),
                                parent_id: self.current_parent_id(),
                            });
                        }
                    }
                    UiEvent::PeerSyncFinished => {
                        self.sync_in_progress = false;
                        if let Route::Browser(ref active) = self.route {
                            self.send_cmd(UiCommand::ListDirectory {
                                volume_id: active.clone(),
                                parent_id: self.current_parent_id(),
                            });
                        }
                    }
                    UiEvent::RestoreWindow => {
                        return iced::window::get_latest().and_then(|id| {
                            Task::batch([
                                iced::window::change_mode(id, iced::window::Mode::Windowed),
                                iced::window::gain_focus(id),
                            ])
                        });
                    }
                    UiEvent::QuitApp => {
                        self.quitting = true;
                        self.send_cmd(UiCommand::UnmountAllVolumes);
                        return iced::exit();
                    }
                    UiEvent::PinnedFilesUpdated(ids) => {
                        self.pinned_file_ids = ids.into_iter().collect();
                    }
                    UiEvent::VolumeHealthLoaded { volume_id, summary } => {
                        self.vault_health.insert(volume_id, summary);
                    }
                    UiEvent::RecoveryKitStatus { volume_id, has_kit } => {
                        self.recovery_kit_known.insert(volume_id, has_kit);
                    }
                    UiEvent::RecoveryKitGenerated {
                        volume_id,
                        volume_name,
                        recovery_key,
                    } => {
                        self.recovery_kit_known.insert(volume_id.clone(), true);
                        self.modal = Modal::RecoveryKitModal {
                            volume_id,
                            volume_name,
                            recovery_key,
                        };
                    }
                    UiEvent::StorageMigrationCompleted { .. } => {}
                    UiEvent::Toast { level, message } => {
                        self.push_toast(level, message);
                    }
                }
                Task::none()
            }
        }
    }

    fn enqueue_paths(&mut self, paths: Vec<PathBuf>) {
        let Route::Browser(ref vol_id) = self.route else {
            self.push_toast(
                UiToastLevel::Warning,
                "Open a vault first to upload dropped files.",
            );
            return;
        };
        let vol_id = vol_id.clone();
        if !self.unlocked_volumes.contains(&vol_id) {
            self.push_toast(
                UiToastLevel::Warning,
                "Unlock this vault before uploading files.",
            );
            let vol_name = self
                .volumes
                .iter()
                .find(|v| v.id == vol_id)
                .map(|v| v.name.clone())
                .unwrap_or_else(|| "Vault".to_owned());
            self.modal = Modal::UnlockVolume {
                volume_id: vol_id,
                volume_name: vol_name,
                passphrase: String::new(),
                remember_in_keychain: false,
                use_recovery_key: false,
                recovery_key: String::new(),
            };
            return;
        }
        self.transfer_drawer_open = true;
        self.send_cmd(UiCommand::EnqueueUploads {
            volume_id: vol_id,
            parent_id: self.current_parent_id(),
            paths,
        });
    }
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Render a self-contained HTML printable Recovery Kit with escaped fields and `no-store` meta tags.
pub fn render_recovery_sheet_html(
    volume_name: &str,
    recovery_key: &str,
) -> Result<String, String> {
    let qr_svg = qrcode::QrCode::new(recovery_key.as_bytes())
        .map_err(|e| format!("failed to encode recovery QR: {e}"))?
        .render::<qrcode::render::svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(qrcode::render::svg::Color("#111827"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    let safe_name = escape_html(volume_name);
    let safe_key = escape_html(recovery_key);
    Ok(format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta http-equiv="Cache-Control" content="no-store"><meta name="referrer" content="no-referrer"><title>Aether-OS Recovery Kit — {safe_name}</title>
<style>
body{{font-family:system-ui,-apple-system,sans-serif;max-width:680px;margin:40px auto;padding:24px;color:#0f172a;}}
.card{{border:2px solid #16a34a;border-radius:12px;padding:28px;background:#f8fafc;}}
.key{{font-family:ui-monospace,Consolas,monospace;font-size:18px;font-weight:700;padding:14px;background:#ffffff;border:1px solid #cbd5e1;border-radius:8px;word-break:break-all;}}
.qr{{margin:18px 0;display:inline-block;padding:12px;background:#fff;border:1px solid #cbd5e1;border-radius:8px;}}
@media print{{button{{display:none;}}}}
</style></head><body><div class="card">
<h1>Aether-OS Zero-Knowledge Recovery Kit</h1>
<p><strong>Vault:</strong> {safe_name}</p>
<p>Keep this printed sheet or offline backup in a secure location. Anyone with this key can unwrap the Volume Master Key.</p>
<div class="key">{safe_key}</div>
<div class="qr">{qr_svg}</div>
<p><button onclick="window.print()">Print Recovery Sheet</button></p>
</div></body></html>"#
    ))
}

/// Serve `html` strictly once over loopback HTTP with `Cache-Control: no-store` (zero temp files on disk)
/// and return the one-time `http://127.0.0.1:<port>/<token>` URL.
pub fn spawn_one_time_recovery_preview(mut html: String) -> Result<String, String> {
    use std::io::{Read, Write};
    use zeroize::Zeroize;

    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("failed to bind local recovery preview socket: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("failed to inspect recovery preview address: {e}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("failed to configure recovery preview socket: {e}"))?;
    let token = Uuid::new_v4().simple().to_string();
    let expected_path = format!("/{token}");
    let url = format!("http://127.0.0.1:{port}{expected_path}");

    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut lines = req.lines();
                    let first = lines.next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let host_ok = lines
                        .filter_map(|l| l.split_once(':'))
                        .find(|(k, _)| k.trim().eq_ignore_ascii_case("host"))
                        .map(|(_, v)| {
                            let h = v.trim();
                            h == format!("127.0.0.1:{port}")
                                || h.eq_ignore_ascii_case(&format!("localhost:{port}"))
                                || h == "127.0.0.1"
                                || h.eq_ignore_ascii_case("localhost")
                        })
                        .unwrap_or(false);

                    if method == "GET" && path == expected_path && host_ok {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store, no-cache, must-revalidate, max-age=0\r\nPragma: no-cache\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            html.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(html.as_bytes());
                        let _ = stream.flush();
                        html.zeroize();
                        return;
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
        html.zeroize();
    });

    Ok(url)
}

fn render_crisp_qr_image(uri: &str) -> Option<iced::widget::image::Handle> {
    let code = qrcode::QrCode::with_error_correction_level(uri.as_bytes(), qrcode::EcLevel::L)
        .or_else(|_| qrcode::QrCode::new(uri.as_bytes()))
        .ok()?;
    let colors = code.to_colors();
    let side = code.width();
    if side == 0 || colors.len() != side * side {
        return None;
    }
    let quiet = 4usize;
    let total_modules = side + quiet * 2;
    let scale = (280usize / total_modules).max(4);
    let img_side = total_modules * scale;
    let mut rgba = vec![255u8; img_side * img_side * 4];
    for my in 0..side {
        for mx in 0..side {
            if matches!(colors[my * side + mx], qrcode::Color::Dark) {
                let py0 = (my + quiet) * scale;
                let px0 = (mx + quiet) * scale;
                for dy in 0..scale {
                    let row = (py0 + dy) * img_side;
                    for dx in 0..scale {
                        let off = (row + px0 + dx) * 4;
                        rgba[off] = 0x00;
                        rgba[off + 1] = 0x00;
                        rgba[off + 2] = 0x00;
                        rgba[off + 3] = 0xff;
                    }
                }
            }
        }
    }
    Some(iced::widget::image::Handle::from_rgba(
        u32::try_from(img_side).ok()?,
        u32::try_from(img_side).ok()?,
        rgba,
    ))
}

/// Strip URLs (`http://...` / `https://...`) so raw local endpoints never appear inside toasts.
pub fn sanitize_toast_text(raw: &str) -> String {
    let mut words = Vec::new();
    for token in raw.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            continue;
        }
        words.push(token);
    }
    let joined = words.join(" ").trim().to_owned();
    if joined.is_empty() {
        "Action completed".to_owned()
    } else {
        joined
    }
}
