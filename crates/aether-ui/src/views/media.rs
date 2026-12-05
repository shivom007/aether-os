//! Native media player view with active theme controls around a dark theater viewport.

use aether_domain::VolumeId;
use iced::widget::{
    button, column, container, horizontal_space, image as iced_image, row, slider,
};
use iced::{Alignment, Color, ContentFit, Element, Length};

use crate::icons::{self, Icon};
use crate::state::{AppState, Message};
use crate::theme;

fn format_timestamp(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let mins = total / 60;
    let rem = total % 60;
    format!("{mins:02}:{rem:02}")
}

/// Render the active native media player workspace for `file_id` inside `volume_id`.
pub fn view<'a>(state: &'a AppState, _volume_id: &'a VolumeId, file_id: i64) -> Element<'a, Message> {
    let p = theme::palette();
    let file_name_fallback = state
        .files
        .iter()
        .find(|f| f.id == file_id)
        .map(|f| f.name.as_str())
        .unwrap_or("Media");

    let Some(player) = &state.media_player else {
        return column![
            row![
                button(
                    row![
                        icons::icon(Icon::Back, 14.0, p.text),
                        theme::ui_text("Back", 12.0),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .style(theme::outline_button)
                .on_press(Message::CloseMediaPlayer),
                theme::ui_semibold(file_name_fallback, 20.0).color(p.text),
                horizontal_space(),
            ]
            .width(Length::Fill)
            .spacing(10)
            .align_y(Alignment::Center),
            container(
                column![
                    theme::ui_semibold("Opening media stream...", 14.0).color(Color::WHITE),
                    theme::ui_text("Decrypting initial chunks in memory.", 12.0).color(p.fog),
                ]
                .spacing(6)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::cinema_surface_style),
        ]
        .width(Length::Fill)
        .spacing(12)
        .height(Length::Fill)
        .into();
    };

    let f = &player.frame;
    let is_image = f.mime_type.starts_with("image/");

    let mut header = row![
        button(
            row![
                icons::icon(Icon::Back, 14.0, p.text),
                theme::ui_text("Back", 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .style(theme::outline_button)
        .on_press(Message::CloseMediaPlayer),
        theme::ui_semibold(&f.file_name, 20.0).color(p.text),
        horizontal_space(),
    ]
    .width(Length::Fill)
    .spacing(10)
    .align_y(Alignment::Center);

    if state.show_performance {
        header = header.push(
            theme::ui_text(
                format!(
                    "Memory {} cached, disk {} cached, {} network reads",
                    f.ram_hits, f.ssd_hits, f.network_fetches
                ),
                11.0,
            )
            .color(p.fog),
        );
    }

    let viewport: Element<'a, Message> = if let Some(handle) = &player.handle {
        container(
            iced_image(handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Contain),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(8)
        .style(theme::cinema_surface_style)
        .into()
    } else if let Some(note) = &f.status_note {
        container(
            column![
                icons::icon(Icon::Info, 26.0, p.brass),
                theme::ui_semibold("Unable to load media", 15.0).color(Color::WHITE),
                theme::ui_text(note, 12.5).color(p.fog),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(24)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .style(theme::cinema_surface_style)
        .into()
    } else {
        container(theme::ui_text("Decoding first frame...", 13.0).color(p.fog))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::cinema_surface_style)
            .into()
    };

    let mut content = column![header, viewport]
        .width(Length::Fill)
        .spacing(12)
        .height(Length::Fill);

    if player.handle.is_some() {
        if let Some(note) = &f.status_note {
            content = content.push(
                container(theme::ui_text(note, 12.0).color(p.brass))
                    .width(Length::Fill)
                    .padding([8, 12])
                    .style(theme::panel_alt_style),
            );
        }
    }

    if !is_image {
        let max_dur = f.duration_secs.unwrap_or(100.0).max(1.0);
        let cur_pos = f.position_secs.clamp(0.0, max_dur);
        let dur_label = f
            .duration_secs
            .map(format_timestamp)
            .unwrap_or_else(|| "--:--".to_owned());

        let transport = container(
            row![
                button(
                    row![
                        icons::icon(
                            if f.playing { Icon::Pause } else { Icon::Play },
                            13.0,
                            p.primary_btn_fg,
                        ),
                        theme::ui_medium(if f.playing { "Pause" } else { "Play" }, 12.0),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([7, 14])
                .style(theme::primary_button)
                .on_press(Message::MediaTogglePlay),
                theme::ui_text(format_timestamp(cur_pos), 12.0).color(p.text),
                slider(0.0..=max_dur, cur_pos, Message::MediaSeek)
                    .step(0.25)
                    .width(Length::Fill)
                    .style(theme::slider_style),
                theme::ui_text(dur_label, 12.0).color(p.fog),
            ]
            .width(Length::Fill)
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([12, 16])
        .style(theme::card_style);
        content = content.push(transport);
    }

    content.into()
}
