//! Floating bottom-right transfer dock styled with active theme tokens.

use iced::widget::{
    button, column, container, horizontal_space, progress_bar, row, scrollable,
};
use iced::{Alignment, Element, Length};

use crate::bridge::{UiTransferKind, UiTransferStage};
use crate::icons::{self, Icon};
use crate::state::{AppState, Message};
use crate::theme;

/// Render the collapsible bottom-right transfer drawer if any transfers exist.
pub fn view<'a>(state: &'a AppState) -> Option<Element<'a, Message>> {
    if state.transfers.is_empty() {
        return None;
    }
    let p = theme::palette();

    let mut items: Vec<_> = state.transfers.values().collect();
    items.sort_by(|a, b| a.name.cmp(&b.name));

    let active_count = items
        .iter()
        .filter(|t| {
            matches!(
                t.stage,
                UiTransferStage::Queued
                    | UiTransferStage::Encrypting
                    | UiTransferStage::Transferring
            )
        })
        .count();

    let header_title = if active_count == 0 {
        "Transfers".to_owned()
    } else if active_count == 1 {
        "Transfers, 1 active".to_owned()
    } else {
        format!("Transfers, {active_count} active")
    };

    let header = row![
        theme::ui_semibold(header_title, 13.0).color(p.text),
        horizontal_space(),
        button(theme::ui_text(
            if state.transfer_drawer_open { "Hide" } else { "Show" },
            11.0,
        ))
        .padding([3, 8])
        .style(theme::outline_button)
        .on_press(Message::ToggleTransferDrawer),
        button(theme::ui_text("Clear", 11.0))
            .padding([3, 8])
            .style(theme::outline_button)
            .on_press(Message::ClearCompletedTransfers),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    if !state.transfer_drawer_open {
        return Some(
            container(header)
                .width(340)
                .padding([10, 12])
                .style(theme::floating_card_style)
                .into(),
        );
    }

    let mut list = column![].width(Length::Fill);
    for (idx, t) in items.iter().enumerate() {
        if idx > 0 {
            list = list.push(theme::hairline_divider());
        }
        let (dir_icon, dir_label) = match t.kind {
            UiTransferKind::Upload => (Icon::Upload, "Uploading"),
            UiTransferKind::Download => (Icon::Download, "Downloading"),
        };
        let pct = if t.total_bytes > 0 {
            ((t.completed_bytes as f32 / t.total_bytes as f32) * 100.0).clamp(0.0, 100.0)
        } else if t.stage == UiTransferStage::Complete {
            100.0
        } else {
            0.0
        };
        let status_label = match t.stage {
            UiTransferStage::Queued => "Queued".to_owned(),
            UiTransferStage::Encrypting => "Encrypting".to_owned(),
            UiTransferStage::Transferring => format!("{dir_label} {pct:.0}%"),
            UiTransferStage::Complete => "Complete".to_owned(),
            UiTransferStage::Error => "Failed".to_owned(),
            UiTransferStage::Cancelled => "Cancelled".to_owned(),
        };
        let is_active = matches!(
            t.stage,
            UiTransferStage::Queued | UiTransferStage::Encrypting | UiTransferStage::Transferring
        );
        let dot_color = match t.stage {
            UiTransferStage::Complete => p.accent,
            UiTransferStage::Error => p.danger,
            UiTransferStage::Cancelled => p.fog,
            _ => p.accent,
        };

        let mut item_col = column![
            row![
                icons::icon(dir_icon, 13.0, dot_color),
                theme::ui_text(&t.name, 12.0)
                    .color(p.text)
                    .width(Length::Fill),
                theme::status_dot(dot_color, status_label),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            progress_bar(0.0..=100.0, pct)
                .height(5)
                .style(theme::transfer_progress_style),
        ]
        .width(Length::Fill)
        .spacing(6);

        if is_active {
            item_col = item_col.push(row![
                horizontal_space(),
                button(theme::ui_text("Cancel", 11.0))
                    .padding([3, 8])
                    .style(theme::outline_button)
                    .on_press(Message::CancelTransfer(t.transfer_id)),
            ]);
        } else if let Some(err) = &t.error {
            item_col = item_col.push(theme::ui_text(err, 11.0).color(p.danger));
        }

        list = list.push(container(item_col).width(Length::Fill).padding([10, 4]));
    }

    Some(
        container(
            column![
                header,
                theme::hairline_divider(),
                scrollable(list).height(Length::Shrink),
            ]
            .width(Length::Fill)
            .spacing(8),
        )
        .width(340)
        .max_height(300)
        .padding(12)
        .style(theme::floating_card_style)
        .into(),
    )
}
