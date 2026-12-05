//! Main shell composition: sidebar + top search bar + main canvas + bottom-right toasts/dock.

pub mod browser;
pub mod dashboard;
pub mod media;
pub mod ops;
pub mod providers;
pub mod sidebar;
pub mod transfers;
pub mod volumes;

use aether_domain::VolumeKind;
use iced::widget::{
    button, column, container, horizontal_space, row, stack, text_input, vertical_space,
};
use iced::{Alignment, Element, Length};

use crate::bridge::UiToastLevel;
use crate::icons::{self, Icon};
use crate::state::{AppState, Message, Modal, Route, ToastAction};
use crate::theme;

fn top_bar<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();

    let search_bar = container(
        row![
            icons::icon(Icon::Search, 15.0, p.fog),
            text_input("Search files and vaults...", &state.search_query)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .on_input(Message::SearchQueryChanged)
                .padding([7, 8])
                .style(theme::input_style),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .width(Length::FillPortion(3));

    let open_count = state.unlocked_volumes.len();
    let total_vaults = state.volumes.len();
    let status_label = if total_vaults == 0 {
        "No vaults".to_owned()
    } else if open_count == 0 {
        "All locked".to_owned()
    } else {
        format!("{open_count} open")
    };

    let right_controls = row![
        horizontal_space(),
        container(theme::status_dot(
            if open_count > 0 { p.brass } else { p.fog },
            status_label,
        ))
        .padding([6, 10])
        .style(theme::panel_alt_style),
        button(
            row![
                icons::icon(Icon::Refresh, 14.0, p.text),
                theme::ui_medium(if state.sync_in_progress { "Syncing..." } else { "Sync" }, 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 12])
        .style(theme::outline_button)
        .on_press_maybe((!state.sync_in_progress).then_some(Message::SyncPeers)),
        button(
            row![
                icons::icon(Icon::Cloud, 14.0, p.text),
                theme::ui_medium("Add provider", 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 12])
        .style(theme::outline_button)
        .on_press(Message::Navigate(Route::Providers)),
    ]
    .width(Length::FillPortion(2))
    .spacing(10)
    .align_y(Alignment::Center);

    container(
        row![search_bar, right_controls]
            .width(Length::Fill)
            .spacing(16)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(56.0))
    .padding([0, 24])
    .align_y(iced::alignment::Vertical::Center)
    .style(theme::top_bar_style)
    .into()
}

fn performance_bar<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();

    let fps_str = if state.perf_fps > 0.0 {
        format!("{:.0} FPS", state.perf_fps)
    } else {
        "-- FPS".to_owned()
    };
    let frame_ms_str = if state.perf_frame_ms > 0.0 {
        format!("{:.1} ms", state.perf_frame_ms)
    } else {
        "-- ms".to_owned()
    };

    let latencies: Vec<u32> = state.providers.iter().filter_map(|pr| pr.latency_ms).collect();
    let avg_lat = if latencies.is_empty() {
        "-- ms".to_owned()
    } else {
        let sum: u64 = latencies.iter().map(|&v| u64::from(v)).sum();
        format!("{} ms", sum / latencies.len() as u64)
    };

    container(
        row![
            theme::ui_text(
                format!("Performance   {fps_str}   Frame {frame_ms_str}   Latency {avg_lat}"),
                11.0,
            )
            .color(p.fog),
            horizontal_space(),
            theme::ui_text(format!("{} open vaults", state.unlocked_volumes.len()), 11.0)
                .color(p.fog),
        ]
        .width(Length::Fill)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(24.0))
    .padding([0, 14])
    .align_y(iced::alignment::Vertical::Center)
    .style(theme::status_bar_style)
    .into()
}

/// Render the full Aether-OS desktop application shell.
pub fn view<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();

    let content: Element<'a, Message> = match &state.route {
        Route::Dashboard => dashboard::view(state),
        Route::Volumes | Route::EnterpriseVaults => volumes::view(state, VolumeKind::Standard),
        Route::Browser(vol_id) => browser::view(state, vol_id),
        Route::MediaPlayer { volume_id, file_id } => media::view(state, volume_id, *file_id),
        Route::Providers => providers::view(state),
        Route::Workers | Route::Observability => ops::workers_view(state),
        Route::Settings => ops::settings_view(state),
    };

    let main_column = column![
        top_bar(state),
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(24)
            .style(theme::canvas_style),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let main_row = row![sidebar::view(state), main_column]
        .width(Length::Fill)
        .height(Length::Fill);

    let shell: Element<'a, Message> = if state.show_performance {
        column![main_row, performance_bar(state)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        main_row.into()
    };

    let mut layers = stack![shell];

    // Bottom-right overlay: toast stack directly above the transfer dock
    let dock = transfers::view(state);
    let has_toasts = !state.toasts.is_empty();
    if has_toasts || dock.is_some() {
        let mut bottom_right_col = column![vertical_space()].spacing(10).align_x(Alignment::End);

        if has_toasts {
            let mut toast_col = column![].spacing(8);
            for t in state.toasts.iter().rev().take(3).rev() {
                let (accent, toast_icon) = match t.level {
                    UiToastLevel::Success => (p.accent, Icon::Check),
                    UiToastLevel::Warning => (p.brass, Icon::Info),
                    UiToastLevel::Error => (p.danger, Icon::Info),
                    UiToastLevel::Info => (p.fog, Icon::Info),
                };

                let mut toast_row = row![
                    icons::icon(toast_icon, 14.0, accent),
                    theme::ui_text(&t.message, 12.0)
                        .color(p.text)
                        .width(Length::Fill),
                ]
                .spacing(8)
                .align_y(Alignment::Center);

                match &t.action {
                    Some(ToastAction::CopyAddress(url)) => {
                        toast_row = toast_row.push(
                            button(
                                row![
                                    icons::icon(Icon::Copy, 11.0, p.text),
                                    theme::ui_text("Copy address", 11.0),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .padding([4, 8])
                            .style(theme::outline_button)
                            .on_press(Message::CopyToClipboard(
                                url.clone(),
                                "Drive address copied".into(),
                            )),
                        );
                    }
                    Some(ToastAction::OpenDrive(drive_path)) => {
                        toast_row = toast_row.push(
                            button(
                                row![
                                    icons::icon(Icon::Drive, 11.0, p.text),
                                    theme::ui_text("Open drive", 11.0),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .padding([4, 8])
                            .style(theme::outline_button)
                            .on_press(Message::OpenMountedDrive(drive_path.clone())),
                        );
                    }
                    None => {}
                }

                toast_row = toast_row.push(
                    button(icons::icon(Icon::Close, 12.0, p.fog))
                        .padding([3, 5])
                        .style(theme::ghost_button)
                        .on_press(Message::DismissToast(t.id)),
                );

                toast_col = toast_col.push(
                    container(toast_row)
                        .width(340)
                        .padding([10, 12])
                        .style(theme::toast_style(accent)),
                );
            }
            bottom_right_col = bottom_right_col.push(toast_col);
        }

        if let Some(dock_el) = dock {
            bottom_right_col = bottom_right_col.push(dock_el);
        }

        let bottom_pad = if state.show_performance { 36.0 } else { 16.0 };
        layers = layers.push(
            container(bottom_right_col)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    top: 16.0,
                    right: 16.0,
                    bottom: bottom_pad,
                    left: 16.0,
                })
                .align_x(iced::alignment::Horizontal::Right)
                .align_y(iced::alignment::Vertical::Bottom),
        );
    }

    // Vault Details drawer (right side, when open)
    if let Some(ref det_vid) = state.details_vault_id {
        if let Some(drawer) = volumes::details_drawer(state, det_vid) {
            layers = layers.push(
                container(drawer)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(24)
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Top)
                    .style(theme::backdrop_style),
            );
        }
    }

    // Centered modal backdrop when a dialog is open
    let modal_el: Option<Element<'a, Message>> = match &state.modal {
        Modal::None => None,
        Modal::CreateVolume {
            name,
            description,
            kind,
            target_provider_id,
            data_shards,
            parity_shards,
            passphrase,
        } => Some(volumes::create_volume_modal(
            state,
            name,
            description,
            *kind,
            *target_provider_id,
            data_shards,
            parity_shards,
            passphrase,
        )),
        Modal::UnlockVolume {
            volume_id,
            volume_name,
            passphrase,
            remember_in_keychain,
            use_recovery_key,
            recovery_key,
        } => Some(volumes::unlock_volume_modal(
            state,
            volume_id,
            volume_name,
            passphrase,
            *remember_in_keychain,
            *use_recovery_key,
            recovery_key,
        )),
        Modal::RecoveryKitModal {
            volume_name,
            recovery_key,
            ..
        } => Some(volumes::recovery_kit_modal(volume_name, recovery_key)),
        Modal::MigrateStorageModal {
            volume_name,
            kind,
            target_provider_id,
            data_shards,
            parity_shards,
            ..
        } => Some(volumes::migrate_storage_modal(
            state,
            volume_name,
            *kind,
            *target_provider_id,
            data_shards,
            parity_shards,
        )),
        Modal::CreateFolder { name, .. } => Some(browser::create_folder_modal(name)),
        Modal::AddLocalProvider {
            display_name,
            root_dir,
        } => Some(providers::add_local_modal(display_name, root_dir)),
        Modal::AddS3Provider {
            display_name,
            kind,
            endpoint_url,
            region,
            bucket,
            access_key,
            secret_key,
            allow_http,
        } => Some(providers::add_s3_modal(
            display_name,
            *kind,
            endpoint_url,
            region,
            bucket,
            access_key,
            secret_key,
            *allow_http,
        )),
        Modal::StartOAuth {
            provider,
            client_id,
            client_secret,
        } => Some(providers::oauth_modal(*provider, client_id, client_secret)),
        Modal::ConfirmDeleteVault { volume_name, .. } => {
            Some(volumes::confirm_delete_vault_modal(volume_name))
        }
    };

    if let Some(modal) = modal_el {
        layers = layers.push(
            container(modal)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center)
                .style(theme::backdrop_style),
        );
    }

    layers.into()
}
