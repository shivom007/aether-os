//! # aether-ui
//!
//! Pure-Rust desktop user interface built on Iced (`wgpu` + `tiny-skia`
//! fallback), communicating with the backend engine strictly via typed
//! [`UiCommand`] and [`UiEvent`] channels (architecture §4).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod bridge;
pub mod icons;
pub mod state;
pub mod theme;
pub mod views;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use iced::{Size, Subscription, Task};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub use bridge::{
    UiChannels, UiCommand, UiEvent, UiFileDetails, UiJobCounts, UiMediaFrame, UiMountInfo,
    UiOAuthKind, UiPairedDevice, UiPairingSession, UiPeerState, UiProviderView, UiToastLevel,
    UiTransferKind, UiTransferSnapshot, UiTransferStage,
};
use state::{AppState, Message};

type EventRxCell = OnceLock<Mutex<Option<mpsc::UnboundedReceiver<UiEvent>>>>;
type TransferWatchCell = OnceLock<Mutex<Option<watch::Receiver<HashMap<Uuid, UiTransferSnapshot>>>>>;
type MediaFrameWatchCell = OnceLock<Mutex<Option<watch::Receiver<Option<UiMediaFrame>>>>>;

static ACTIVE_EVT_RX: EventRxCell = OnceLock::new();
static ACTIVE_TRANSFERS_RX: TransferWatchCell = OnceLock::new();
static ACTIVE_MEDIA_RX: MediaFrameWatchCell = OnceLock::new();

fn event_subscription_stream() -> impl futures::Stream<Item = Message> {
    iced::stream::channel(128, |mut output| async move {
        let rx_opt = ACTIVE_EVT_RX
            .get()
            .and_then(|m| m.lock().ok())
            .and_then(|mut g| g.take());
        let Some(mut rx) = rx_opt else {
            std::future::pending::<()>().await;
            return;
        };
        while let Some(ev) = rx.recv().await {
            let _ = futures::SinkExt::send(&mut output, Message::EngineEvent(Box::new(ev))).await;
        }
    })
}

fn transfer_subscription_stream() -> impl futures::Stream<Item = Message> {
    iced::stream::channel(32, |mut output| async move {
        let rx_opt = ACTIVE_TRANSFERS_RX
            .get()
            .and_then(|m| m.lock().ok())
            .and_then(|mut g| g.take());
        let Some(mut rx) = rx_opt else {
            std::future::pending::<()>().await;
            return;
        };
        while rx.changed().await.is_ok() {
            let snap = rx.borrow().clone();
            let _ = futures::SinkExt::send(&mut output, Message::TransfersUpdated(snap)).await;
        }
    })
}

fn media_frame_subscription_stream() -> impl futures::Stream<Item = Message> {
    iced::stream::channel(16, |mut output| async move {
        let rx_opt = ACTIVE_MEDIA_RX
            .get()
            .and_then(|m| m.lock().ok())
            .and_then(|mut g| g.take());
        let Some(mut rx) = rx_opt else {
            std::future::pending::<()>().await;
            return;
        };
        while rx.changed().await.is_ok() {
            let frame = rx.borrow().clone();
            let _ = futures::SinkExt::send(
                &mut output,
                Message::MediaFrameUpdated(Box::new(frame)),
            )
            .await;
        }
    })
}

fn subscriptions(state: &AppState) -> Subscription<Message> {
    let event_sub = iced::event::listen_with(|event, _status, _id| match event {
        iced::Event::Window(iced::window::Event::FileDropped(path)) => {
            Some(Message::FileDropped(path))
        }
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Character(ref ch),
            modifiers,
            ..
        }) if (modifiers.control() || modifiers.logo()) && ch.eq_ignore_ascii_case("l") => {
            Some(Message::PanicLockAll)
        }
        _ => None,
    });
    let evt_sub = Subscription::run_with_id("engine-events", event_subscription_stream());
    let xfer_sub = Subscription::run_with_id("transfer-watch", transfer_subscription_stream());
    let media_sub = Subscription::run_with_id("media-frame", media_frame_subscription_stream());
    let close_sub = iced::window::close_requests().map(Message::WindowCloseRequested);

    let mut subs = vec![event_sub, evt_sub, xfer_sub, media_sub, close_sub];
    if !state.toasts.is_empty() {
        subs.push(iced::time::every(Duration::from_millis(500)).map(|_| Message::ExpireToasts));
    }
    if state.show_performance {
        subs.push(iced::window::frames().map(Message::PerfFrameTick));
    }
    Subscription::batch(subs)
}

