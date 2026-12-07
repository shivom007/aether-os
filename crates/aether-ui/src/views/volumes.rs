//! Vaults screen: 4-column visual folder cards + More menu + Details drawer + modals.

use aether_domain::{ProviderKind, VolumeId, VolumeKind, VolumeProviderUsage};
use iced::widget::{
    button, checkbox, column, container, horizontal_space, pick_list, row, scrollable, text,
    text_input,
};
use iced::{Alignment, Element, Length};

use crate::icons::{self, Icon};
use crate::state::{AppState, Message, Route};
use crate::theme;
use crate::views::providers::{provider_family_label, provider_icon};

fn kind_label(kind: VolumeKind) -> &'static str {
    match kind {
        VolumeKind::Standard => "Multi-cloud",
        VolumeKind::Enterprise => "Single cloud",
    }
}

/// Render the Vaults screen.
pub fn view<'a>(state: &'a AppState, _kind: VolumeKind) -> Element<'a, Message> {
    let p = theme::palette();

    let header = row![
        theme::ui_semibold("Vaults", 22.0).color(p.text),
        horizontal_space(),
        button(
            row![
                icons::icon(Icon::Plus, 14.0, p.primary_btn_fg),
                theme::ui_medium("Create vault", 13.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([8, 14])
        .style(theme::primary_button)
        .on_press(Message::OpenCreateVolume(VolumeKind::Standard)),
    ]
    .width(Length::Fill)
    .align_y(Alignment::Center);

    let q = state.search_query.trim().to_ascii_lowercase();
    let filtered: Vec<_> = state
        .volumes
        .iter()
        .filter(|v| q.is_empty() || v.name.to_ascii_lowercase().contains(&q))
        .collect();

    let body: Element<'a, Message> = if state.volumes.is_empty() {
        container(
            column![
                container(icons::folder_hero(44.0, true))
                    .width(72)
                    .height(60)
                    .align_x(iced::alignment::Horizontal::Center)
                    .align_y(iced::alignment::Vertical::Center),
                theme::ui_text(
                    "No vaults yet. Create a vault to encrypt files across your storage providers.",
                    13.0,
                )
                .color(p.fog),
                button(theme::ui_text("Create vault", 12.0))
                    .padding([8, 14])
                    .style(theme::primary_button)
                    .on_press(Message::OpenCreateVolume(VolumeKind::Standard)),
            ]
            .spacing(12)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([42, 24])
        .align_x(iced::alignment::Horizontal::Center)
        .style(theme::card_style)
        .into()
    } else if filtered.is_empty() {
        container(theme::ui_text("No vaults match your search.", 13.0).color(p.fog))
            .width(Length::Fill)
            .padding(28)
            .align_x(iced::alignment::Horizontal::Center)
            .style(theme::card_style)
            .into()
    } else {
        let mut grid = column![].width(Length::Fill).spacing(16);

        for chunk in filtered.chunks(4) {
            let mut row_cards = row![].width(Length::Fill).spacing(14);
            for v in chunk {
                let unlocked = state.unlocked_volumes.contains(&v.id);
                let mount_info = state.mounts.get(&v.id);
                let menu_open = state.open_vault_menu.as_ref() == Some(&v.id);

                let click_msg = if unlocked {
                    Message::Navigate(Route::Browser(v.id.clone()))
                } else {
                    Message::OpenUnlockModal(v.id.clone())
                };

                let preview_well = button(
                    container(icons::folder_hero(48.0, unlocked))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .center_x(Length::Fill)
                        .center_y(Length::Fill),
                )
                .width(Length::Fill)
                .height(Length::Fixed(104.0))
                .style(theme::preview_tile_button)
                .on_press(click_msg.clone());

                let mut status_text = format!(
                    "{}, {}",
                    kind_label(v.volume_kind),
                    if unlocked { "Open" } else { "Locked" }
                );
                if let Some(mi) = mount_info {
                    if let Some(ref drive) = mi.mount_point {
                        status_text.push_str(&format!(", Mounted ({drive})"));
                    } else {
                        status_text.push_str(", Mounted");
                    }
                }

                let mut footer_meta = column![
                    theme::ui_semibold(&v.name, 13.0).color(p.text),
                    theme::status_dot(
                        if mount_info.is_some() || unlocked {
                            p.accent
                        } else {
                            p.fog
                        },
                        status_text,
                    ),
                ]
                .spacing(2)
                .width(Length::Fill);

                if v.volume_kind == VolumeKind::Enterprise {
                    if let Some(pid) = v.target_provider_id {
                        let prov_label = state
                            .providers
                            .iter()
                            .find(|pr| pr.id == pid)
                            .map(|pr| {
                                format!("{} ({})", pr.display_name, provider_family_label(pr.kind))
                            })
                            .unwrap_or_else(|| format!("Provider #{pid} (missing)"));
                        footer_meta =
                            footer_meta.push(theme::ui_text(prov_label, 11.5).color(p.fog));
                    }
                }

                let footer = row![icons::folder_mini(14.0, unlocked), footer_meta]
                    .width(Length::Fill)
                    .spacing(8)
                    .align_y(Alignment::Center);

                let primary_btn = if unlocked {
                    button(theme::ui_medium("Open", 12.0))
                        .width(Length::Fill)
                        .padding([6, 12])
                        .style(theme::primary_button)
                        .on_press(Message::Navigate(Route::Browser(v.id.clone())))
                } else {
                    button(theme::ui_medium("Unlock", 12.0))
                        .width(Length::Fill)
                        .padding([6, 12])
                        .style(theme::primary_button)
                        .on_press(Message::OpenUnlockModal(v.id.clone()))
                };

                let more_btn = button(
                    row![
                        icons::icon(Icon::MoreVertical, 13.0, p.fog),
                        theme::ui_text(if menu_open { "Less" } else { "More" }, 12.0),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .padding([6, 10])
                .style(theme::outline_button)
                .on_press(Message::ToggleVaultMenu(v.id.clone()));

                let mut card_col = column![
                    preview_well,
                    footer,
                    row![primary_btn, more_btn]
                        .width(Length::Fill)
                        .spacing(8)
                        .align_y(Alignment::Center),
                ]
                .width(Length::Fill)
                .spacing(10);

                if menu_open {
                    let mut menu_col = column![].width(Length::Fill).spacing(6);

                    if unlocked {
                        menu_col = menu_col
                            .push(
                                button(
                                    row![
                                        icons::icon(Icon::Lock, 12.0, p.text),
                                        theme::ui_text("Lock", 12.0),
                                    ]
                                    .spacing(6)
                                    .align_y(Alignment::Center),
                                )
                                .width(Length::Fill)
                                .padding([5, 8])
                                .style(theme::outline_button)
                                .on_press(Message::LockVolume(v.id.clone())),
                            )
                            .push(
                                button(
                                    row![
                                        icons::icon(Icon::Shield, 12.0, p.text),
                                        theme::ui_text("Check pieces", 12.0),
                                    ]
                                    .spacing(6)
                                    .align_y(Alignment::Center),
                                )
                                .width(Length::Fill)
                                .padding([5, 8])
                                .style(theme::outline_button)
                                .on_press(Message::ScrubVolume(v.id.clone())),
                            )
                            .push(
                                button(
                                    row![
                                        icons::icon(Icon::Unlock, 12.0, p.text),
                                        theme::ui_text("Recovery kit", 12.0),
                                    ]
                                    .spacing(6)
                                    .align_y(Alignment::Center),
                                )
                                .width(Length::Fill)
                                .padding([5, 8])
                                .style(theme::outline_button)
                                .on_press(Message::GenerateRecoveryKit(v.id.clone())),
                            )
                            .push(
                                button(
                                    row![
                                        icons::icon(Icon::Cloud, 12.0, p.text),
                                        theme::ui_text("Migrate storage", 12.0),
                                    ]
                                    .spacing(6)
                                    .align_y(Alignment::Center),
                                )
                                .width(Length::Fill)
                                .padding([5, 8])
                                .style(theme::outline_button)
                                .on_press(Message::OpenMigrateStorageModal(v.id.clone())),
                            );

                        if let Some(mi) = mount_info {
                            let cmd_shown = state.revealed_mount_commands.contains(&v.id);
                            if let Some(ref drive) = mi.mount_point {
                                menu_col = menu_col.push(
                                    button(
                                        row![
                                            icons::icon(Icon::Drive, 12.0, p.text),
                                            theme::ui_text(format!("Open drive ({drive})"), 12.0),
                                        ]
                                        .spacing(6)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([5, 8])
                                    .style(theme::outline_button)
                                    .on_press(Message::OpenMountedDrive(format!("{drive}\\"))),
                                );
                            }
                            menu_col = menu_col
                                .push(
                                    button(
                                        row![
                                            icons::icon(Icon::Copy, 12.0, p.text),
                                            theme::ui_text("Copy address", 12.0),
                                        ]
                                        .spacing(6)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([5, 8])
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
                                    .width(Length::Fill)
                                    .padding([5, 8])
                                    .style(theme::outline_button)
                                    .on_press(Message::ToggleShowMountCommand(v.id.clone())),
                                )
                                .push(
                                    button(theme::ui_text("Unmount", 12.0))
                                        .width(Length::Fill)
                                        .padding([5, 8])
                                        .style(theme::outline_button)
                                        .on_press(Message::UnmountVolume(v.id.clone())),
                                );

                            if cmd_shown {
                                menu_col = menu_col.push(
                                    container(
                                        column![
                                            theme::ui_mono(&mi.os_mount_hint, 10.0).color(p.fog),
                                            button(theme::ui_text("Copy command", 11.0))
                                                .width(Length::Fill)
                                                .padding([4, 8])
                                                .style(theme::outline_button)
                                                .on_press(Message::CopyToClipboard(
                                                    mi.os_mount_hint.clone(),
                                                    "Windows command copied".into(),
                                                )),
                                        ]
                                        .spacing(6),
                                    )
                                    .width(Length::Fill)
                                    .padding(8)
                                    .style(theme::card_style),
                                );
                            }
                        } else {
                            menu_col = menu_col.push(
                                button(
                                    row![
                                        icons::icon(Icon::Drive, 12.0, p.text),
                                        theme::ui_text("Mount as drive", 12.0),
                                    ]
                                    .spacing(6)
                                    .align_y(Alignment::Center),
                                )
                                .width(Length::Fill)
                                .padding([5, 8])
                                .style(theme::outline_button)
                                .on_press(Message::MountVolume(v.id.clone())),
                            );
                        }
                    } else {
                        menu_col = menu_col.push(
                            button(theme::ui_text("Unlock with keychain", 12.0))
                                .width(Length::Fill)
                                .padding([5, 8])
                                .style(theme::outline_button)
                                .on_press(Message::TryKeychainUnlock(v.id.clone())),
                        );
                    }

                    menu_col = menu_col
                        .push(
                            button(
                                row![
                                    icons::icon(Icon::Info, 12.0, p.text),
                                    theme::ui_text("Details", 12.0),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([5, 8])
                            .style(theme::outline_button)
                            .on_press(Message::OpenVaultDetails(v.id.clone())),
                        )
                        .push(
                            button(
                                row![
                                    icons::icon(Icon::Trash, 12.0, p.fog),
                                    theme::ui_text("Delete", 12.0),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([5, 8])
                            .style(theme::ghost_button)
                            .on_press(Message::RequestDeleteVault(v.id.clone())),
                        );

                    card_col = card_col.push(
                        container(menu_col)
                            .width(Length::Fill)
                            .padding(8)
                            .style(theme::inline_menu_style),
                    );
                }

                row_cards = row_cards.push(
                    container(card_col)
                        .width(Length::FillPortion(1))
                        .padding(10)
                        .style(theme::card_style),
                );
            }
            for _ in chunk.len()..4 {
                row_cards = row_cards.push(container(text("")).width(Length::FillPortion(1)));
            }
            grid = grid.push(row_cards);
        }

        grid.into()
    };

    scrollable(
        column![header, body]
            .width(Length::Fill)
            .spacing(16),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn provider_status_dot<'a>(status: &str) -> (iced::Color, &'a str) {
    let p = theme::palette();
    match status {
        "healthy" => (p.accent, "Healthy"),
        "unhealthy" => (p.danger, "Offline"),
        _ => (p.fog, "Unchecked"),
    }
}

fn format_shard_usage_note(u: &VolumeProviderUsage) -> (String, iced::Color) {
    let p = theme::palette();
    let mut parts = vec![format!("{}/{} shards healthy", u.healthy_shards, u.total_shards)];
    let mut has_issue = false;
    if u.corrupted_shards > 0 {
        parts.push(format!("{} corrupted", u.corrupted_shards));
        has_issue = true;
    }
    if u.missing_shards > 0 {
        parts.push(format!("{} missing", u.missing_shards));
        has_issue = true;
    }
    if u.pending_shards > 0 {
        parts.push(format!("{} pending", u.pending_shards));
    }
    (parts.join(" • "), if has_issue { p.brass } else { p.fog })
}

fn render_provider_detail_card<'a>(
    name: String,
    kind: Option<ProviderKind>,
    status: &str,
    latency_ms: Option<u32>,
    shard_note: Option<(String, iced::Color)>,
) -> Element<'a, Message> {
    let p = theme::palette();
    let (dot_color, status_word) = provider_status_dot(status);
    let family = kind.map(provider_family_label).unwrap_or("Unknown");
    let icon = kind.map(provider_icon).unwrap_or(Icon::Cloud);

    let mut meta_row = row![
        theme::ui_text(family, 11.5).color(p.fog),
        theme::status_dot(dot_color, status_word),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    if let Some(ms) = latency_ms {
        meta_row = meta_row.push(theme::ui_text(format!("{ms} ms"), 11.5).color(p.fog));
    }

    let mut info_col = column![
        theme::ui_semibold(name, 12.5).color(p.text),
        meta_row,
    ]
    .spacing(2)
    .width(Length::Fill);

    if let Some((note, note_color)) = shard_note {
        info_col = info_col.push(theme::ui_text(note, 11.5).color(note_color));
    }

    container(
        row![
            container(icons::icon(icon, 14.0, p.accent_text))
                .width(28)
                .height(28)
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center)
                .style(theme::icon_badge_style(p.accent)),
            info_col,
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(10)
    .style(theme::card_style)
    .into()
}

/// Slide-over Vault Details drawer (the only surface displaying vault IDs).
pub fn details_drawer<'a>(
    state: &'a AppState,
    volume_id: &'a VolumeId,
) -> Option<Element<'a, Message>> {
    let p = theme::palette();
    let vol = state.volumes.iter().find(|v| &v.id == volume_id)?;
    let unlocked = state.unlocked_volumes.contains(volume_id);
    let mount_info = state.mounts.get(volume_id);
    let health = state.vault_health.get(&vol.id);

    let mut body = column![
        row![
            row![
                icons::icon(Icon::Info, 15.0, p.accent_text),
                theme::ui_semibold("Vault details", 16.0).color(p.text),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            horizontal_space(),
            button(icons::icon(Icon::Close, 14.0, p.fog))
                .padding([4, 6])
                .style(theme::ghost_button)
                .on_press(Message::CloseVaultDetails),
        ]
        .width(Length::Fill)
        .align_y(Alignment::Center),
        theme::hairline_divider(),
        column![
            theme::ui_semibold(&vol.name, 15.0).color(p.text),
            row![
                theme::ui_text(kind_label(vol.volume_kind), 12.0).color(p.fog),
                theme::status_dot(
                    if unlocked { p.accent } else { p.fog },
                    if unlocked { "Open" } else { "Locked" }
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(4),
        column![
            theme::ui_text("Vault identifier", 12.0).color(p.fog),
            theme::ui_mono(vol.id.to_string(), 12.0).color(p.text),
        ]
        .spacing(4),
    ]
    .width(Length::Fill)
    .spacing(14);

    if !vol.description.trim().is_empty() {
        body = body.push(
            column![
                theme::ui_text("Description", 12.0).color(p.fog),
                theme::ui_text(&vol.description, 13.0).color(p.text),
            ]
            .spacing(4),
        );
    }

    let topology_note = match vol.volume_kind {
        VolumeKind::Enterprise => "Single cloud (1+0) · pinned to target provider".to_owned(),
        VolumeKind::Standard => format!(
            "Multi-cloud (RS {}+{}) · striped across providers",
            vol.default_data_shards, vol.default_parity_shards
        ),
    };
    let mut storage_col = column![
        theme::ui_text("Storage & providers", 12.0).color(p.fog),
        theme::ui_text(topology_note, 12.0).color(p.text),
    ]
    .width(Length::Fill)
    .spacing(6);

    let find_usage = |pid: i64| {
        health.and_then(|h| h.providers.iter().find(|u| u.provider_id == pid))
    };

    if vol.volume_kind == VolumeKind::Enterprise {
        match vol.target_provider_id {
            Some(pid) => {
                let usage = find_usage(pid);
                if let Some(prov) = state.providers.iter().find(|pr| pr.id == pid) {
                    let note = usage
                        .map(format_shard_usage_note)
                        .or_else(|| Some(("Pinned provider • no chunks stored yet".to_owned(), p.fog)));
                    storage_col = storage_col.push(render_provider_detail_card(
                        prov.display_name.clone(),
                        Some(prov.kind),
                        &prov.status,
                        prov.latency_ms,
                        note,
                    ));
                } else {
                    let note = usage
                        .map(format_shard_usage_note)
                        .or_else(|| Some(("Provider is not currently linked".to_owned(), p.danger)));
                    storage_col = storage_col.push(render_provider_detail_card(
                        format!("Provider #{pid} (unlinked or missing)"),
                        usage.and_then(|u| u.provider_kind),
                        usage.map(|u| u.provider_status.as_str()).unwrap_or("unhealthy"),
                        usage.and_then(|u| u.latency_ms),
                        note,
                    ));
                }
            }
            None => {
                storage_col = storage_col.push(
                    theme::ui_text("No target provider assigned.", 12.0).color(p.fog),
                );
            }
        }

        if let Some(h) = health {
            let extra: Vec<&VolumeProviderUsage> = h
                .providers
                .iter()
                .filter(|u| Some(u.provider_id) != vol.target_provider_id)
                .collect();
            if !extra.is_empty() {
                storage_col = storage_col.push(
                    theme::ui_text("Additional shard locations", 11.5).color(p.fog),
                );
                for u in extra {
                    let live = state.providers.iter().find(|pr| pr.id == u.provider_id);
                    storage_col = storage_col.push(render_provider_detail_card(
                        live.map(|pr| pr.display_name.clone())
                            .unwrap_or_else(|| u.display_name.clone()),
                        live.map(|pr| pr.kind).or(u.provider_kind),
                        live.map(|pr| pr.status.as_str())
                            .unwrap_or(u.provider_status.as_str()),
                        live.and_then(|pr| pr.latency_ms).or(u.latency_ms),
                        Some(format_shard_usage_note(u)),
                    ));
                }
            }
        }
    } else if let Some(h) = health {
        if !h.providers.is_empty() {
            for u in &h.providers {
                let live = state.providers.iter().find(|pr| pr.id == u.provider_id);
                storage_col = storage_col.push(render_provider_detail_card(
                    live.map(|pr| pr.display_name.clone())
                        .unwrap_or_else(|| u.display_name.clone()),
                    live.map(|pr| pr.kind).or(u.provider_kind),
                    live.map(|pr| pr.status.as_str())
                        .unwrap_or(u.provider_status.as_str()),
                    live.and_then(|pr| pr.latency_ms).or(u.latency_ms),
                    Some(format_shard_usage_note(u)),
                ));
            }
        } else if !state.providers.is_empty() {
            storage_col = storage_col.push(
                theme::ui_text(
                    format!("Active storage pool ({} connected)", state.providers.len()),
                    11.5,
                )
                .color(p.fog),
            );
            for prov in &state.providers {
                storage_col = storage_col.push(render_provider_detail_card(
                    prov.display_name.clone(),
                    Some(prov.kind),
                    &prov.status,
                    prov.latency_ms,
                    None,
                ));
            }
        } else {
            storage_col = storage_col.push(
                theme::ui_text("No providers connected yet.", 12.0).color(p.fog),
            );
        }
    } else {
        storage_col = storage_col.push(
            theme::ui_text(
                format!(
                    "Loading provider breakdown... ({} connected)",
                    state.providers.len()
                ),
                11.5,
            )
            .color(p.fog),
        );
    }

    body = body.push(storage_col);

    if let Some(health) = health {
        let healthy_ok = health.at_risk_chunks == 0
            && health.corrupted_shards == 0
            && health.missing_shards == 0;
        let dot_color = if healthy_ok { p.accent } else { p.brass };
        let summary_label = if healthy_ok {
            "Healthy redundancy".to_owned()
        } else {
            format!("{} chunk(s) below target K", health.at_risk_chunks)
        };
        body = body.push(
            column![
                theme::ui_text("Redundancy & integrity health", 12.0).color(p.fog),
                theme::status_dot(dot_color, summary_label),
                theme::ui_text(
                    format!(
                        "{} chunks • {}/{} shards healthy • {} corrupted • {} missing",
                        health.total_chunks,
                        health.healthy_shards,
                        health.total_shards,
                        health.corrupted_shards,
                        health.missing_shards
                    ),
                    11.5,
                )
                .color(p.fog),
            ]
            .spacing(4),
        );
    }

    if unlocked {
        body = body.push(
            row![
                button(theme::ui_text("Recovery kit", 12.0))
                    .padding([6, 12])
                    .style(theme::outline_button)
                    .on_press(Message::GenerateRecoveryKit(vol.id.clone())),
                button(theme::ui_text("Migrate storage", 12.0))
                    .padding([6, 12])
                    .style(theme::outline_button)
                    .on_press(Message::OpenMigrateStorageModal(vol.id.clone())),
            ]
            .spacing(8),
        );
    }

    if let Some(mi) = mount_info {
        let mut drive_actions = row![].spacing(8);
        if let Some(ref drive) = mi.mount_point {
            drive_actions = drive_actions.push(
                button(
                    row![
                        icons::icon(Icon::Drive, 13.0, p.text),
                        theme::ui_text(format!("Open {drive}"), 12.0),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .style(theme::outline_button)
                .on_press(Message::OpenMountedDrive(format!("{drive}\\"))),
            );
        }
        drive_actions = drive_actions
            .push(
                button(
                    row![
                        icons::icon(Icon::Copy, 13.0, p.text),
                        theme::ui_text("Copy address", 12.0),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .style(theme::outline_button)
                .on_press(Message::CopyToClipboard(
                    mi.endpoint_url.clone(),
                    "Drive address copied".into(),
                )),
            )
            .push(
                button(theme::ui_text("Copy command", 12.0))
                    .padding([6, 12])
                    .style(theme::outline_button)
                    .on_press(Message::CopyToClipboard(
                        mi.os_mount_hint.clone(),
                        "Windows command copied".into(),
                    )),
            );
        body = body.push(
            column![
                theme::ui_text("Mounted drive", 12.0).color(p.fog),
                drive_actions,
            ]
            .spacing(8),
        );
    }

    Some(
        container(scrollable(body).height(Length::Shrink))
            .width(380)
            .padding(20)
            .style(theme::floating_card_style)
            .into(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderChoice {
    id: i64,
    label: String,
}

impl std::fmt::Display for ProviderChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Modal content for creating a new vault.
#[allow(clippy::too_many_arguments)]
pub fn create_volume_modal<'a>(
    state: &'a AppState,
    name: &'a str,
    description: &'a str,
    kind: VolumeKind,
    target_provider_id: Option<i64>,
    data_shards: &'a str,
    parity_shards: &'a str,
    passphrase: &'a str,
) -> Element<'a, Message> {
    let p = theme::palette();

    let kind_picker = row![
        button(theme::ui_text("Multi-cloud", 12.0))
            .width(Length::FillPortion(1))
            .padding([8, 12])
            .style(if kind == VolumeKind::Standard {
                theme::primary_button
            } else {
                theme::outline_button
            })
            .on_press(Message::OpenCreateVolume(VolumeKind::Standard)),
        button(theme::ui_text("Single cloud", 12.0))
            .width(Length::FillPortion(1))
            .padding([8, 12])
            .style(if kind == VolumeKind::Enterprise {
                theme::primary_button
            } else {
                theme::outline_button
            })
            .on_press(Message::OpenCreateVolume(VolumeKind::Enterprise)),
    ]
    .width(Length::Fill)
    .spacing(8);

    let mut form = column![
        theme::ui_semibold("Create vault", 18.0).color(p.text),
        theme::ui_text(
            "Your encryption key stays on this device and is never uploaded.",
            12.0,
        )
        .color(p.fog),
        kind_picker,
        theme::ui_text("Name", 12.0).color(p.fog),
        text_input("Personal vault", name)
            .font(theme::body_font())
            .size(theme::scaled(13.0))
            .on_input(Message::CreateVolNameChanged)
            .padding(8)
            .style(theme::input_style),
        theme::ui_text("Description", 12.0).color(p.fog),
        text_input("Optional note", description)
            .font(theme::body_font())
            .size(theme::scaled(13.0))
            .on_input(Message::CreateVolDescChanged)
            .padding(8)
            .style(theme::input_style),
    ]
    .spacing(8);

    if kind == VolumeKind::Enterprise {
        let choices: Vec<ProviderChoice> = state
            .providers
            .iter()
            .map(|pr| ProviderChoice {
                id: pr.id,
                label: pr.display_name.clone(),
            })
            .collect();
        let selected = choices
            .iter()
            .find(|c| Some(c.id) == target_provider_id)
            .cloned();
        form = form.push(theme::ui_text("Storage provider", 12.0).color(p.fog));
        form = form.push(
            pick_list(choices, selected, |c| Message::CreateVolProviderSelected(c.id))
                .placeholder("Select a linked provider")
                .width(Length::Fill)
                .font(theme::body_font())
                .text_size(theme::scaled(13.0))
                .style(theme::pick_list_style)
                .menu_style(theme::pick_list_menu_style),
        );
    } else {
        form = form.push(
            row![
                column![
                    theme::ui_text("Data pieces", 12.0).color(p.fog),
                    text_input("10", data_shards)
                        .font(theme::body_font())
                        .size(theme::scaled(13.0))
                        .on_input(Message::CreateVolDataShardsChanged)
                        .padding(8)
                        .style(theme::input_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
                column![
                    theme::ui_text("Recovery pieces", 12.0).color(p.fog),
                    text_input("4", parity_shards)
                        .font(theme::body_font())
                        .size(theme::scaled(13.0))
                        .on_input(Message::CreateVolParityShardsChanged)
                        .padding(8)
                        .style(theme::input_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
            ]
            .spacing(10),
        );
    }

    form = form
        .push(theme::ui_text("Passphrase", 12.0).color(p.fog))
        .push(
            text_input("Strong passphrase", passphrase)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .secure(true)
                .on_input(Message::CreateVolPassphraseChanged)
                .on_submit(Message::SubmitCreateVolume)
                .padding(8)
                .style(theme::input_style),
        )
        .push(
            row![
                horizontal_space(),
                button(theme::ui_text("Cancel", 13.0))
                    .padding([8, 14])
                    .style(theme::outline_button)
                    .on_press(Message::CloseModal),
                button(theme::ui_text("Create and unlock", 13.0))
                    .padding([8, 14])
                    .style(theme::primary_button)
                    .on_press(Message::SubmitCreateVolume),
            ]
            .spacing(8),
        );

    container(form)
        .width(440)
        .padding(22)
        .style(theme::floating_card_style)
        .into()
}

/// Modal content for unlocking a locked vault.
#[allow(clippy::too_many_arguments)]
pub fn unlock_volume_modal<'a>(
    state: &'a AppState,
    volume_id: &'a VolumeId,
    volume_name: &'a str,
    passphrase: &'a str,
    remember_in_keychain: bool,
    use_recovery_key: bool,
    recovery_key: &'a str,
) -> Element<'a, Message> {
    let p = theme::palette();
    let has_kit = state
        .recovery_kit_known
        .get(volume_id)
        .copied()
        .unwrap_or(false);

    let mut form = column![
        row![
            container(icons::icon(Icon::Unlock, 16.0, p.accent_text))
                .width(34)
                .height(34)
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center)
                .style(theme::icon_badge_style(p.accent)),
            theme::ui_semibold(format!("Unlock \"{volume_name}\""), 18.0).color(p.text),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
        theme::ui_text(
            if use_recovery_key {
                "Enter your offline Vault Recovery Key (AETH-XXXX-...)."
            } else {
                "Enter your passphrase to unlock this vault on this device."
            },
            12.0,
        )
        .color(p.fog),
    ]
    .spacing(12);

    if has_kit || use_recovery_key {
        form = form.push(
            row![
                button(theme::ui_text("Passphrase", 12.0))
                    .width(Length::FillPortion(1))
                    .padding([7, 10])
                    .style(if !use_recovery_key {
                        theme::primary_button
                    } else {
                        theme::outline_button
                    })
                    .on_press(Message::ToggleUnlockRecoveryMode(false)),
                button(theme::ui_text("Recovery key", 12.0))
                    .width(Length::FillPortion(1))
                    .padding([7, 10])
                    .style(if use_recovery_key {
                        theme::primary_button
                    } else {
                        theme::outline_button
                    })
                    .on_press(Message::ToggleUnlockRecoveryMode(true)),
            ]
            .width(Length::Fill)
            .spacing(8),
        );
    }

    if use_recovery_key {
        form = form.push(
            text_input("AETH-XXXX-XXXX-...", recovery_key)
                .font(theme::mono_font())
                .size(theme::scaled(13.0))
                .on_input(Message::UnlockRecoveryKeyChanged)
                .on_submit(Message::SubmitUnlockVolume)
                .padding(8)
                .style(theme::input_style),
        );
    } else {
        form = form.push(
            text_input("Passphrase", passphrase)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .secure(true)
                .on_input(Message::UnlockPassphraseChanged)
                .on_submit(Message::SubmitUnlockVolume)
                .padding(8)
                .style(theme::input_style),
        );
    }

    form = form
        .push(
            checkbox("Remember key in OS keychain", remember_in_keychain)
                .font(theme::body_font())
                .text_size(theme::scaled(13.0))
                .on_toggle(Message::UnlockRememberToggled)
                .style(theme::checkbox_style),
        )
        .push(
            row![
                horizontal_space(),
                button(theme::ui_text("Cancel", 13.0))
                    .padding([8, 14])
                    .style(theme::outline_button)
                    .on_press(Message::CloseModal),
                button(theme::ui_text(
                    if use_recovery_key {
                        "Recover & Unlock"
                    } else {
                        "Unlock"
                    },
                    13.0,
                ))
                .padding([8, 14])
                .style(theme::primary_button)
                .on_press(Message::SubmitUnlockVolume),
            ]
            .spacing(8),
        );

    container(form)
        .width(430)
        .padding(22)
        .style(theme::floating_card_style)
        .into()
}

/// Modal presenting a freshly generated zero-knowledge Vault Recovery Kit.
pub fn recovery_kit_modal<'a>(
    volume_name: &'a str,
    recovery_key: &'a str,
) -> Element<'a, Message> {
    let p = theme::palette();
    let form = column![
        theme::ui_semibold(format!("Recovery Kit — \"{volume_name}\""), 18.0).color(p.text),
        theme::ui_text(
            "Save this single-secret recovery key offline (password manager or printed safe). It is shown once and never stored in plaintext.",
            12.0,
        )
        .color(p.fog),
        container(theme::ui_mono(recovery_key, 13.0).color(p.accent_text))
            .width(Length::Fill)
            .padding(12)
            .style(theme::panel_alt_style),
        row![
            button(
                row![
                    icons::icon(Icon::Copy, 13.0, p.text),
                    theme::ui_text("Copy key", 12.0),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 14])
            .style(theme::outline_button)
            .on_press(Message::CopyToClipboard(
                recovery_key.to_owned(),
                "Recovery key copied to clipboard".into(),
            )),
            button(theme::ui_text("Open printable sheet", 12.0))
                .padding([8, 14])
                .style(theme::outline_button)
                .on_press(Message::ExportRecoveryKitHtml(
                    volume_name.to_owned(),
                    recovery_key.to_owned(),
                )),
            horizontal_space(),
            button(theme::ui_text("Done", 13.0))
                .padding([8, 14])
                .style(theme::primary_button)
                .on_press(Message::CloseModal),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(12);

    container(form)
        .width(480)
        .padding(22)
        .style(theme::floating_card_style)
        .into()
}

/// Modal for migrating a vault's erasure profile & storage placement without re-uploading plaintext.
pub fn migrate_storage_modal<'a>(
    state: &'a AppState,
    volume_name: &'a str,
    kind: VolumeKind,
    target_provider_id: Option<i64>,
    data_shards: &'a str,
    parity_shards: &'a str,
) -> Element<'a, Message> {
    let p = theme::palette();

    let kind_picker = row![
        button(theme::ui_text("Multi-cloud (K+M)", 12.0))
            .width(Length::FillPortion(1))
            .padding([8, 12])
            .style(if kind == VolumeKind::Standard {
                theme::primary_button
            } else {
                theme::outline_button
            })
            .on_press(Message::MigrateKindSelected(VolumeKind::Standard)),
        button(theme::ui_text("Single cloud (1+0)", 12.0))
            .width(Length::FillPortion(1))
            .padding([8, 12])
            .style(if kind == VolumeKind::Enterprise {
                theme::primary_button
            } else {
                theme::outline_button
            })
            .on_press(Message::MigrateKindSelected(VolumeKind::Enterprise)),
    ]
    .width(Length::Fill)
    .spacing(8);

    let mut form = column![
        theme::ui_semibold(format!("Migrate \"{volume_name}\""), 18.0).color(p.text),
        theme::ui_text(
            "Re-encode and relocate encrypted chunks across storage profiles without decrypting keys or leaving plaintext on disk.",
            12.0,
        )
        .color(p.fog),
        kind_picker,
    ]
    .spacing(10);

    if kind == VolumeKind::Enterprise {
        let choices: Vec<ProviderChoice> = state
            .providers
            .iter()
            .map(|pr| ProviderChoice {
                id: pr.id,
                label: pr.display_name.clone(),
            })
            .collect();
        let selected = choices
            .iter()
            .find(|c| Some(c.id) == target_provider_id)
            .cloned();
        form = form.push(theme::ui_text("Target storage provider", 12.0).color(p.fog));
        form = form.push(
            pick_list(choices, selected, |c| Message::MigrateProviderSelected(c.id))
                .placeholder("Select a target provider")
                .width(Length::Fill)
                .font(theme::body_font())
                .text_size(theme::scaled(13.0))
                .style(theme::pick_list_style)
                .menu_style(theme::pick_list_menu_style),
        );
    } else {
        form = form.push(
            row![
                column![
                    theme::ui_text("Data shards (K)", 12.0).color(p.fog),
                    text_input("10", data_shards)
                        .font(theme::body_font())
                        .size(theme::scaled(13.0))
                        .on_input(Message::MigrateDataShardsChanged)
                        .padding(8)
                        .style(theme::input_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
                column![
                    theme::ui_text("Parity shards (M)", 12.0).color(p.fog),
                    text_input("4", parity_shards)
                        .font(theme::body_font())
                        .size(theme::scaled(13.0))
                        .on_input(Message::MigrateParityShardsChanged)
                        .padding(8)
                        .style(theme::input_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
            ]
            .spacing(10),
        );
    }

    form = form.push(
        row![
            horizontal_space(),
            button(theme::ui_text("Cancel", 13.0))
                .padding([8, 14])
                .style(theme::outline_button)
                .on_press(Message::CloseModal),
            button(theme::ui_text("Migrate vault", 13.0))
                .padding([8, 14])
                .style(theme::primary_button)
                .on_press(Message::SubmitMigrateStorage),
        ]
        .spacing(8),
    );

    container(form)
        .width(440)
        .padding(22)
        .style(theme::floating_card_style)
        .into()
}

/// Confirmation modal before permanently deleting a vault (only use of Danger red).
pub fn confirm_delete_vault_modal<'a>(volume_name: &'a str) -> Element<'a, Message> {
    let p = theme::palette();
    let form = column![
        theme::ui_semibold("Delete vault?", 18.0).color(p.text),
        theme::ui_text(
            format!(
                "Delete \"{volume_name}\"? This removes the vault catalog entry and cannot be undone."
            ),
            13.0,
        )
        .color(p.fog),
        row![
            horizontal_space(),
            button(theme::ui_text("Cancel", 13.0))
                .padding([8, 14])
                .style(theme::outline_button)
                .on_press(Message::CloseModal),
            button(theme::ui_text("Delete vault", 13.0))
                .padding([8, 14])
                .style(theme::danger_button)
                .on_press(Message::ConfirmDeleteVault),
        ]
        .spacing(8),
    ]
    .spacing(14);

    container(form)
        .width(400)
        .padding(22)
        .style(theme::floating_card_style)
        .into()
}
