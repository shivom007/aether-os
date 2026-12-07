//! Native OS system tray integration for `aether-desktop` (Windows & macOS).

use aether_ui::{UiCommand, UiEvent};
use tokio::sync::mpsc;

/// Holds the active OS tray icon handle alive for the lifetime of the desktop process.
pub struct TrayHandle {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    _icon: Option<tray_icon::TrayIcon>,
}

impl TrayHandle {
    /// Build the native tray icon & menu and attach non-blocking UI event/command dispatchers.
    pub fn build(
        evt_tx: mpsc::UnboundedSender<UiEvent>,
        cmd_tx: mpsc::Sender<UiCommand>,
    ) -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            match build_native_tray(evt_tx, cmd_tx) {
                Ok(icon) => Self { _icon: Some(icon) },
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to initialize native system tray icon");
                    Self { _icon: None }
                }
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (evt_tx, cmd_tx);
            Self {}
        }
    }

    /// Explicitly drop the native tray handle (no-op on platforms without a tray icon).
    pub fn shutdown(self) {}
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn build_native_tray(
    evt_tx: mpsc::UnboundedSender<UiEvent>,
    cmd_tx: mpsc::Sender<UiCommand>,
) -> Result<tray_icon::TrayIcon, Box<dyn std::error::Error + Send + Sync>> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let open_item = MenuItem::with_id("open", "Open Aether-OS", true, None);
    let sync_item = MenuItem::with_id("sync", "Sync peers now", true, None);
    let lock_item = MenuItem::with_id("lock_all", "Lock all vaults", true, None);
    let quit_item = MenuItem::with_id("quit", "Quit Aether-OS", true, None);

    let menu = Menu::new();
    menu.append(&open_item)?;
    menu.append(&sync_item)?;
    menu.append(&lock_item)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&quit_item)?;

    let icon = Icon::from_rgba(generate_emerald_shield_rgba(), 32, 32)?;

    let evt_menu = evt_tx.clone();
    let cmd_menu = cmd_tx;
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        match event.id.0.as_str() {
            "open" => {
                let _ = evt_menu.send(UiEvent::RestoreWindow);
            }
            "sync" => {
                let _ = cmd_menu.try_send(UiCommand::SyncPeers);
            }
            "lock_all" => {
                let _ = cmd_menu.try_send(UiCommand::LockAllVolumes);
            }
            "quit" => {
                let _ = evt_menu.send(UiEvent::QuitApp);
            }
            _ => {}
        }
    }));

    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
        TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        }
        | TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } => {
            let _ = evt_tx.send(UiEvent::RestoreWindow);
        }
        _ => {}
    }));

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Aether-OS — Zero-Knowledge Encrypted Storage")
        .with_icon(icon)
        .build()?;

    Ok(tray)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn generate_emerald_shield_rgba() -> Vec<u8> {
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32i32 {
        for x in 0..32i32 {
            let idx = usize::try_from((y * 32 + x) * 4).unwrap_or(0);
            let dx = (x - 16).abs();
            let in_top = (3..=17).contains(&y) && dx <= 12;
            let in_tip = y > 17 && y <= 29 && dx <= (29 - y).max(0);
            if in_top || in_tip {
                let border = (y == 3 || y == 29)
                    || (in_top && dx >= 11)
                    || (in_tip && dx >= (29 - y).saturating_sub(1));
                let inner_lock = (12..=20).contains(&y) && dx <= 4;
                if inner_lock {
                    rgba[idx] = 15;
                    rgba[idx + 1] = 23;
                    rgba[idx + 2] = 42;
                    rgba[idx + 3] = 255;
                } else if border {
                    rgba[idx] = 22;
                    rgba[idx + 1] = 163;
                    rgba[idx + 2] = 74;
                    rgba[idx + 3] = 255;
                } else {
                    rgba[idx] = 34;
                    rgba[idx + 1] = 197;
                    rgba[idx + 2] = 94;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }
    rgba
}
