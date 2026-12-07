//! Storage providers screen styled with active theme tokens.

use aether_domain::ProviderKind;
use iced::widget::{
    button, checkbox, column, container, horizontal_space, pick_list, row, scrollable, text_input,
};
use iced::{Alignment, Element, Length};

use crate::bridge::UiOAuthKind;
use crate::icons::{self, Icon};
use crate::state::{AppState, Message};
use crate::theme;

pub(crate) fn provider_family_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Local => "Local folder",
        ProviderKind::S3 => "S3 bucket",
        ProviderKind::R2 => "Cloudflare R2",
        ProviderKind::B2 => "Backblaze B2",
        ProviderKind::Gdrive => "Google Drive",
        ProviderKind::Dropbox => "Dropbox",
        ProviderKind::Azure => "Azure Blob",
        ProviderKind::Peer => "Desktop peer",
    }
}

pub(crate) fn provider_icon(kind: ProviderKind) -> Icon {
    match kind {
        ProviderKind::Local | ProviderKind::Peer => Icon::HardDrive,
        _ => Icon::Cloud,
    }
}

/// Render linked providers and onboarding actions.
pub fn view<'a>(state: &'a AppState) -> Element<'a, Message> {
    let p = theme::palette();

    let header = row![
        theme::ui_semibold("Providers", 22.0).color(p.text),
        horizontal_space(),
        button(
            row![
                icons::icon(Icon::Refresh, 13.0, p.text),
                theme::ui_text("Check health", 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 12])
        .style(theme::outline_button)
        .on_press(Message::CheckProvidersHealth),
        button(
            row![
                icons::icon(Icon::HardDrive, 13.0, p.text),
                theme::ui_text("Add folder", 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 12])
        .style(theme::outline_button)
        .on_press(Message::OpenAddLocalProvider),
        button(
            row![
                icons::icon(Icon::Cloud, 13.0, p.text),
                theme::ui_text("Add cloud bucket", 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 12])
        .style(theme::outline_button)
        .on_press(Message::OpenAddS3Provider),
        button(
            row![
                icons::icon(Icon::Plus, 13.0, p.primary_btn_fg),
                theme::ui_medium("Google Drive", 12.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 14])
        .style(theme::primary_button)
        .on_press(Message::OpenOAuthModal(UiOAuthKind::GoogleDrive)),
        button(theme::ui_text("Dropbox", 12.0))
            .padding([7, 12])
            .style(theme::outline_button)
            .on_press(Message::OpenOAuthModal(UiOAuthKind::Dropbox)),
    ]
    .width(Length::Fill)
    .spacing(8)
    .align_y(Alignment::Center);

    let body: Element<'a, Message> = if state.providers.is_empty() {
        container(
            column![
                container(icons::icon(Icon::Cloud, 22.0, p.accent_text))
                    .width(52)
                    .height(52)
                    .align_x(iced::alignment::Horizontal::Center)
                    .align_y(iced::alignment::Vertical::Center)
                    .style(theme::icon_badge_style(p.accent)),
                theme::ui_text(
                    "No storage providers connected yet. Add a local folder, cloud bucket, Google Drive, or Dropbox to store encrypted files.",
                    13.0,
                )
                .color(p.fog),
                row![
                    button(theme::ui_text("Add folder", 12.0))
                        .padding([8, 14])
                        .style(theme::outline_button)
                        .on_press(Message::OpenAddLocalProvider),
                    button(theme::ui_text("Connect Google Drive", 12.0))
                        .padding([8, 14])
                        .style(theme::primary_button)
                        .on_press(Message::OpenOAuthModal(UiOAuthKind::GoogleDrive)),
                ]
                .spacing(8),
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
        let mut table = column![].width(Length::Fill);
        for (idx, prov) in state.providers.iter().enumerate() {
            if idx > 0 {
                table = table.push(theme::hairline_divider());
            }
            let (dot_color, status_word) = match prov.status.as_str() {
                "healthy" => (p.accent, "Healthy"),
                "unhealthy" => (p.danger, "Offline"),
                _ => (p.fog, "Unchecked"),
            };

            let mut detail_row = row![
                theme::ui_text(provider_family_label(prov.kind), 12.0).color(p.fog),
                theme::status_dot(dot_color, status_word),
            ]
            .spacing(14)
            .align_y(Alignment::Center);

            if let Some(ms) = prov.latency_ms {
                detail_row = detail_row.push(theme::ui_text(format!("{ms} ms"), 12.0).color(p.fog));
            }

            table = table.push(
                container(
                    row![
                        container(icons::icon(
                            provider_icon(prov.kind),
                            16.0,
                            p.accent_text,
                        ))
                        .width(36)
                        .height(36)
                        .align_x(iced::alignment::Horizontal::Center)
                        .align_y(iced::alignment::Vertical::Center)
                        .style(theme::icon_badge_style(p.accent)),
                        column![
                            theme::ui_semibold(&prov.display_name, 14.0).color(p.text),
                            detail_row,
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                        button(theme::ui_text("Unlink", 12.0))
                            .padding([6, 12])
                            .style(theme::outline_button)
                            .on_press(Message::UnlinkProvider(prov.id)),
                    ]
                    .width(Length::Fill)
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([14, 16]),
            );
        }

        container(table)
            .width(Length::Fill)
            .style(theme::card_style)
            .into()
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

/// Modal for linking a local or NAS folder provider.
pub fn add_local_modal<'a>(display_name: &'a str, root_dir: &'a str) -> Element<'a, Message> {
    let p = theme::palette();
    container(
        column![
            theme::ui_semibold("Add local folder", 18.0).color(p.text),
            theme::ui_text("Name", 12.0).color(p.fog),
            text_input("Local folder", display_name)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .on_input(Message::LocalProvNameChanged)
                .padding(8)
                .style(theme::input_style),
            theme::ui_text("Folder path", 12.0).color(p.fog),
            row![
                text_input("Choose folder...", root_dir)
                    .font(theme::body_font())
                    .size(theme::scaled(13.0))
                    .on_input(Message::LocalProvDirChanged)
                    .padding(8)
                    .style(theme::input_style),
                button(theme::ui_text("Browse", 12.0))
                    .padding([8, 12])
                    .style(theme::outline_button)
                    .on_press(Message::PickLocalProviderDir),
            ]
            .spacing(8),
            row![
                horizontal_space(),
                button(theme::ui_text("Cancel", 13.0))
                    .padding([8, 14])
                    .style(theme::outline_button)
                    .on_press(Message::CloseModal),
                button(theme::ui_text("Add folder", 13.0))
                    .padding([8, 14])
                    .style(theme::primary_button)
                    .on_press(Message::SubmitAddLocalProvider),
            ]
            .spacing(8),
        ]
        .spacing(10),
    )
    .width(440)
    .padding(22)
    .style(theme::floating_card_style)
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct S3Flavor(ProviderKind);

impl std::fmt::Display for S3Flavor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self.0 {
            ProviderKind::S3 => "Amazon S3 or MinIO",
            ProviderKind::R2 => "Cloudflare R2",
            ProviderKind::B2 => "Backblaze B2",
            _ => "S3-compatible",
        };
        f.write_str(label)
    }
}

/// Modal for linking an S3-compatible bucket provider.
#[allow(clippy::too_many_arguments)]
pub fn add_s3_modal<'a>(
    display_name: &'a str,
    kind: ProviderKind,
    endpoint_url: &'a str,
    region: &'a str,
    bucket: &'a str,
    access_key: &'a str,
    secret_key: &'a str,
    allow_http: bool,
) -> Element<'a, Message> {
    let p = theme::palette();
    let flavors = vec![
        S3Flavor(ProviderKind::S3),
        S3Flavor(ProviderKind::R2),
        S3Flavor(ProviderKind::B2),
    ];
    container(
        column![
            theme::ui_semibold("Add cloud bucket", 18.0).color(p.text),
            row![
                column![
                    theme::ui_text("Name", 12.0).color(p.fog),
                    text_input("Cloud bucket", display_name)
                        .font(theme::body_font())
                        .size(theme::scaled(13.0))
                        .on_input(Message::S3NameChanged)
                        .padding(8)
                        .style(theme::input_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
                column![
                    theme::ui_text("Service", 12.0).color(p.fog),
                    pick_list(flavors, Some(S3Flavor(kind)), |f| Message::S3KindChanged(f.0))
                        .width(Length::Fill)
                        .font(theme::body_font())
                        .text_size(theme::scaled(13.0))
                        .style(theme::pick_list_style)
                        .menu_style(theme::pick_list_menu_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
            ]
            .spacing(10),
            theme::ui_text("Endpoint address (optional for Amazon S3)", 12.0).color(p.fog),
            text_input("https://...", endpoint_url)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .on_input(Message::S3EndpointChanged)
                .padding(8)
                .style(theme::input_style),
            row![
                column![
                    theme::ui_text("Region", 12.0).color(p.fog),
                    text_input("us-east-1", region)
                        .font(theme::body_font())
                        .size(theme::scaled(13.0))
                        .on_input(Message::S3RegionChanged)
                        .padding(8)
                        .style(theme::input_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
                column![
                    theme::ui_text("Bucket", 12.0).color(p.fog),
                    text_input("bucket-name", bucket)
                        .font(theme::body_font())
                        .size(theme::scaled(13.0))
                        .on_input(Message::S3BucketChanged)
                        .padding(8)
                        .style(theme::input_style),
                ]
                .width(Length::FillPortion(1))
                .spacing(4),
            ]
            .spacing(10),
            theme::ui_text("Access key ID", 12.0).color(p.fog),
            text_input("Access key", access_key)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .on_input(Message::S3AccessKeyChanged)
                .padding(8)
                .style(theme::input_style),
            theme::ui_text("Secret access key", 12.0).color(p.fog),
            text_input("Secret key", secret_key)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .secure(true)
                .on_input(Message::S3SecretKeyChanged)
                .padding(8)
                .style(theme::input_style),
            checkbox("Allow local HTTP endpoint", allow_http)
                .font(theme::body_font())
                .text_size(theme::scaled(13.0))
                .on_toggle(Message::S3AllowHttpToggled)
                .style(theme::checkbox_style),
            row![
                horizontal_space(),
                button(theme::ui_text("Cancel", 13.0))
                    .padding([8, 14])
                    .style(theme::outline_button)
                    .on_press(Message::CloseModal),
                button(theme::ui_text("Add bucket", 13.0))
                    .padding([8, 14])
                    .style(theme::primary_button)
                    .on_press(Message::SubmitAddS3Provider),
            ]
            .spacing(8),
        ]
        .spacing(8),
    )
    .width(480)
    .padding(22)
    .style(theme::floating_card_style)
    .into()
}

/// Modal for connecting Google Drive or Dropbox in the user's browser.
pub fn oauth_modal<'a>(
    provider: UiOAuthKind,
    client_id: &'a str,
    client_secret: &'a str,
) -> Element<'a, Message> {
    let p = theme::palette();
    let label = match provider {
        UiOAuthKind::GoogleDrive => "Connect Google Drive",
        UiOAuthKind::Dropbox => "Connect Dropbox",
    };
    container(
        column![
            theme::ui_semibold(label, 18.0).color(p.text),
            theme::ui_text(
                "Sign in using your browser to connect this cloud account.",
                12.0,
            )
            .color(p.fog),
            theme::ui_text("Client ID", 12.0).color(p.fog),
            text_input("Client ID", client_id)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .on_input(Message::OAuthClientIdChanged)
                .padding(8)
                .style(theme::input_style),
            theme::ui_text("Client secret (if required by provider)", 12.0).color(p.fog),
            text_input("Optional secret", client_secret)
                .font(theme::body_font())
                .size(theme::scaled(13.0))
                .secure(true)
                .on_input(Message::OAuthClientSecretChanged)
                .on_submit(Message::SubmitOAuthStart)
                .padding(8)
                .style(theme::input_style),
            row![
                horizontal_space(),
                button(theme::ui_text("Cancel", 13.0))
                    .padding([8, 14])
                    .style(theme::outline_button)
                    .on_press(Message::CloseModal),
                button(theme::ui_text("Sign in with browser", 13.0))
                    .padding([8, 14])
                    .style(theme::primary_button)
                    .on_press(Message::SubmitOAuthStart),
            ]
            .spacing(8),
        ]
        .spacing(10),
    )
    .width(440)
    .padding(22)
    .style(theme::floating_card_style)
    .into()
}
