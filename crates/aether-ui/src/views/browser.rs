//! Vault file browser styled with action tiles + 4-col folder cards + file cards / list toggle.

use aether_domain::VolumeId;
use iced::widget::{
    button, column, container, horizontal_space, image as iced_image, row, scrollable, text,
    text_input,
};
use iced::{Alignment, ContentFit, Element, Length};

use crate::icons::{self, Icon};
use crate::state::{AppState, Message, Route};
use crate::theme;

fn is_playable_media(mime: &str, name: &str) -> bool {
    let m = mime.to_ascii_lowercase();
    if m.starts_with("video/") || m.starts_with("audio/") || m.starts_with("image/") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    [
        ".mp4", ".m4v", ".mov", ".mkv", ".webm", ".mp3", ".wav", ".flac", ".ogg", ".m4a", ".png",
        ".jpg", ".jpeg", ".webp", ".gif", ".bmp",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn quick_tile<'a>(
    label: impl Into<String>,
    kind: Icon,
    primary: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let p = theme::palette();
    let fg = if primary { p.primary_btn_fg } else { p.text };
    button(
        column![
            icons::icon(kind, 18.0, fg),
            theme::ui_medium(label.into(), 12.0).color(fg),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .spacing(10)
        .align_x(Alignment::Start),
    )
    .width(Length::FillPortion(1))
    .height(Length::Fixed(78.0))
    .padding(14)
    .style(if primary {
        theme::primary_button
    } else {
        theme::outline_button
    })
    .on_press(on_press)
    .into()
}

/// Render the vault file browser with matching vault name page title.
pub fn view<'a>(state: &'a AppState, volume_id: &'a VolumeId) -> Element<'a, Message> {
    let p = theme::palette();
    let vol = state.volumes.iter().find(|v| &v.id == volume_id);
    let vol_name = vol.map(|v| v.name.as_str()).unwrap_or("Vault");
    let unlocked = state.unlocked_volumes.contains(volume_id);
    let mount_info = state.mounts.get(volume_id);

    let mut crumb_row = row![].spacing(4).align_y(Alignment::Center);
    for (idx, (_, label)) in state.breadcrumbs.iter().enumerate() {
        if idx > 0 {
            crumb_row = crumb_row.push(theme::ui_text("/", 12.0).color(p.fog));
        }
        crumb_row = crumb_row.push(
            button(theme::ui_text(label, 12.0))
                .padding([3, 8])
                .style(theme::ghost_button)
                .on_press(Message::NavigateBreadcrumb(idx)),
        );
    }

    let top_actions = if unlocked {
        row![
            button(
                row![
                    icons::icon(Icon::Lock, 13.0, p.text),
                    theme::ui_text("Lock", 12.0),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([7, 12])
            .style(theme::outline_button)
            .on_press(Message::LockVolume(volume_id.clone())),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
    } else {
        row![
            button(theme::ui_text("Unlock with keychain", 12.0))
                .padding([7, 12])
                .style(theme::outline_button)
                .on_press(Message::TryKeychainUnlock(volume_id.clone())),
            button(
                row![
                    icons::icon(Icon::Unlock, 13.0, p.primary_btn_fg),
                    theme::ui_medium("Unlock", 12.0),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([7, 14])
            .style(theme::primary_button)
            .on_press(Message::OpenUnlockModal(volume_id.clone())),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
    };

    let header = row![
        column![
            row![
                button(icons::icon(Icon::Back, 14.0, p.fog))
                    .padding([5, 7])
                    .style(theme::ghost_button)
                    .on_press(Message::Navigate(Route::Volumes)),
                theme::ui_semibold(vol_name, 22.0).color(p.text),
                theme::status_dot(
                    if unlocked { p.accent } else { p.fog },
                    if unlocked { "Open" } else { "Locked" }
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            crumb_row,
        ]
        .spacing(4),
        horizontal_space(),
        top_actions,
    ]
    .width(Length::Fill)
    .align_y(Alignment::Center);

    if !unlocked {
        return column![
            header,
            container(
                column![
                    container(icons::folder_hero(50.0, false))
                        .width(74)
                        .height(62)
                        .align_x(iced::alignment::Horizontal::Center)
                        .align_y(iced::alignment::Vertical::Center),
                    theme::ui_semibold("This vault is locked", 16.0).color(p.text),
                    theme::ui_text(
                        "Unlock with your passphrase or saved keychain entry to decrypt filenames and browse files.",
                        13.0,
                    )
                    .color(p.fog),
                    button(
                        row![
                            icons::icon(Icon::Unlock, 14.0, p.primary_btn_fg),
                            theme::ui_medium("Unlock", 13.0),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .padding([8, 16])
                    .style(theme::primary_button)
                    .on_press(Message::OpenUnlockModal(volume_id.clone())),
                ]
                .spacing(12)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([42, 24])
            .align_x(iced::alignment::Horizontal::Center)
            .style(theme::card_style),
        ]
        .width(Length::Fill)
        .spacing(16)
        .into();
    }

    let mount_tile = if let Some(mi) = mount_info {
        if let Some(ref drive) = mi.mount_point {
            quick_tile(
                format!("Open drive {drive}"),
                Icon::Drive,
                false,
                Message::OpenMountedDrive(format!("{drive}\\")),
            )
        } else {
            quick_tile(
                "Copy drive address",
                Icon::Copy,
                false,
                Message::CopyToClipboard(mi.endpoint_url.clone(), "Drive address copied".into()),
            )
        }
    } else {
        quick_tile(
            "Mount as drive",
            Icon::Drive,
            false,
            Message::MountVolume(volume_id.clone()),
        )
    };

    let action_strip = row![
        quick_tile("Upload files", Icon::Upload, true, Message::PickUploadFiles),
        quick_tile("New folder", Icon::Plus, false, Message::OpenCreateFolderModal),
        mount_tile,
        quick_tile(
            "Check pieces",
            Icon::Shield,
            false,
            Message::ScrubVolume(volume_id.clone()),
        ),
    ]
    .width(Length::Fill)
    .spacing(12);

    let q = state.search_query.trim().to_ascii_lowercase();
    let folders: Vec<_> = state
        .folders
        .iter()
        .filter(|f| q.is_empty() || f.name.to_ascii_lowercase().contains(&q))
        .collect();
    let files: Vec<_> = state
        .files
        .iter()
        .filter(|f| q.is_empty() || f.name.to_ascii_lowercase().contains(&q))
        .collect();

    let mut content_col = column![action_strip].width(Length::Fill).spacing(20);

    // Folders visual grid (4 columns)
    if !folders.is_empty() {
        let mut folders_grid = column![theme::ui_semibold("Folders", 15.0).color(p.text)]
            .width(Length::Fill)
            .spacing(12);

        for chunk in folders.chunks(4) {
            let mut row_cards = row![].width(Length::Fill).spacing(14);
            for folder in chunk {
                let open_msg = Message::OpenBrowserFolder(Some(folder.id), folder.name.clone());
                let preview_well = button(
                    container(icons::folder_hero(44.0, true))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .center_x(Length::Fill)
                        .center_y(Length::Fill),
                )
                .width(Length::Fill)
                .height(Length::Fixed(92.0))
                .style(theme::preview_tile_button)
                .on_press(open_msg);

                let footer = row![
                    icons::folder_mini(14.0, true),
                    column![
                        theme::ui_semibold(&folder.name, 13.0).color(p.text),
                        theme::ui_text("Folder", 11.0).color(p.fog),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(icons::icon(Icon::Trash, 13.0, p.fog))
                        .padding([4, 6])
                        .style(theme::ghost_button)
                        .on_press(Message::DeleteFolder(folder.id)),
                ]
                .width(Length::Fill)
                .spacing(8)
                .align_y(Alignment::Center);

                row_cards = row_cards.push(
                    container(column![preview_well, footer].spacing(10).width(Length::Fill))
                        .width(Length::FillPortion(1))
                        .padding(10)
                        .style(theme::card_style),
                );
            }
            for _ in chunk.len()..4 {
                row_cards = row_cards.push(container(text("")).width(Length::FillPortion(1)));
            }
            folders_grid = folders_grid.push(row_cards);
        }
        content_col = content_col.push(folders_grid);
    }

    // Files section with List / Grid toggle
    let files_header = row![
        theme::ui_semibold("Files", 15.0).color(p.text),
        horizontal_space(),
        row![
            button(icons::icon(
                Icon::List,
                14.0,
                if !state.grid_view { p.accent_text } else { p.fog },
            ))
            .padding([5, 8])
            .style(theme::segmented_toggle_button(!state.grid_view))
            .on_press(Message::SetGridView(false)),
            button(icons::icon(
                Icon::Grid,
                14.0,
                if state.grid_view { p.accent_text } else { p.fog },
            ))
            .padding([5, 8])
            .style(theme::segmented_toggle_button(state.grid_view))
            .on_press(Message::SetGridView(true)),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    ]
    .width(Length::Fill)
    .align_y(Alignment::Center);

    let files_surface: Element<'a, Message> = if state.folders.is_empty() && state.files.is_empty() {
        container(
            column![
                container(icons::icon(Icon::Upload, 22.0, p.accent_text))
                    .width(52)
                    .height(52)
                    .align_x(iced::alignment::Horizontal::Center)
                    .align_y(iced::alignment::Vertical::Center)
                    .style(theme::icon_badge_style(p.accent)),
                theme::ui_text(
                    "No files yet. Drop files here to encrypt and upload them.",
                    13.0,
                )
                .color(p.fog),
                button(theme::ui_text("Upload files", 12.0))
                    .padding([8, 14])
                    .style(theme::primary_button)
                    .on_press(Message::PickUploadFiles),
            ]
            .spacing(12)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([42, 24])
        .align_x(iced::alignment::Horizontal::Center)
        .style(theme::card_style)
        .into()
    } else if files.is_empty() && folders.is_empty() {
        container(theme::ui_text("No items match your search.", 13.0).color(p.fog))
            .width(Length::Fill)
            .padding(32)
            .align_x(iced::alignment::Horizontal::Center)
            .style(theme::card_style)
            .into()
    } else if files.is_empty() {
        container(
            theme::ui_text(
                "No files in this folder yet. Drop files here to encrypt and upload them.",
                13.0,
            )
            .color(p.fog),
        )
        .width(Length::Fill)
        .padding(28)
        .align_x(iced::alignment::Horizontal::Center)
        .style(theme::card_style)
        .into()
    } else if state.grid_view {
        let cols = if state.inspected_file.is_some() { 3 } else { 4 };
        let mut grid_rows = column![].width(Length::Fill).spacing(14);
        for chunk in files.chunks(cols) {
            let mut row_el = row![].width(Length::Fill).spacing(14);
            for file in chunk {
                let (kind_icon, tint) = icons::file_icon(&file.mime_type, &file.name);
                let menu_open = state.open_file_menu == Some(file.id);
                let playable = is_playable_media(&file.mime_type, &file.name);

                let preview_content: Element<'a, Message> =
                    if let Some(handle) = state.thumbnails.get(&file.id) {
                        iced_image(handle.clone())
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .content_fit(ContentFit::Cover)
                            .into()
                    } else {
                        icons::file_type_doc(&file.mime_type, &file.name, 78.0)
                    };

                let primary_click = if playable {
                    Message::OpenMediaPlayer(file.id)
                } else {
                    Message::InspectFile(file.id)
                };

                let preview_well = button(
                    container(preview_content)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .center_x(Length::Fill)
                        .center_y(Length::Fill),
                )
                .width(Length::Fill)
                .height(Length::Fixed(116.0))
                .style(theme::preview_tile_button)
                .on_press(primary_click);

                let pinned = state.pinned_file_ids.contains(&file.id);
                let mut status_badges = row![
                    theme::ui_text(format_bytes(file.size_bytes), 11.0).color(p.fog),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                if pinned {
                    status_badges = status_badges.push(theme::ui_text("• Offline", 11.0).color(p.accent_text));
                }
                if file.conflict_label.is_some() {
                    status_badges = status_badges.push(theme::ui_text("• Conflict", 11.0).color(p.brass));
                }

                let footer = row![
                    icons::icon(kind_icon, 15.0, tint),
                    column![
                        theme::ui_semibold(&file.name, 13.0).color(p.text),
                        status_badges,
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(icons::icon(Icon::MoreVertical, 14.0, p.fog))
                        .padding([4, 6])
                        .style(theme::ghost_button)
                        .on_press(Message::ToggleFileMenu(file.id)),
                ]
                .width(Length::Fill)
                .spacing(8)
                .align_y(Alignment::Center);

                let mut card_col = column![preview_well, footer].width(Length::Fill).spacing(10);

                if menu_open {
                    let mut menu_col = column![].width(Length::Fill).spacing(5);
                    if playable {
                        let play_label = if file.mime_type.starts_with("image/") {
                            "Preview"
                        } else {
                            "Play"
                        };
                        menu_col = menu_col.push(
                            button(
                                row![
                                    icons::icon(Icon::Play, 12.0, p.text),
                                    theme::ui_text(play_label, 12.0),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([5, 8])
                            .style(theme::outline_button)
                            .on_press(Message::OpenMediaPlayer(file.id)),
                        );
                    }
                    menu_col = menu_col
                        .push(
                            button(
                                row![
                                    icons::icon(Icon::Shield, 12.0, if pinned { p.accent_text } else { p.text }),
                                    theme::ui_text(if pinned { "Unpin offline" } else { "Pin offline" }, 12.0),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([5, 8])
                            .style(theme::outline_button)
                            .on_press(Message::ToggleFilePinned(file.id, !pinned)),
                        )
                        .push(
                            button(
                                row![
                                    icons::icon(Icon::Download, 12.0, p.text),
                                    theme::ui_text("Download", 12.0),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([5, 8])
                            .style(theme::outline_button)
                            .on_press(Message::PickDownloadPath(file.id, file.name.clone())),
                        )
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
                            .on_press(Message::InspectFile(file.id)),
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
                            .on_press(Message::DeleteFile(file.id)),
                        );

                    card_col = card_col.push(
                        container(menu_col)
                            .width(Length::Fill)
                            .padding(8)
                            .style(theme::inline_menu_style),
                    );
                }

                row_el = row_el.push(
                    container(card_col)
                        .width(Length::FillPortion(1))
                        .padding(10)
                        .style(theme::card_style),
                );
            }
            for _ in chunk.len()..cols {
                row_el = row_el.push(container(text("")).width(Length::FillPortion(1)));
            }
            grid_rows = grid_rows.push(row_el);
        }
        grid_rows.into()
    } else {
        let mut table = column![
            container(
                row![
                    theme::ui_text("Name", 11.0).color(p.fog).width(Length::Fill),
                    theme::ui_text("Size", 11.0)
                        .color(p.fog)
                        .width(Length::Fixed(90.0)),
                    horizontal_space().width(Length::Fixed(210.0)),
                ]
                .width(Length::Fill)
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 16]),
            theme::hairline_divider(),
        ]
        .width(Length::Fill);

        for (idx, file) in files.iter().enumerate() {
            if idx > 0 {
                table = table.push(theme::hairline_divider());
            }
            let (kind_icon, tint) = icons::file_icon(&file.mime_type, &file.name);
            let mut file_actions = row![].spacing(6).align_y(Alignment::Center);
            if is_playable_media(&file.mime_type, &file.name) {
                let label = if file.mime_type.starts_with("image/") {
                    "Preview"
                } else {
                    "Play"
                };
                file_actions = file_actions.push(
                    button(theme::ui_text(label, 12.0))
                        .padding([5, 10])
                        .style(theme::outline_button)
                        .on_press(Message::OpenMediaPlayer(file.id)),
                );
            }

            let pinned = state.pinned_file_ids.contains(&file.id);
            file_actions = file_actions
                .push(
                    button(icons::icon(
                        Icon::Shield,
                        13.0,
                        if pinned { p.accent_text } else { p.fog },
                    ))
                    .padding([5, 7])
                    .style(theme::ghost_button)
                    .on_press(Message::ToggleFilePinned(file.id, !pinned)),
                )
                .push(
                    button(icons::icon(Icon::Info, 13.0, p.fog))
                        .padding([5, 7])
                        .style(theme::ghost_button)
                        .on_press(Message::InspectFile(file.id)),
                )
                .push(
                    button(icons::icon(Icon::Download, 13.0, p.text))
                        .padding([5, 7])
                        .style(theme::outline_button)
                        .on_press(Message::PickDownloadPath(file.id, file.name.clone())),
                )
                .push(
                    button(icons::icon(Icon::Trash, 13.0, p.fog))
                        .padding([5, 7])
                        .style(theme::ghost_button)
                        .on_press(Message::DeleteFile(file.id)),
                );

            let mut name_row = row![
                icons::icon(kind_icon, 16.0, tint),
                theme::ui_medium(&file.name, 13.0).color(p.text),
            ]
            .width(Length::Fill)
            .spacing(10)
            .align_y(Alignment::Center);
            if pinned {
                name_row = name_row.push(theme::ui_text("Offline", 11.0).color(p.accent_text));
            }
            if file.conflict_label.is_some() {
                name_row = name_row.push(theme::ui_text("Conflict", 11.0).color(p.brass));
            }

            table = table.push(
                container(
                    row![
                        name_row,
                        theme::ui_text(format_bytes(file.size_bytes), 12.0)
                            .color(p.fog)
                            .width(Length::Fixed(90.0)),
                        container(file_actions)
                            .width(Length::Fixed(240.0))
                            .align_x(iced::alignment::Horizontal::Right),
                    ]
                    .width(Length::Fill)
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .padding([11, 16]),
            );
        }

        container(table)
            .width(Length::Fill)
            .style(theme::card_style)
            .into()
    };

    content_col = content_col.push(
        column![files_header, files_surface]
            .width(Length::Fill)
            .spacing(12),
    );

    let main_pane = scrollable(content_col)
        .width(Length::FillPortion(3))
        .height(Length::Fill);

    let body: Element<'a, Message> = if let Some(det) = &state.inspected_file {
        let mut inspector_col = column![
            row![
                theme::ui_semibold("File details", 15.0).color(p.text),
                horizontal_space(),
                button(icons::icon(Icon::Close, 14.0, p.fog))
                    .padding([4, 6])
                    .style(theme::ghost_button)
                    .on_press(Message::CloseInspector),
            ]
            .width(Length::Fill)
            .align_y(Alignment::Center),
            theme::hairline_divider(),
        ]
        .width(Length::Fill)
        .spacing(10);

        if let Some(handle) = state.thumbnails.get(&det.file.id) {
            inspector_col = inspector_col.push(
                iced_image(handle.clone())
                    .width(Length::Fixed(200.0))
                    .content_fit(ContentFit::Contain),
            );
        }

        let mut piece_map = row![].spacing(4).align_y(Alignment::Center);
        let displayed = det.shard_count.min(24);
        for i in 0..displayed {
            let color = if i < det.healthy_shards {
                p.accent
            } else {
                p.danger
            };
            piece_map = piece_map.push(
                container(text("").size(1))
                    .width(10)
                    .height(10)
                    .style(theme::piece_dot_style(color, 2.5)),
            );
        }

        inspector_col = inspector_col
            .push(theme::ui_semibold(&det.file.name, 14.0).color(p.accent_text))
            .push(
                column![
                    theme::ui_text("Size", 11.0).color(p.fog),
                    theme::ui_text(format_bytes(det.file.size_bytes), 13.0).color(p.text),
                ]
                .spacing(2),
            )
            .push(
                column![
                    theme::ui_text("Type", 11.0).color(p.fog),
                    theme::ui_text(&det.file.mime_type, 13.0).color(p.text),
                ]
                .spacing(2),
            )
            .push(
                column![
                    theme::ui_text("Pieces", 11.0).color(p.fog),
                    piece_map,
                    theme::ui_text(
                        format!("{} of {} pieces healthy", det.healthy_shards, det.shard_count),
                        12.0,
                    )
                    .color(p.fog),
                ]
                .spacing(6),
            )
            .push(
                column![
                    theme::ui_text("File id", 11.0).color(p.fog),
                    theme::ui_mono(det.file.uuid.to_string(), 11.0).color(p.fog),
                ]
                .spacing(2),
            );

        let inspector = container(inspector_col)
            .width(Length::FillPortion(2))
            .padding(18)
            .style(theme::card_style);

        row![main_pane, inspector]
            .width(Length::Fill)
            .spacing(16)
            .height(Length::Fill)
            .into()
    } else {
        main_pane.into()
    };

    column![header, body]
        .width(Length::Fill)
        .spacing(16)
        .height(Length::Fill)
        .into()
}

/// Modal for creating a new folder.
pub fn create_folder_modal<'a>(name: &'a str) -> Element<'a, Message> {
    let p = theme::palette();
    container(
        column![
            theme::ui_semibold("New folder", 18.0).color(p.text),
            text_input("Folder name", name)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .on_input(Message::FolderNameChanged)
                .on_submit(Message::SubmitCreateFolder)
                .padding(8)
                .style(theme::input_style),
            row![
                horizontal_space(),
                button(theme::ui_text("Cancel", 13.0))
                    .padding([8, 14])
                    .style(theme::outline_button)
                    .on_press(Message::CloseModal),
                button(theme::ui_text("Create folder", 13.0))
                    .padding([8, 14])
                    .style(theme::primary_button)
                    .on_press(Message::SubmitCreateFolder),
            ]
            .spacing(8),
        ]
        .spacing(12),
    )
    .width(380)
    .padding(22)
    .style(theme::floating_card_style)
    .into()
}
