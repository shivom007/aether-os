//! Left navigation rail matching the Cloudy desktop aesthetic with dynamic theming.

use iced::widget::{
    button, column, container, horizontal_space, progress_bar, row, scrollable, vertical_space,
};
use iced::{Alignment, Element, Length};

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

fn rail_row<'a>(
    label: &'a str,
    kind: Icon,
    active: bool,
    target: Route,
) -> Element<'a, Message> {
    let p = theme::palette();
    let icon_color = if active { p.accent_text } else { p.fog };
    let text_el = if active {
        theme::ui_medium(label, 13.0)
    } else {
        theme::ui_text(label, 13.0)
    };
    button(
        row![icons::icon(kind, 16.0, icon_color), text_el]
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([8, 12])
    .style(theme::nav_button(active))
    .on_press(Message::Navigate(target))
    .into()
}

/// Render the 228px left navigation rail.
pub fn view<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();

    let brand = container(
        row![
            icons::brand_cloud(20.0),
            theme::ui_semibold("Aether-OS", 16.0).color(p.text),
        ]
        .spacing(9)
        .align_y(Alignment::Center),
    )
    .padding([18, 16]);

    let primary_nav = column![
        rail_row("Home", Icon::Home, state.route == Route::Dashboard, Route::Dashboard),
        rail_row(
            "Vaults",
            Icon::Vault,
            matches!(state.route, Route::Volumes | Route::EnterpriseVaults),
            Route::Volumes,
        ),
        rail_row("Providers", Icon::Cloud, state.route == Route::Providers, Route::Providers),
        rail_row(
            "Activity",
            Icon::Activity,
            matches!(state.route, Route::Workers | Route::Observability),
            Route::Workers,
        ),
        rail_row("Settings", Icon::Settings, state.route == Route::Settings, Route::Settings),
    ]
    .spacing(3);

    let quick_header = row![
        theme::ui_medium("Quick access", 12.0).color(p.fog),
        horizontal_space(),
        button(icons::icon(Icon::Plus, 14.0, p.fog))
            .padding([3, 5])
            .style(theme::ghost_button)
            .on_press(Message::OpenCreateVolume(aether_domain::VolumeKind::Standard)),
    ]
    .width(Length::Fill)
    .padding([2, 6])
    .align_y(Alignment::Center);

    let mut quick_list = column![].spacing(2);
    for v in &state.volumes {
        let unlocked = state.unlocked_volumes.contains(&v.id);
        let active = state.route == Route::Browser(v.id.clone());
        let label = if active {
            theme::ui_medium(&v.name, 13.0)
        } else {
            theme::ui_text(&v.name, 13.0)
        };
        quick_list = quick_list.push(
            button(
                row![icons::folder_mini(14.0, unlocked), label]
                    .spacing(9)
                    .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([7, 10])
            .style(theme::nav_button(active))
            .on_press(Message::Navigate(Route::Browser(v.id.clone()))),
        );
    }

    // Bottom-left accent-tinted Storage card + Lock all vaults footer
    let total_bytes: u64 = state.recent_files.iter().map(|r| r.file.size_bytes).sum();
    let scale_bytes = if total_bytes == 0 {
        1024 * 1024 * 1024
    } else {
        (total_bytes.next_power_of_two()).max(100 * 1024 * 1024)
    };
    let ratio = if total_bytes == 0 {
        0.0
    } else {
        ((total_bytes as f32 / scale_bytes as f32) * 100.0).clamp(6.0, 100.0)
    };

    let any_open = !state.unlocked_volumes.is_empty();
    let lock_icon_color = if any_open { p.brass } else { p.primary_btn_fg };

    let lock_all_btn = button(
        row![
            icons::icon(Icon::Lock, 13.0, lock_icon_color),
            theme::ui_medium("Lock all vaults", 12.0),
            horizontal_space(),
            theme::ui_text("Ctrl+L", 11.0).color(lock_icon_color),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([8, 10])
    .style(if any_open {
        theme::brass_button
    } else {
        theme::primary_button
    })
    .on_press(Message::PanicLockAll);

    let storage_card = container(
        column![
            row![
                icons::icon(Icon::Cloud, 15.0, p.accent_text),
                theme::ui_semibold("Storage", 13.0).color(p.text),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
            progress_bar(0.0..=100.0, ratio)
                .width(Length::Fill)
                .height(6)
                .style(theme::transfer_progress_style),
            theme::ui_text(
                format!(
                    "{} across {} {}",
                    format_bytes(total_bytes),
                    state.providers.len(),
                    if state.providers.len() == 1 {
                        "provider"
                    } else {
                        "providers"
                    }
                ),
                11.0,
            )
            .color(p.fog),
            lock_all_btn,
        ]
        .width(Length::Fill)
        .spacing(9),
    )
    .width(Length::Fill)
    .padding(12)
    .style(theme::storage_card_style);

    container(
        column![
            brand,
            container(primary_nav).padding([0, 10]),
            container(theme::hairline_divider()).padding([12, 16]),
            container(
                column![
                    quick_header,
                    scrollable(quick_list).height(Length::Shrink),
                ]
                .spacing(6),
            )
            .padding([0, 10]),
            vertical_space(),
            container(storage_card).padding(12),
        ]
        .height(Length::Fill),
    )
    .width(228)
    .height(Length::Fill)
    .style(theme::sidebar_style)
    .into()
}
