//! Home screen styled after the Cloudy visual dashboard: action tiles + 4-col vault cards + 4-col file preview cards.

use aether_domain::VolumeKind;
use iced::widget::{
    button, column, container, horizontal_space, image as iced_image, row, scrollable, text,
};
use iced::{Alignment, ContentFit, Element, Length};

use crate::icons::{self, Icon};
use crate::state::{AppState, Message, Route};
use crate::theme;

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

fn kind_label(kind: VolumeKind) -> &'static str {
    match kind {
        VolumeKind::Standard => "Multi-cloud",
        VolumeKind::Enterprise => "Single cloud",
    }
}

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

fn quick_tile<'a>(
    label: &'a str,
    kind: Icon,
    primary: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let p = theme::palette();
    let fg = if primary { p.primary_btn_fg } else { p.text };
    button(
        column![
            icons::icon(kind, 18.0, fg),
            theme::ui_medium(label, 12.0).color(fg),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .spacing(12)
        .align_x(Alignment::Start),
    )
    .width(Length::FillPortion(1))
    .height(Length::Fixed(84.0))
    .padding(14)
    .style(if primary {
        theme::primary_button
    } else {
        theme::outline_button
    })
    .on_press(on_press)
    .into()
}

/// Render the Home view matching the Cloudy layout.
pub fn view<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();

    let upload_target = state
        .volumes
        .iter()
        .find(|v| state.unlocked_volumes.contains(&v.id))
        .or_else(|| state.volumes.first())
        .map(|v| Route::Browser(v.id.clone()))
        .unwrap_or(Route::Volumes);

    let action_strip = row![
        quick_tile(
            "Create vault",
            Icon::Plus,
            true,
            Message::OpenCreateVolume(VolumeKind::Standard),
        ),
        quick_tile(
            "Upload or drop",
            Icon::Upload,
            false,
            Message::Navigate(upload_target),
        ),
        quick_tile(
            "Open vaults",
            Icon::Folder,
            false,
            Message::Navigate(Route::Volumes),
        ),
        quick_tile(
            "Add provider",
            Icon::Cloud,
            false,
            Message::Navigate(Route::Providers),
        ),
        quick_tile(
            "Activity",
            Icon::Activity,
            false,
            Message::Navigate(Route::Workers),
        ),
    ]
    .width(Length::Fill)
    .spacing(12);

    let q = state.search_query.trim().to_ascii_lowercase();
    let matching_vaults: Vec<_> = state
        .volumes
        .iter()
        .filter(|v| q.is_empty() || v.name.to_ascii_lowercase().contains(&q))
        .take(4)
        .collect();

    let vaults_header = row![
        theme::ui_semibold("Vaults", 16.0).color(p.text),
        horizontal_space(),
        button(theme::ui_medium("View more", 12.0))
            .padding([6, 12])
            .style(theme::emerald_outline_button)
            .on_press(Message::Navigate(Route::Volumes)),
    ]
    .width(Length::Fill)
    .align_y(Alignment::Center);

    let vaults_grid: Element<'a, Message> = if matching_vaults.is_empty() {
        container(
            column![
                theme::ui_text(
                    "No vaults yet. Create a vault to encrypt and organize your files.",
                    13.0,
                )
                .color(p.fog),
                button(theme::ui_text("Create vault", 12.0))
                    .padding([7, 14])
                    .style(theme::primary_button)
                    .on_press(Message::OpenCreateVolume(VolumeKind::Standard)),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .padding(28)
        .align_x(iced::alignment::Horizontal::Center)
        .style(theme::card_style)
        .into()
    } else {
        let mut grid_row = row![].width(Length::Fill).spacing(14);
        for v in &matching_vaults {
            let unlocked = state.unlocked_volumes.contains(&v.id);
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

            let footer = row![
                icons::folder_mini(14.0, unlocked),
                column![
                    theme::ui_semibold(&v.name, 13.0).color(p.text),
                    theme::status_dot(
                        if unlocked { p.accent } else { p.fog },
                        format!(
                            "{}, {}",
                            kind_label(v.volume_kind),
                            if unlocked { "Open" } else { "Locked" }
                        ),
                    ),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(icons::icon(Icon::MoreVertical, 14.0, p.fog))
                    .padding([4, 6])
                    .style(theme::ghost_button)
                    .on_press(Message::Navigate(Route::Volumes)),
            ]
            .width(Length::Fill)
            .spacing(8)
            .align_y(Alignment::Center);

            grid_row = grid_row.push(
                container(column![preview_well, footer].spacing(10).width(Length::Fill))
                    .width(Length::FillPortion(1))
                    .padding(10)
                    .style(theme::card_style),
            );
        }
        for _ in matching_vaults.len()..4 {
            grid_row = grid_row.push(container(text("")).width(Length::FillPortion(1)));
        }
        grid_row.into()
    };

    let matching_files: Vec<_> = state
        .recent_files
        .iter()
        .filter(|r| {
            q.is_empty()
                || r.file.name.to_ascii_lowercase().contains(&q)
                || r.volume_name.to_ascii_lowercase().contains(&q)
        })
        .collect();

    let files_header = row![
        theme::ui_semibold("Recent files", 16.0).color(p.text),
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

    let files_section: Element<'a, Message> = if state.recent_files.is_empty() {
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
                button(theme::ui_text("Open vaults", 12.0))
                    .padding([8, 14])
                    .style(theme::outline_button)
                    .on_press(Message::Navigate(Route::Volumes)),
            ]
            .spacing(12)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([36, 24])
        .align_x(iced::alignment::Horizontal::Center)
        .style(theme::card_style)
        .into()
    } else if matching_files.is_empty() {
        container(theme::ui_text("No files match your search.", 13.0).color(p.fog))
            .width(Length::Fill)
            .padding(28)
            .align_x(iced::alignment::Horizontal::Center)
            .style(theme::card_style)
            .into()
    } else if state.grid_view {
        let mut grid_rows = column![].width(Length::Fill).spacing(14);
        for chunk in matching_files.chunks(4) {
            let mut row_el = row![].width(Length::Fill).spacing(14);
            for item in chunk {
                let (kind_icon, tint) = icons::file_icon(&item.file.mime_type, &item.file.name);
                let preview_content: Element<'a, Message> =
                    if let Some(handle) = state.thumbnails.get(&item.file.id) {
                        iced_image(handle.clone())
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .content_fit(ContentFit::Cover)
                            .into()
                    } else {
                        icons::file_type_doc(&item.file.mime_type, &item.file.name, 78.0)
                    };

                let open_msg = if is_playable_media(&item.file.mime_type, &item.file.name) {
                    Message::OpenMediaPlayer(item.file.id)
                } else {
                    Message::Navigate(Route::Browser(item.volume_id.clone()))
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
                .on_press(open_msg);

                let footer = row![
                    icons::icon(kind_icon, 15.0, tint),
                    column![
                        theme::ui_semibold(&item.file.name, 13.0).color(p.text),
                        theme::ui_text(
                            format!("{}, {}", item.volume_name, format_bytes(item.file.size_bytes)),
                            11.0,
                        )
                        .color(p.fog),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(icons::icon(Icon::MoreVertical, 14.0, p.fog))
                        .padding([4, 6])
                        .style(theme::ghost_button)
                        .on_press(Message::Navigate(Route::Browser(item.volume_id.clone()))),
                ]
                .width(Length::Fill)
                .spacing(8)
                .align_y(Alignment::Center);

                row_el = row_el.push(
                    container(column![preview_well, footer].spacing(10).width(Length::Fill))
                        .width(Length::FillPortion(1))
                        .padding(10)
                        .style(theme::card_style),
                );
            }
            for _ in chunk.len()..4 {
                row_el = row_el.push(container(text("")).width(Length::FillPortion(1)));
            }
            grid_rows = grid_rows.push(row_el);
        }
        grid_rows.into()
    } else {
        let mut table_col = column![
            container(
                row![
                    theme::ui_text("Name", 11.0)
                        .color(p.fog)
                        .width(Length::FillPortion(5)),
                    theme::ui_text("Vault", 11.0)
                        .color(p.fog)
                        .width(Length::FillPortion(2)),
                    theme::ui_text("Size", 11.0)
                        .color(p.fog)
                        .width(Length::FillPortion(2)),
                    horizontal_space().width(Length::Fixed(120.0)),
                ]
                .width(Length::Fill)
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 16]),
            theme::hairline_divider(),
        ]
        .width(Length::Fill);

        for (idx, item) in matching_files.iter().enumerate() {
            if idx > 0 {
                table_col = table_col.push(theme::hairline_divider());
            }
            let (kind_icon, tint) = icons::file_icon(&item.file.mime_type, &item.file.name);
            let mut action_row = row![].spacing(6).align_y(Alignment::Center);
            if is_playable_media(&item.file.mime_type, &item.file.name) {
                let play_label = if item.file.mime_type.starts_with("image/") {
                    "Preview"
                } else {
                    "Play"
                };
                action_row = action_row.push(
                    button(theme::ui_text(play_label, 12.0))
                        .padding([5, 10])
                        .style(theme::outline_button)
                        .on_press(Message::OpenMediaPlayer(item.file.id)),
                );
            }
            action_row = action_row.push(
                button(theme::ui_text("Open vault", 12.0))
                    .padding([5, 10])
                    .style(theme::outline_button)
                    .on_press(Message::Navigate(Route::Browser(item.volume_id.clone()))),
            );

            table_col = table_col.push(
                container(
                    row![
                        row![
                            icons::icon(kind_icon, 16.0, tint),
                            theme::ui_medium(&item.file.name, 13.0).color(p.text),
                        ]
                        .width(Length::FillPortion(5))
                        .spacing(10)
                        .align_y(Alignment::Center),
                        theme::ui_text(&item.volume_name, 12.0)
                            .color(p.fog)
                            .width(Length::FillPortion(2)),
                        theme::ui_text(format_bytes(item.file.size_bytes), 12.0)
                            .color(p.fog)
                            .width(Length::FillPortion(2)),
                        container(action_row)
                            .width(Length::Fixed(120.0))
                            .align_x(iced::alignment::Horizontal::Right),
                    ]
                    .width(Length::Fill)
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .padding([11, 16]),
            );
        }

        container(table_col)
            .width(Length::Fill)
            .style(theme::card_style)
            .into()
    };

    scrollable(
        column![
            theme::ui_semibold("Home", 20.0).color(p.text),
            action_strip,
            column![vaults_header, vaults_grid].spacing(12).width(Length::Fill),
            column![files_header, files_section].spacing(12).width(Length::Fill),
        ]
        .width(Length::Fill)
        .spacing(18),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}
