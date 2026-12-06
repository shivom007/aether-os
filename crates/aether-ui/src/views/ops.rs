//! Activity log & Settings views with dynamic theme & typography controls.

use aether_domain::{JobStatus, JobType};
use iced::widget::{
    button, checkbox, column, container, horizontal_space, image, pick_list, row, scrollable, svg,
    text_input, toggler,
};
use iced::{Alignment, Color, Element, Length};

use crate::icons::{self, Icon};
use crate::state::{AppState, Message};
use crate::theme::{
    self, AccentPreset, CornerPreset, FontFamilyPreset, FontSizePreset, FontStylePreset,
    FontWeightPreset, ThemeMode,
};

fn job_type_label(kind: &JobType) -> (&'static str, Icon) {
    match kind {
        JobType::DeleteShard => ("Remove unused piece", Icon::Trash),
        JobType::BackupShard => ("Replicate piece", Icon::Cloud),
        JobType::GcSweep => ("Clean up unused space", Icon::Refresh),
        JobType::ScrubChunk => ("Check file pieces", Icon::Shield),
    }
}

fn job_status_presentation(status: &JobStatus) -> (Color, &'static str) {
    let p = theme::palette();
    match status {
        JobStatus::Queued => (p.fog, "Queued"),
        JobStatus::Running => (p.brass, "Running"),
        JobStatus::Completed => (p.accent, "Completed"),
        JobStatus::Failed => (p.danger, "Failed"),
        JobStatus::Paused => (p.fog, "Paused"),
    }
}

/// Render the Activity view.
pub fn workers_view<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();
    let (pause_label, pause_icon) = if state.worker_paused {
        ("Resume", Icon::Play)
    } else {
        ("Pause", Icon::Pause)
    };

    let header = row![
        theme::ui_semibold("Activity", 22.0).color(p.text),
        horizontal_space(),
        button(theme::ui_text("Clean up space", 12.0))
            .padding([7, 12])
            .style(theme::outline_button)
            .on_press(Message::RunGc),
        button(theme::ui_text("Retry failed", 12.0))
            .padding([7, 12])
            .style(theme::outline_button)
            .on_press(Message::RetryFailedJobs),
        button(theme::ui_text("Run now", 12.0))
            .padding([7, 12])
            .style(theme::outline_button)
            .on_press(Message::DrainJobs),
        button(
            row![
                icons::icon(
                    pause_icon,
                    12.0,
                    if state.worker_paused {
                        p.primary_btn_fg
                    } else {
                        p.text
                    },
                ),
                theme::ui_text(pause_label, 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 14])
        .style(if state.worker_paused {
            theme::primary_button
        } else {
            theme::outline_button
        })
        .on_press(Message::ToggleWorkerPool),
    ]
    .width(Length::Fill)
    .spacing(8)
    .align_y(Alignment::Center);

    let summary_row = container(
        row![
            theme::status_dot(p.fog, format!("{} queued", state.job_counts.queued)),
            theme::status_dot(p.brass, format!("{} running", state.job_counts.running)),
            theme::status_dot(
                p.accent,
                format!("{} completed", state.job_counts.completed)
            ),
            theme::status_dot(
                if state.job_counts.failed > 0 {
                    p.danger
                } else {
                    p.fog
                },
                format!("{} failed", state.job_counts.failed)
            ),
        ]
        .width(Length::Fill)
        .spacing(22)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([12, 16])
    .style(theme::card_style);

    let task_list: Element<'a, Message> = if state.jobs.is_empty() {
        container(
            column![
                container(icons::icon(Icon::Activity, 22.0, p.accent_text))
                    .width(52)
                    .height(52)
                    .align_x(iced::alignment::Horizontal::Center)
                    .align_y(iced::alignment::Vertical::Center)
                    .style(theme::icon_badge_style(p.accent)),
                theme::ui_text(
                    "No recent activity. Uploads, piece checks, and cleanup tasks will appear here.",
                    13.0,
                )
                .color(p.fog),
            ]
            .spacing(14)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([42, 24])
        .align_x(iced::alignment::Horizontal::Center)
        .style(theme::card_style)
        .into()
    } else {
        let mut table = column![
            container(
                row![
                    theme::ui_text("Task", 11.0).color(p.fog).width(Length::Fill),
                    theme::ui_text("Attempts", 11.0)
                        .color(p.fog)
                        .width(Length::Fixed(120.0)),
                    theme::ui_text("Status", 11.0)
                        .color(p.fog)
                        .width(Length::Fixed(100.0)),
                ]
                .width(Length::Fill)
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 16]),
            theme::hairline_divider(),
        ]
        .width(Length::Fill);

        for (idx, j) in state.jobs.iter().enumerate() {
            if idx > 0 {
                table = table.push(theme::hairline_divider());
            }
            let (label, kind_icon) = job_type_label(&j.job_type);
            let (dot_color, status_word) = job_status_presentation(&j.status);
            table = table.push(
                container(
                    row![
                        row![
                            icons::icon(kind_icon, 14.0, p.fog),
                            theme::ui_medium(label, 13.0).color(p.text),
                        ]
                        .width(Length::Fill)
                        .spacing(10)
                        .align_y(Alignment::Center),
                        theme::ui_text(
                            format!("Attempt {} of {}", j.attempts, j.max_attempts),
                            12.0,
                        )
                        .color(p.fog)
                        .width(Length::Fixed(120.0)),
                        container(theme::status_dot(dot_color, status_word))
                            .width(Length::Fixed(100.0)),
                    ]
                    .width(Length::Fill)
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .padding([11, 16]),
            );
        }

        container(
            scrollable(table)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::card_style)
        .into()
    };

    column![header, summary_row, task_list]
        .width(Length::Fill)
        .spacing(16)
        .height(Length::Fill)
        .into()
}

/// Legacy observability route redirects cleanly to Activity.
pub fn observability_view<'a>(state: &'a AppState) -> Element<'a, Message> {
    workers_view(state)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AutoLockOption(u64);