/// Launch the native Iced desktop window on the calling main thread.
pub fn run_desktop_app(channels: UiChannels, db_display_path: String) -> iced::Result {
    if let Ok(mut g) = channels.evt_rx.lock() {
        if let Some(rx) = g.take() {
            let cell = ACTIVE_EVT_RX.get_or_init(|| Mutex::new(None));
            if let Ok(mut target) = cell.lock() {
                *target = Some(rx);
            }
        }
    }
    let xfer_cell = ACTIVE_TRANSFERS_RX.get_or_init(|| Mutex::new(None));
    if let Ok(mut target) = xfer_cell.lock() {
        *target = Some(channels.transfers_rx);
    }
    let media_cell = ACTIVE_MEDIA_RX.get_or_init(|| Mutex::new(None));
    if let Ok(mut target) = media_cell.lock() {
        *target = Some(channels.media_frame_rx);
    }

    let cmd_tx = Arc::new(channels.cmd_tx);
    let log_display_path = channels.log_display_path;

    iced::application("Aether-OS", AppState::update, views::view)
        .theme(|state| theme::app_theme(&state.appearance))
        .subscription(subscriptions)
        .exit_on_close_request(false)
        .window(iced::window::Settings {
            size: Size::new(1280.0, 820.0),
            min_size: Some(Size::new(960.0, 620.0)),
            decorations: true,
            ..Default::default()
        })
        .run_with(move || {
            let (mut state, task) = AppState::new((*cmd_tx).clone(), db_display_path.clone());
            state.log_display_path = log_display_path.clone();
            (state, Task::batch([task]))
        })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use aether_domain::{CryptoVersion, Volume, VolumeId, VolumeKind};
    use chrono::Utc;

    use super::*;
    use crate::state::{Modal, Route};

    fn test_app() -> (AppState, mpsc::Receiver<UiCommand>) {
        let (tx, rx) = mpsc::channel(32);
        let (mut state, _) = AppState::new(tx, "test.db".into());
        // Drain initial RefreshAll
        let mut rx_mut = rx;
        let _ = rx_mut.try_recv();
        state.toasts.clear();
        (state, rx_mut)
    }

    fn sample_volume(id: VolumeId, name: &str) -> Volume {
        Volume {
            id,
            name: name.into(),
            description: String::new(),
            master_key_fingerprint: "fp".into(),
            kdf_salt: "c2FsdA==".into(),
            crypto_version: CryptoVersion::V3,
            volume_kind: VolumeKind::Standard,
            target_provider_id: None,
            default_data_shards: 10,
            default_parity_shards: 4,
            encrypted_meta: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn create_volume_modal_validates_and_emits_command() {
        let (mut state, mut rx) = test_app();
        let _ = state.update(Message::OpenCreateVolume(VolumeKind::Standard));
        assert!(matches!(state.modal, Modal::CreateVolume { .. }));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::SetWindowCaptureProtected { protected: true }
        ));

        // Empty submit warns without sending command
        let _ = state.update(Message::SubmitCreateVolume);
        assert!(rx.try_recv().is_err());
        assert_eq!(state.toasts.len(), 1);

        let _ = state.update(Message::CreateVolNameChanged("My Vault".into()));
        let _ = state.update(Message::CreateVolPassphraseChanged("secret123".into()));
        let _ = state.update(Message::SubmitCreateVolume);

        assert!(matches!(state.modal, Modal::None));
        let cmd = rx.try_recv().unwrap();
        assert!(matches!(cmd, UiCommand::CreateVolume { name, .. } if name == "My Vault"));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::SetWindowCaptureProtected { protected: false }
        ));
    }

    #[test]
    fn file_drop_on_unlocked_vs_locked_volume() {
        let (mut state, mut rx) = test_app();
        let vol_id = VolumeId::new();
        let vol = sample_volume(vol_id.clone(), "DropBox");
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumesLoaded {
            volumes: vec![vol],
            unlocked_ids: vec![],
        })));

        // Navigate to locked volume browser
        let _ = state.update(Message::Navigate(Route::Browser(vol_id.clone())));
        while rx.try_recv().is_ok() {}

        // Dropping a file onto a locked volume prompts UnlockVolume modal instead of uploading
        let _ = state.update(Message::FileDropped(PathBuf::from("secret.pdf")));
        assert!(matches!(state.modal, Modal::UnlockVolume { .. }));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::SetWindowCaptureProtected { protected: true }
        ));
        assert!(rx.try_recv().is_err());

        // Mark unlocked via engine event, close modal, drop again -> enqueues upload!
        let _ = state.update(Message::CloseModal);
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumeLockChanged {
            volume_id: vol_id.clone(),
            unlocked: true,
        })));
        while rx.try_recv().is_ok() {}

        let _ = state.update(Message::FileDropped(PathBuf::from("secret.pdf")));
        let cmd = rx.try_recv().unwrap();
        assert!(matches!(
            cmd,
            UiCommand::EnqueueUploads { volume_id, paths, .. }
            if volume_id == vol_id && paths == vec![PathBuf::from("secret.pdf")]
        ));
    }

    #[test]
    fn panic_lock_and_transfer_clear_completed() {
        let (mut state, mut rx) = test_app();
        let _ = state.update(Message::PanicLockAll);
        assert!(matches!(rx.try_recv().unwrap(), UiCommand::LockAllVolumes));

        let id_active = Uuid::new_v4();
        let id_done = Uuid::new_v4();
        let mut map = HashMap::new();
        map.insert(
            id_active,
            UiTransferSnapshot {
                transfer_id: id_active,
                volume_id: VolumeId::new(),
                name: "a.bin".into(),
                kind: UiTransferKind::Upload,
                stage: UiTransferStage::Transferring,
                total_bytes: 100,
                completed_bytes: 50,
                error: None,
            },
        );
        map.insert(
            id_done,
            UiTransferSnapshot {
                transfer_id: id_done,
                volume_id: VolumeId::new(),
                name: "b.bin".into(),
                kind: UiTransferKind::Download,
                stage: UiTransferStage::Complete,
                total_bytes: 100,
                completed_bytes: 100,
                error: None,
            },
        );
        let _ = state.update(Message::TransfersUpdated(map));
        assert_eq!(state.transfers.len(), 2);

        let _ = state.update(Message::ClearCompletedTransfers);
        assert_eq!(state.transfers.len(), 1);
        assert!(state.transfers.contains_key(&id_active));
    }

    #[test]
    fn worker_pool_toggle_emits_command() {
        let (mut state, mut rx) = test_app();
        assert!(!state.worker_paused);
        let _ = state.update(Message::ToggleWorkerPool);
        assert!(state.worker_paused);
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::SetWorkerPaused { paused: true }
        ));
    }

    #[test]
    fn media_player_mvu_flow_and_thumbnails() {
        let (mut state, mut rx) = test_app();
        let vol_id = VolumeId::new();
        let _ = state.update(Message::Navigate(Route::Browser(vol_id.clone())));
        while rx.try_recv().is_ok() {}

        // Receive decrypted thumbnail bytes
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::ThumbnailLoaded {
            file_id: 42,
            jpeg_bytes: vec![0xff, 0xd8, 0xff, 0xd9],
        })));
        assert!(state.thumbnails.contains_key(&42));

        // Open media player for file 42
        let _ = state.update(Message::OpenMediaPlayer(42));
        assert!(matches!(
            state.route,
            Route::MediaPlayer { file_id: 42, .. }
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::OpenMediaPlayer { file_id: 42 }
        ));

        // Deliver a decoded RGBA frame
        let frame = UiMediaFrame {
            file_id: 42,
            file_name: "clip.mp4".into(),
            mime_type: "video/mp4".into(),
            width: 2,
            height: 2,
            rgba: vec![255; 16],
            position_secs: 1.5,
            duration_secs: Some(10.0),
            playing: true,
            backend: "ffmpeg-hwaccel".into(),
            status_note: None,
            ram_hits: 3,
            ssd_hits: 1,
            network_fetches: 2,
            metadata: None,
        };
        let _ = state.update(Message::MediaFrameUpdated(Box::new(Some(frame))));
        assert!(state.media_player.as_ref().and_then(|p| p.handle.as_ref()).is_some());

        // Toggle play & seek emit expected commands
        let _ = state.update(Message::MediaTogglePlay);
        assert!(matches!(rx.try_recv().unwrap(), UiCommand::MediaTogglePlay));
        let _ = state.update(Message::MediaSeek(4.25));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::MediaSeek { position_secs } if (position_secs - 4.25).abs() < 1e-6
        ));

        // Close player returns to browser route
        let _ = state.update(Message::CloseMediaPlayer);
        assert!(state.media_player.is_none());
        assert_eq!(state.route, Route::Browser(vol_id));
        assert!(matches!(rx.try_recv().unwrap(), UiCommand::CloseMediaPlayer));
    }

    #[test]
    fn vfs_mount_scrub_and_lock_cleanup_flow() {
        let (mut state, mut rx) = test_app();
        let vol_id = VolumeId::new();
        let vol = sample_volume(vol_id.clone(), "DriveVault");
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumesLoaded {
            volumes: vec![vol],
            unlocked_ids: vec![vol_id.clone()],
        })));

        // Trigger mount & scrub commands
        let _ = state.update(Message::MountVolume(vol_id.clone()));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::MountVolume { volume_id } if volume_id == vol_id
        ));

        let _ = state.update(Message::ScrubVolume(vol_id.clone()));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::ScrubVolume { volume_id } if volume_id == vol_id
        ));

        // MountsUpdated registers active mount info
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::MountsUpdated(vec![
            UiMountInfo {
                volume_id: vol_id.clone(),
                volume_name: "DriveVault".into(),
                endpoint_url: "http://127.0.0.1:45123/abc".into(),
                os_mount_hint: "net use * \"http://127.0.0.1:45123/abc\"".into(),
                mount_point: None,
            },
        ]))));
        assert!(state.mounts.contains_key(&vol_id));

        // Locking the volume automatically clears its active mount entry from UI state
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumeLockChanged {
            volume_id: vol_id.clone(),
            unlocked: false,
        })));
        assert!(!state.mounts.contains_key(&vol_id));
    }

    #[test]
    fn toasts_cap_at_three_sanitize_urls_and_emit_mount_toast_with_copy_action() {
        let (mut state, _rx) = test_app();
        for i in 1..=5 {
            let _ = state.update(Message::EngineEvent(Box::new(UiEvent::Toast {
                level: UiToastLevel::Info,
                message: format!("Notice {i} http://127.0.0.1:9999/secret"),
            })));
        }
        assert_eq!(state.toasts.len(), 3);
        for t in &state.toasts {
            assert!(!t.message.contains("http://"));
        }

        // Mounting triggers the clean "Vault mounted as a drive" toast with CopyAddress action
        let vol_id = VolumeId::new();
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::MountsUpdated(vec![
            UiMountInfo {
                volume_id: vol_id.clone(),
                volume_name: "Media".into(),
                endpoint_url: "http://127.0.0.1:41234/tok".into(),
                os_mount_hint: "net use * \"http://127.0.0.1:41234/tok\"".into(),
                mount_point: None,
            },
        ]))));
        let last = state.toasts.last().unwrap();
        assert_eq!(last.message, "Vault mounted as a drive");
        assert_eq!(
            last.action,
            Some(state::ToastAction::CopyAddress(
                "http://127.0.0.1:41234/tok".into()
            ))
        );

        let vol_id_os = VolumeId::new();
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::MountsUpdated(vec![
            UiMountInfo {
                volume_id: vol_id_os.clone(),
                volume_name: "Media".into(),
                endpoint_url: "http://127.0.0.1:41235/tok2".into(),
                os_mount_hint: "net use * \"http://127.0.0.1:41235/tok2\"".into(),
                mount_point: Some("Z:".into()),
            },
        ]))));
        let os_toast = state.toasts.last().unwrap();
        assert_eq!(os_toast.message, "Vault mounted as drive Z:");
        assert_eq!(
            os_toast.action,
            Some(state::ToastAction::OpenDrive("Z:\\".into()))
        );

        // Fresh toasts stay active on immediate ExpireToasts check
        let before = state.toasts.len();
        let _ = state.update(Message::ExpireToasts);
        assert_eq!(state.toasts.len(), before);
    }

    #[test]
    fn delete_vault_requires_confirmation_and_performance_bar_toggles() {
        let (mut state, mut rx) = test_app();
        assert!(!state.show_performance);
        let _ = state.update(Message::ToggleShowPerformance(true));
        assert!(state.show_performance);

        let vol_id = VolumeId::new();
        let vol = sample_volume(vol_id.clone(), "Archive");
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumesLoaded {
            volumes: vec![vol],
            unlocked_ids: vec![],
        })));

        // RequestDeleteVault opens confirmation modal without sending DeleteVolume command
        let _ = state.update(Message::RequestDeleteVault(vol_id.clone()));
        assert!(matches!(
            state.modal,
            Modal::ConfirmDeleteVault { ref volume_name, .. } if volume_name == "Archive"
        ));
        assert!(rx.try_recv().is_err());

        // ConfirmDeleteVault closes modal and emits DeleteVolume command
        let _ = state.update(Message::ConfirmDeleteVault);
        assert!(matches!(state.modal, Modal::None));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::DeleteVolume { volume_id } if volume_id == vol_id
        ));

        // SearchQueryChanged updates filter and resets cleanly on Navigate
        let _ = state.update(Message::SearchQueryChanged("video".into()));
        assert_eq!(state.search_query, "video");

        // Grid/List toggle and file menu state transitions
        assert!(state.grid_view);
        let _ = state.update(Message::ToggleFileMenu(99));
        assert_eq!(state.open_file_menu, Some(99));
        let _ = state.update(Message::SetGridView(false));
        assert!(!state.grid_view);
        assert!(state.open_file_menu.is_none());

        let _ = state.update(Message::Navigate(Route::Volumes));
        assert!(state.search_query.is_empty());
    }

    #[test]
    fn appearance_settings_update_reset_and_roundtrip_json() {
        use crate::theme::{
            AccentPreset, AppearanceSettings, CornerPreset, FontFamilyPreset, FontSizePreset,
            FontStylePreset, FontWeightPreset, ThemeMode,
        };

        let (mut state, _rx) = test_app();
        assert_eq!(state.appearance, AppearanceSettings::default());

        let _ = state.update(Message::SetThemeMode(ThemeMode::BasaltDark));
        let _ = state.update(Message::SetAccentPreset(AccentPreset::Glacier));
        let _ = state.update(Message::SetFontFamily(FontFamilyPreset::Georgia));
        let _ = state.update(Message::SetFontStyle(FontStylePreset::Italic));
        let _ = state.update(Message::SetFontWeight(FontWeightPreset::Semibold));
        let _ = state.update(Message::SetFontSize(FontSizePreset::Large));
        let _ = state.update(Message::SetCornerPreset(CornerPreset::Sharp));

        assert_eq!(state.appearance.theme, ThemeMode::BasaltDark);
        assert_eq!(state.appearance.accent, AccentPreset::Glacier);
        assert_eq!(state.appearance.font_family, FontFamilyPreset::Georgia);
        assert_eq!(state.appearance.font_style, FontStylePreset::Italic);
        assert_eq!(state.appearance.font_weight, FontWeightPreset::Semibold);
        assert_eq!(state.appearance.font_size, FontSizePreset::Large);
        assert_eq!(state.appearance.corners, CornerPreset::Sharp);
        assert_eq!(theme::active_appearance(), state.appearance);

        let serialized = serde_json::to_string(&state.appearance).unwrap();
        let decoded: AppearanceSettings = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded, state.appearance);

        let empty_decoded: AppearanceSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty_decoded, AppearanceSettings::default());

        let _ = state.update(Message::ResetAppearance);
        assert_eq!(state.appearance, AppearanceSettings::default());
        assert_eq!(theme::active_appearance(), AppearanceSettings::default());
        assert_eq!(
            state.toasts.last().map(|t| t.message.as_str()),
            Some("Appearance reset to defaults")
        );
    }

    #[test]
    fn recovery_sheet_escapes_html_and_serves_only_once_in_memory() {
        use std::io::{Read, Write};

        let html = crate::state::render_recovery_sheet_html(
            "Vault<script>alert(1)</script>",
            "AETH-SECRET-1234",
        )
        .unwrap();
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("Cache-Control\" content=\"no-store\""));

        let url = crate::state::spawn_one_time_recovery_preview(html).unwrap();
        let addr_and_path = url.strip_prefix("http://").unwrap();
        let (host_port, path) = addr_and_path.split_once('/').unwrap();

        // Wrong token must return 404 without burning the one-time sheet
        let mut wrong = std::net::TcpStream::connect(host_port).unwrap();
        write!(
            wrong,
            "GET /wrong-token HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut wrong_resp = String::new();
        wrong.read_to_string(&mut wrong_resp).unwrap();
        assert!(wrong_resp.starts_with("HTTP/1.1 404"));

        // First legitimate GET succeeds with no-store headers
        let mut ok = std::net::TcpStream::connect(host_port).unwrap();
        write!(
            ok,
            "GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut ok_resp = String::new();
        ok.read_to_string(&mut ok_resp).unwrap();
        assert!(ok_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(ok_resp.contains("Cache-Control: no-store"));
        assert!(ok_resp.contains("AETH-SECRET-1234"));

        // Second GET is rejected (connection closed / refused after one-time wipe)
        let second = std::net::TcpStream::connect(host_port);
        if let Ok(mut s2) = second {
            let _ = write!(
                s2,
                "GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
            );
            let mut buf = String::new();
            let _ = s2.read_to_string(&mut buf);
            assert!(!buf.contains("AETH-SECRET-1234"));
        }
    }

    #[test]
    fn vault_details_drawer_displays_provider_details() {
        use aether_domain::{ProviderKind, VolumeHealthSummary, VolumeProviderUsage};
        use crate::bridge::UiProviderView;

        let (mut state, mut rx) = test_app();
        let ent_id = VolumeId::new();
        let std_id = VolumeId::new();
        let missing_ent_id = VolumeId::new();

        let mut ent = sample_volume(ent_id.clone(), "Single Vault");
        ent.volume_kind = VolumeKind::Enterprise;
        ent.target_provider_id = Some(1);
        ent.default_data_shards = 1;
        ent.default_parity_shards = 0;

        let std_vol = sample_volume(std_id.clone(), "Shared Vault");

        let mut missing_ent = sample_volume(missing_ent_id.clone(), "Orphan Vault");
        missing_ent.volume_kind = VolumeKind::Enterprise;
        missing_ent.target_provider_id = Some(999);

        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::ProvidersLoaded(vec![
            UiProviderView {
                id: 1,
                kind: ProviderKind::Local,
                display_name: "Local NVMe".into(),
                status: "healthy".into(),
                latency_ms: Some(12),
            },
            UiProviderView {
                id: 2,
                kind: ProviderKind::Gdrive,
                display_name: "Google Drive".into(),
                status: "healthy".into(),
                latency_ms: Some(140),
            },
        ]))));
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumesLoaded {
            volumes: vec![ent, std_vol, missing_ent],
            unlocked_ids: vec![ent_id.clone()],
        })));

        // Open details triggers LoadVolumeHealth
        let _ = state.update(Message::OpenVaultDetails(ent_id.clone()));
        assert_eq!(state.details_vault_id.as_ref(), Some(&ent_id));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::LoadVolumeHealth { volume_id } if volume_id == ent_id
        ));

        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumeHealthLoaded {
            volume_id: ent_id.clone(),
            summary: VolumeHealthSummary {
                total_chunks: 1,
                at_risk_chunks: 0,
                total_shards: 1,
                healthy_shards: 1,
                missing_shards: 0,
                corrupted_shards: 0,
                pending_shards: 0,
                providers: vec![VolumeProviderUsage {
                    provider_id: 1,
                    display_name: "Local NVMe".into(),
                    provider_kind: Some(ProviderKind::Local),
                    provider_status: "healthy".into(),
                    latency_ms: Some(12),
                    total_shards: 1,
                    healthy_shards: 1,
                    missing_shards: 0,
                    corrupted_shards: 0,
                    pending_shards: 0,
                }],
            },
        })));
        assert!(views::volumes::details_drawer(&state, &ent_id).is_some());

        // Multi-cloud vault renders per-provider breakdown & empty pool safely
        let _ = state.update(Message::OpenVaultDetails(std_id.clone()));
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::VolumeHealthLoaded {
            volume_id: std_id.clone(),
            summary: VolumeHealthSummary::default(),
        })));
        assert!(views::volumes::details_drawer(&state, &std_id).is_some());

        // Missing provider on Enterprise vault renders cleanly without panicking
        let _ = state.update(Message::OpenVaultDetails(missing_ent_id.clone()));
        assert!(views::volumes::details_drawer(&state, &missing_ent_id).is_some());
    }

    #[test]
    fn oauth_availability_triggers_one_click_or_falls_back_to_modal() {
        use crate::bridge::UiOAuthKind;

        let (mut state, mut rx) = test_app();
        let _ = state.update(Message::EngineEvent(Box::new(UiEvent::OAuthAvailability {
            google_drive: true,
            dropbox: false,
        })));

        // Google Drive available -> 1-click OAuth start without modal
        let _ = state.update(Message::OpenOAuthModal(UiOAuthKind::GoogleDrive));
        assert!(matches!(state.modal, Modal::None));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiCommand::StartOAuthLink {
                provider: UiOAuthKind::GoogleDrive,
                client_id,
                ..
            } if client_id.is_empty()
        ));

        // Dropbox unavailable -> opens custom OAuth modal
        let _ = state.update(Message::OpenOAuthModal(UiOAuthKind::Dropbox));
        assert!(matches!(
            state.modal,
            Modal::StartOAuth {
                provider: UiOAuthKind::Dropbox,
                ..
            }
        ));
    }
}