impl std::fmt::Display for AutoLockOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 == 0 {
            f.write_str("Disabled (manual lock only)")
        } else {
            write!(f, "{} minutes", self.0)
        }
    }
}

fn setting_row<'a>(
    title: &'a str,
    subtitle: &'a str,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    let p = theme::palette();
    row![
        column![
            theme::ui_medium(title, 13.5).color(p.text),
            theme::ui_text(subtitle, 12.0).color(p.fog),
        ]
        .spacing(2)
        .width(Length::Fill),
        control,
    ]
    .width(Length::Fill)
    .spacing(16)
    .align_y(Alignment::Center)
    .into()
}

/// Render Appearance, Security & App Settings.
pub fn settings_view<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();
    let app = &state.appearance;

    let options = vec![
        AutoLockOption(5),
        AutoLockOption(15),
        AutoLockOption(30),
        AutoLockOption(60),
        AutoLockOption(0),
    ];
    let selected = AutoLockOption(state.auto_lock_minutes);

    let header = theme::ui_semibold("Settings", 22.0).color(p.text);

    // Accent swatches row
    let mut accent_row = row![].spacing(8).align_y(Alignment::Center);
    for &preset in AccentPreset::ALL {
        let swatch = preset.swatch_color();
        let active = app.accent == preset;
        let dot = container(theme::ui_text("", 1.0))
            .width(10)
            .height(10)
            .style(theme::piece_dot_style(swatch, 5.0));
        accent_row = accent_row.push(
            button(
                row![dot, theme::ui_text(preset.to_string(), 12.0)]
                    .spacing(6)
                    .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(theme::accent_swatch_button(swatch, active))
            .on_press(Message::SetAccentPreset(preset)),
        );
    }

    // Font style segmented pills
    let mut style_row = row![].spacing(6).align_y(Alignment::Center);
    for &preset in FontStylePreset::ALL {
        let active = app.font_style == preset;
        style_row = style_row.push(
            button(
                theme::ui_text(preset.to_string(), 12.0).color(if active {
                    p.accent_text
                } else {
                    p.fog
                }),
            )
            .padding([6, 14])
            .style(theme::segmented_toggle_button(active))
            .on_press(Message::SetFontStyle(preset)),
        );
    }

    // Corner radius segmented pills
    let mut corner_row = row![].spacing(6).align_y(Alignment::Center);
    for &preset in CornerPreset::ALL {
        let active = app.corners == preset;
        corner_row = corner_row.push(
            button(
                theme::ui_text(preset.to_string(), 12.0).color(if active {
                    p.accent_text
                } else {
                    p.fog
                }),
            )
            .padding([6, 12])
            .style(theme::segmented_toggle_button(active))
            .on_press(Message::SetCornerPreset(preset)),
        );
    }

    let preview_panel = container(
        column![
            row![
                theme::ui_semibold("Encrypted vaults, ready when you are", 14.5).color(p.text),
                horizontal_space(),
                theme::status_dot(p.accent, "Healthy"),
            ]
            .width(Length::Fill)
            .align_y(Alignment::Center),
            theme::ui_text(
                "Changes to theme, accent, font family, weight, style, and size apply live across every screen.",
                12.5,
            )
            .color(p.fog),
            theme::ui_mono("vault/photos/holiday-2026.mp4", 11.5).color(p.accent_text),
        ]
        .width(Length::Fill)
        .spacing(6),
    )
    .width(Length::Fill)
    .padding(14)
    .style(theme::panel_alt_style);

    let appearance_card = container(
        column![
            row![
                column![
                    theme::ui_semibold("Appearance and typography", 15.0).color(p.text),
                    theme::ui_text(
                        "Customize theme, accent color, font family, style, weight, text size, and corners.",
                        12.0,
                    )
                    .color(p.fog),
                ]
                .spacing(4)
                .width(Length::Fill),
                button(theme::ui_text("Reset defaults", 12.0))
                    .padding([6, 12])
                    .style(theme::outline_button)
                    .on_press(Message::ResetAppearance),
            ]
            .width(Length::Fill)
            .spacing(12)
            .align_y(Alignment::Center),
            theme::hairline_divider(),
            setting_row(
                "Theme",
                "Switch between bright, warm, and dark surfaces.",
                pick_list(ThemeMode::ALL, Some(app.theme), Message::SetThemeMode)
                    .width(230)
                    .font(theme::body_font())
                    .text_size(theme::scaled(13.0))
                    .style(theme::pick_list_style)
                    .menu_style(theme::pick_list_menu_style)
                    .into(),
            ),
            theme::hairline_divider(),
            setting_row(
                "Accent color",
                "Highlight folders, active tabs, and selection borders.",
                accent_row.into(),
            ),
            theme::hairline_divider(),
            setting_row(
                "Font style",
                "Typeface used for navigation, headings, and file names.",
                pick_list(
                    FontFamilyPreset::ALL,
                    Some(app.font_family),
                    Message::SetFontFamily,
                )
                .width(230)
                .font(theme::body_font())
                .text_size(theme::scaled(13.0))
                .style(theme::pick_list_style)
                .menu_style(theme::pick_list_menu_style)
                .into(),
            ),
            theme::hairline_divider(),
            setting_row(
                "Font slant",
                "Normal upright or italic letterforms.",
                style_row.into(),
            ),
            theme::hairline_divider(),
            setting_row(
                "Font weight",
                "Adjust overall stroke thickness across text and headings.",
                pick_list(
                    FontWeightPreset::ALL,
                    Some(app.font_weight),
                    Message::SetFontWeight,
                )
                .width(230)
                .font(theme::body_font())
                .text_size(theme::scaled(13.0))
                .style(theme::pick_list_style)
                .menu_style(theme::pick_list_menu_style)
                .into(),
            ),
            theme::hairline_divider(),
            setting_row(
                "Text size",
                "Scale interface typography for density or readability.",
                pick_list(
                    FontSizePreset::ALL,
                    Some(app.font_size),
                    Message::SetFontSize,
                )
                .width(230)
                .font(theme::body_font())
                .text_size(theme::scaled(13.0))
                .style(theme::pick_list_style)
                .menu_style(theme::pick_list_menu_style)
                .into(),
            ),
            theme::hairline_divider(),
            setting_row(
                "Corner style",
                "Adjust card, button, and input roundness.",
                corner_row.into(),
            ),
            preview_panel,
        ]
        .width(Length::Fill)
        .spacing(12),
    )
    .width(Length::Fill)
    .padding(18)
    .style(theme::card_style);

    let autolock_card = container(
        row![
            column![
                theme::ui_semibold("Vault auto-lock", 15.0).color(p.text),
                theme::ui_text("Automatically lock open vaults after inactivity.", 12.0)
                    .color(p.fog),
            ]
            .spacing(4)
            .width(Length::Fill),
            pick_list(options, Some(selected), |opt| {
                Message::SetAutoLockMinutes(opt.0)
            })
            .width(230)
            .font(theme::body_font())
            .text_size(theme::scaled(13.0))
            .style(theme::pick_list_style)
            .menu_style(theme::pick_list_menu_style),
        ]
        .width(Length::Fill)
        .spacing(16)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(18)
    .style(theme::card_style);

    let performance_card = container(
        column![
            row![
                column![
                    theme::ui_semibold("Show performance", 15.0).color(p.text),
                    theme::ui_text(
                        "Display the frame rate and provider latency bar along the bottom of the window.",
                        12.0,
                    )
                    .color(p.fog),
                ]
                .spacing(4)
                .width(Length::Fill),
                toggler(state.show_performance)
                    .on_toggle(Message::ToggleShowPerformance)
                    .style(theme::toggler_style),
            ]
            .width(Length::Fill)
            .spacing(16)
            .align_y(Alignment::Center),
            theme::hairline_divider(),
            row![
                column![
                    theme::ui_semibold("Minimize to system tray on close", 15.0).color(p.text),
                    theme::ui_text(
                        "Keep encrypted sync and the Tailscale peer server running in the tray when you close the window.",
                        12.0,
                    )
                    .color(p.fog),
                ]
                .spacing(4)
                .width(Length::Fill),
                toggler(state.appearance.minimize_to_tray)
                    .on_toggle(Message::ToggleMinimizeToTray)
                    .style(theme::toggler_style),
            ]
            .width(Length::Fill)
            .spacing(16)
            .align_y(Alignment::Center),
        ]
        .width(Length::Fill)
        .spacing(12),
    )
    .width(Length::Fill)
    .padding(18)
    .style(theme::card_style);

    let mut mounts_col = column![
        row![
            theme::ui_semibold("Mounted drives", 15.0).color(p.text),
            horizontal_space(),
            button(theme::ui_text("Unmount all", 12.0))
                .padding([5, 10])
                .style(theme::outline_button)
                .on_press(Message::UnmountAllVolumes),
        ]
        .width(Length::Fill)
        .align_y(Alignment::Center),
    ]
    .width(Length::Fill)
    .spacing(10);

    if state.mounts.is_empty() {
        mounts_col = mounts_col.push(
            theme::ui_text("No vaults are currently mounted as local drives.", 12.0).color(p.fog),
        );
    } else {
        for (idx, mi) in state.mounts.values().enumerate() {
            if idx > 0 {
                mounts_col = mounts_col.push(theme::hairline_divider());
            }
            let cmd_shown = state.revealed_mount_commands.contains(&mi.volume_id);
            let mount_label = if let Some(ref drive) = mi.mount_point {
                format!("Mounted ({drive})")
            } else {
                "Mounted".to_owned()
            };
            let mut mount_row = row![
                container(icons::icon(Icon::Drive, 15.0, p.accent_text))
                    .width(32)
                    .height(32)
                    .align_x(iced::alignment::Horizontal::Center)
                    .align_y(iced::alignment::Vertical::Center)
                    .style(theme::icon_badge_style(p.accent)),
                column![
                    theme::ui_semibold(&mi.volume_name, 13.0).color(p.text),
                    theme::status_dot(p.accent, mount_label),
                ]
                .spacing(3)
                .width(Length::Fill),
            ]
            .width(Length::Fill)
            .spacing(10)
            .align_y(Alignment::Center);

            if let Some(ref drive) = mi.mount_point {
                mount_row = mount_row.push(
                    button(
                        row![
                            icons::icon(Icon::Drive, 12.0, p.text),
                            theme::ui_text("Open drive", 12.0),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    )
                    .padding([5, 10])
                    .style(theme::outline_button)
                    .on_press(Message::OpenMountedDrive(format!("{drive}\\"))),
                );
            }

            mount_row = mount_row
                .push(
                    button(
                        row![
                            icons::icon(Icon::Copy, 12.0, p.text),
                            theme::ui_text("Copy address", 12.0),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    )
                    .padding([5, 10])
                    .style(theme::outline_button)
                    .on_press(Message::CopyToClipboard(
                        mi.endpoint_url.clone(),
                        "Drive address copied".into(),
                    )),
                )
                .push(
                    button(theme::ui_text(
                        if cmd_shown {
                            "Hide Windows command"
                        } else {
                            "Show Windows command"
                        },
                        12.0,
                    ))
                    .padding([5, 10])
                    .style(theme::outline_button)
                    .on_press(Message::ToggleShowMountCommand(mi.volume_id.clone())),
                )
                .push(
                    button(theme::ui_text("Unmount", 12.0))
                        .padding([5, 10])
                        .style(theme::outline_button)
                        .on_press(Message::UnmountVolume(mi.volume_id.clone())),
                );

            let mut item_col = column![mount_row].width(Length::Fill).spacing(8);

            if cmd_shown {
                item_col = item_col.push(
                    container(
                        row![
                            theme::ui_mono(&mi.os_mount_hint, 11.0).color(p.fog),
                            horizontal_space(),
                            button(
                                row![
                                    icons::icon(Icon::Copy, 12.0, p.text),
                                    theme::ui_text("Copy command", 11.0),
                                ]
                                .spacing(5)
                                .align_y(Alignment::Center),
                            )
                            .padding([4, 8])
                            .style(theme::outline_button)
                            .on_press(Message::CopyToClipboard(
                                mi.os_mount_hint.clone(),
                                "Windows command copied".into(),
                            )),
                        ]
                        .width(Length::Fill)
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([8, 10])
                    .style(theme::panel_alt_style),
                );
            }

            mounts_col = mounts_col.push(container(item_col).width(Length::Fill).padding([6, 0]));
        }
    }

    let mounts_card = container(mounts_col)
        .width(Length::Fill)
        .padding(18)
        .style(theme::card_style);

    let mut peer_col = column![
        row![
            column![
                theme::ui_semibold("Mobile and Tailscale sync", 15.0).color(p.text),
                theme::ui_text(
                    "Pair your Android phone to sync vaults, cloud links, and local folders over Tailscale.",
                    12.0,
                )
                .color(p.fog),
            ]
            .spacing(4)
            .width(Length::Fill),
            button(
                row![
                    icons::icon(Icon::Refresh, 12.0, p.text),
                    theme::ui_text(
                        if state.sync_in_progress { "Syncing..." } else { "Sync now" },
                        12.0,
                    ),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .style(theme::outline_button)
            .on_press_maybe((!state.sync_in_progress).then_some(Message::SyncPeers)),
            if state.peer_state.as_ref().and_then(|s| s.active_pairing.as_ref()).is_some() {
                button(theme::ui_text("Cancel pairing", 12.0))
                    .padding([6, 12])
                    .style(theme::outline_button)
                    .on_press(Message::CancelPairingCode)
            } else {
                button(theme::ui_text("Pair phone", 12.0))
                    .padding([6, 14])
                    .style(theme::primary_button)
                    .on_press(Message::GeneratePairingCode)
            },
        ]
        .width(Length::Fill)
        .spacing(12)
        .align_y(Alignment::Center),
    ]
    .width(Length::Fill)
    .spacing(12);

    if let Some(ref peer) = state.peer_state {
        peer_col = peer_col
            .push(theme::hairline_divider())
            .push(
                row![
                    theme::status_dot(p.accent, "Peer server active"),
                    horizontal_space(),
                    theme::ui_mono(&peer.listen_addr, 11.0).color(p.fog),
                ]
                .width(Length::Fill)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    text_input("https://100.x.y.z:17443", &state.peer_url_input)
                        .on_input(Message::PeerUrlInputChanged)
                        .width(Length::Fill)
                        .padding([7, 10])
                        .font(theme::mono_font())
                        .size(theme::scaled(12.0))
                        .style(theme::input_style),
                    button(theme::ui_text("Save address", 12.0))
                        .padding([7, 12])
                        .style(theme::outline_button)
                        .on_press(Message::SavePeerUrl),
                ]
                .width(Length::Fill)
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    checkbox(
                        "Allow already-paired phone to mint sub-pairings",
                        peer.delegated_pairing_enabled,
                    )
                    .font(theme::body_font())
                    .on_toggle(Message::ToggleDelegatedPairing)
                    .text_size(theme::scaled(12.0))
                    .style(theme::checkbox_style),
                ]
                .width(Length::Fill)
                .align_y(Alignment::Center),
            );

        if let Some(ref pairing) = peer.active_pairing {
            let mut qr_row = row![].width(Length::Fill).spacing(16).align_y(Alignment::Center);
            let border_color = p.border;
            let white_card_style = move |_theme: &iced::Theme| container::Style {
                background: Some(Color::WHITE.into()),
                border: iced::Border {
                    radius: 8.0.into(),
                    width: 1.0,
                    color: border_color,
                },
                ..Default::default()
            };
            if let Some(ref handle) = state.pairing_qr_image {
                qr_row = qr_row.push(
                    container(
                        image(handle.clone())
                            .width(224)
                            .height(224)
                            .filter_method(image::FilterMethod::Nearest),
                    )
                    .padding(6)
                    .style(white_card_style),
                );
            } else if let Some(ref svg_bytes) = state.pairing_qr_svg {
                let handle = svg::Handle::from_memory(svg_bytes.clone());
                qr_row = qr_row.push(
                    container(svg(handle).width(224).height(224))
                        .padding(6)
                        .style(white_card_style),
                );
            }
            qr_row = qr_row.push(
                column![
                    theme::ui_semibold("Scan from Android Settings", 13.0).color(p.text),
                    theme::ui_text(
                        "Single-use pairing code valid for 2 minutes. Vault passphrases never leave your devices.",
                        12.0,
                    )
                    .color(p.fog),
                    row![
                        button(
                            row![
                                icons::icon(Icon::Copy, 12.0, p.text),
                                theme::ui_text("Copy pairing code", 12.0),
                            ]
                            .spacing(5)
                            .align_y(Alignment::Center),
                        )
                        .padding([6, 12])
                        .style(theme::outline_button)
                        .on_press(Message::CopyToClipboard(
                            pairing.pairing_uri.clone(),
                            "Pairing code copied".into(),
                        )),
                    ]
                    .spacing(8),
                ]
                .spacing(8)
                .width(Length::Fill),
            );
            peer_col = peer_col.push(
                container(qr_row)
                    .width(Length::Fill)
                    .padding(12)
                    .style(theme::panel_alt_style),
            );
        }

        if !peer.paired_devices.is_empty() {
            peer_col = peer_col
                .push(theme::hairline_divider())
                .push(theme::ui_semibold("Paired devices", 13.0).color(p.text));
            for dev in &peer.paired_devices {
                let status_label = if dev.revoked {
                    "Revoked".to_owned()
                } else if let Some(ref seen) = dev.last_seen_at {
                    format!("Synced, {}", &seen.chars().take(19).collect::<String>())
                } else {
                    "Paired".to_owned()
                };
                let dot_color = if dev.revoked { p.danger } else { p.accent };
                let mut dev_meta = column![
                    theme::ui_semibold(&dev.device_name, 13.0).color(p.text),
                    theme::status_dot(dot_color, status_label),
                ]
                .spacing(3)
                .width(Length::Fill);
                if let Some(ref via) = dev.paired_via {
                    dev_meta = dev_meta.push(theme::ui_text(via, 11.0).color(p.fog));
                }
                let mut dev_row = row![dev_meta]
                .width(Length::Fill)
                .spacing(10)
                .align_y(Alignment::Center);
                if !dev.revoked {
                    dev_row = dev_row.push(
                        button(theme::ui_text("Revoke", 12.0))
                            .padding([5, 10])
                            .style(theme::danger_button)
                            .on_press(Message::RevokePairedDevice(dev.device_id.clone())),
                    );
                }
                peer_col = peer_col.push(dev_row);
            }
        }
    } else {
        peer_col = peer_col.push(
            theme::ui_text("Starting peer sync server...", 12.0).color(p.fog),
        );
    }

    let peer_card = container(peer_col)
        .width(Length::Fill)
        .padding(18)
        .style(theme::card_style);

    let storage_card = container(
        column![
            theme::ui_semibold("Local data and logs", 15.0).color(p.text),
            column![
                theme::ui_text("Catalog path", 12.0).color(p.fog),
                theme::ui_mono(&state.db_display_path, 12.0).color(p.fog),
            ]
            .spacing(2),
            column![
                theme::ui_text("Logs folder", 12.0).color(p.fog),
                theme::ui_mono(&state.log_display_path, 12.0).color(p.fog),
            ]
            .spacing(2),
            theme::hairline_divider(),
            theme::ui_text(format!("Aether-OS {}", env!("CARGO_PKG_VERSION")), 12.0).color(p.fog),
        ]
        .width(Length::Fill)
        .spacing(10),
    )
    .width(Length::Fill)
    .padding(18)
    .style(theme::card_style);

    scrollable(
        column![
            header,
            appearance_card,
            peer_card,
            autolock_card,
            performance_card,
            mounts_card,
            storage_card,
        ]
        .width(Length::Fill)
        .spacing(16),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}
