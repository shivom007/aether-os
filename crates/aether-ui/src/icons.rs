//! Crisp Lucide-style stroke icons & Cloudy emerald/document vector illustrations.

use iced::widget::svg;
use iced::{Color, Element, Length};

use crate::theme;

/// Semantic stroke icon set for Aether-OS desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Home / Dashboard.
    Home,
    /// Multi-cloud or single-cloud vault shield.
    Vault,
    /// Locked padlock.
    Lock,
    /// Unlocked padlock.
    Unlock,
    /// Directory folder.
    Folder,
    /// Generic file.
    File,
    /// Video media file.
    Video,
    /// Audio media file.
    Audio,
    /// Image media file.
    Image,
    /// Cloud storage provider.
    Cloud,
    /// Local folder / drive storage.
    HardDrive,
    /// Background activity pulse.
    Activity,
    /// Settings gear.
    Settings,
    /// Upload arrow.
    Upload,
    /// Download arrow.
    Download,
    /// Play triangle.
    Play,
    /// Pause bars.
    Pause,
    /// Horizontal ellipsis menu.
    More,
    /// Vertical ellipsis menu.
    MoreVertical,
    /// Plus sign.
    Plus,
    /// Copy to clipboard.
    Copy,
    /// Delete trash bin.
    Trash,
    /// Check / verified status.
    Check,
    /// Dismiss × icon.
    Close,
    /// Magnifying glass search icon.
    Search,
    /// Refresh / probe health arrows.
    Refresh,
    /// Info / details circle.
    Info,
    /// Left arrow back navigation.
    Back,
    /// Mounted drive icon.
    Drive,
    /// Encryption shield.
    Shield,
    /// 4-square grid view toggle.
    Grid,
    /// Horizontal rows list view toggle.
    List,
}

const fn svg_markup(kind: Icon) -> &'static [u8] {
    match kind {
        Icon::Home => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8"/><path d="M3 10a2 2 0 0 1 .709-1.528l7-5.999a2 2 0 0 1 2.582 0l7 5.999A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"##,
        Icon::Vault => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><circle cx="12" cy="12" r="3"/><path d="M12 9V3"/><path d="M15 12h6"/><path d="M12 15v6"/><path d="M9 12H3"/></svg>"##,
        Icon::Lock => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/></svg>"##,
        Icon::Unlock => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 9.9-1"/></svg>"##,
        Icon::Folder => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/></svg>"##,
        Icon::File => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/></svg>"##,
        Icon::Video => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="m16 13 5.223 3.482a.5.5 0 0 0 .777-.416V7.87a.5.5 0 0 0-.752-.432L16 10.5"/><rect x="2" y="6" width="14" height="12" rx="2"/></svg>"##,
        Icon::Audio => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>"##,
        Icon::Image => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2" ry="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21"/></svg>"##,
        Icon::Cloud => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"/></svg>"##,
        Icon::HardDrive => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><line x1="22" x2="2" y1="12" y2="12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/><line x1="6" x2="6.01" y1="16" y2="16"/><line x1="10" x2="10.01" y1="16" y2="16"/></svg>"##,
        Icon::Activity => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/></svg>"##,
        Icon::Settings => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/></svg>"##,
        Icon::Upload => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" x2="12" y1="3" y2="15"/></svg>"##,
        Icon::Download => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/></svg>"##,
        Icon::Play => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><polygon points="6 3 20 12 6 21 6 3"/></svg>"##,
        Icon::Pause => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect x="14" y="4" width="4" height="16" rx="1"/><rect x="6" y="4" width="4" height="16" rx="1"/></svg>"##,
        Icon::More => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/></svg>"##,
        Icon::MoreVertical => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="5" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="12" cy="19" r="1"/></svg>"##,
        Icon::Plus => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="M12 5v14"/></svg>"##,
        Icon::Copy => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>"##,
        Icon::Trash => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>"##,
        Icon::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5"/></svg>"##,
        Icon::Close => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>"##,
        Icon::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/></svg>"##,
        Icon::Refresh => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/></svg>"##,
        Icon::Info => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></svg>"##,
        Icon::Back => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="m12 19-7-7 7-7"/><path d="M19 12H5"/></svg>"##,
        Icon::Drive => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M22 12H2"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/></svg>"##,
        Icon::Shield => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/></svg>"##,
        Icon::Grid => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect width="7" height="7" x="3" y="3" rx="1"/><rect width="7" height="7" x="14" y="3" rx="1"/><rect width="7" height="7" x="14" y="14" rx="1"/><rect width="7" height="7" x="3" y="14" rx="1"/></svg>"##,
        Icon::List => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><line x1="8" x2="21" y1="6" y2="6"/><line x1="8" x2="21" y1="12" y2="12"/><line x1="8" x2="21" y1="18" y2="18"/><line x1="3" x2="3.01" y1="6" y2="6"/><line x1="3" x2="3.01" y1="12" y2="12"/><line x1="3" x2="3.01" y1="18" y2="18"/></svg>"##,
    }
}

/// Render a monochrome stroke vector icon at `size`×`size` tinted to `color`.
pub fn icon<'a, M: 'a>(kind: Icon, size: f32, color: Color) -> Element<'a, M> {
    svg(svg::Handle::from_memory(svg_markup(kind)))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

/// Vibrant accent-tinted cloud logo shown in the top-left of the navigation rail.
pub fn brand_cloud<'a, M: 'a>(size: f32) -> Element<'a, M> {
    let p = theme::palette();
    let svg_str = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 24"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="{}"/><stop offset="100%" stop-color="{}"/></linearGradient></defs><path fill="url(#g)" d="M24.8 9.7A7.4 7.4 0 0 0 10.6 7.5 5.8 5.8 0 0 0 6.5 18.8H24.2A4.6 4.6 0 0 0 24.8 9.7Z"/></svg>"##,
        p.accent_light_hex, p.accent_dark_hex
    );
    svg(svg::Handle::from_memory(svg_str.into_bytes()))
        .width(Length::Fixed(size * 1.33))
        .height(Length::Fixed(size))
        .into()
}

/// Lush accent-gradient folder illustration (or locked vault folder) for preview wells.
pub fn folder_hero<'a, M: 'a>(size: f32, unlocked: bool) -> Element<'a, M> {
    let p = theme::palette();
    let svg_str = if unlocked {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 52"><defs><linearGradient id="fg" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="{}"/><stop offset="100%" stop-color="{}"/></linearGradient></defs><path fill="{}" d="M6 10a5 5 0 0 1 5-5h13.5c1.6 0 3.1.7 4 2l2.3 3H53a5 5 0 0 1 5 5v4H6V10Z"/><rect x="4" y="14" width="56" height="33" rx="6" fill="url(#fg)"/></svg>"##,
            p.accent_light_hex, p.accent_dark_hex, p.accent_hex
        )
    } else {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 52"><defs><linearGradient id="lg" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="{}"/><stop offset="100%" stop-color="{}"/></linearGradient></defs><path fill="{}" d="M6 10a5 5 0 0 1 5-5h13.5c1.6 0 3.1.7 4 2l2.3 3H53a5 5 0 0 1 5 5v4H6V10Z"/><rect x="4" y="14" width="56" height="33" rx="6" fill="url(#lg)"/><rect x="24" y="27" width="16" height="12" rx="3" fill="#FFFFFF" fill-opacity="0.92"/><path d="M27.5 27v-3a4.5 4.5 0 0 1 9 0v3" fill="none" stroke="#FFFFFF" stroke-width="2.4" stroke-linecap="round"/></svg>"##,
            p.accent_hex, p.accent_dark_hex, p.accent_light_hex
        )
    };
    svg(svg::Handle::from_memory(svg_str.into_bytes()))
        .width(Length::Fixed(size * 1.23))
        .height(Length::Fixed(size))
        .into()
}

/// Compact filled accent folder badge for card footers & Quick Access rail rows.
pub fn folder_mini<'a, M: 'a>(size: f32, unlocked: bool) -> Element<'a, M> {
    let p = theme::palette();
    let svg_str = if unlocked {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 16"><path fill="{}" d="M2 2.5A2 2 0 0 1 4 .5h4.2l1.6 2H16a2 2 0 0 1 2 2v8.5a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V2.5Z"/></svg>"##,
            p.accent_hex
        )
    } else {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 16"><path fill="{}" d="M2 2.5A2 2 0 0 1 4 .5h4.2l1.6 2H16a2 2 0 0 1 2 2v8.5a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V2.5Z"/><rect x="7" y="7" width="6" height="5" rx="1.2" fill="{}"/></svg>"##,
            p.accent_light_hex, p.accent_dark_hex
        )
    };
    svg(svg::Handle::from_memory(svg_str.into_bytes()))
        .width(Length::Fixed(size * 1.25))
        .height(Length::Fixed(size))
        .into()
}

/// Crisp document card thumbnail graphic when no raster preview exists.
pub fn file_type_doc<'a, M: 'a>(mime: &str, name: &str, height: f32) -> Element<'a, M> {
    let lower_mime = mime.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();

    const PDF_DOC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 88 96"><rect x="6" y="4" width="76" height="88" rx="6" fill="#FFFFFF" stroke="#E2E8F0" stroke-width="2"/><rect x="16" y="18" width="38" height="6" rx="3" fill="#CBD5E1"/><rect x="16" y="30" width="56" height="4" rx="2" fill="#E2E8F0"/><rect x="16" y="39" width="52" height="4" rx="2" fill="#E2E8F0"/><rect x="16" y="48" width="44" height="4" rx="2" fill="#E2E8F0"/><rect x="16" y="64" width="34" height="16" rx="4" fill="#EF4444"/></svg>"##;
    const VIDEO_DOC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 88 96"><rect x="6" y="4" width="76" height="88" rx="6" fill="#FFFFFF" stroke="#E2E8F0" stroke-width="2"/><rect x="14" y="14" width="60" height="44" rx="5" fill="#DCFCE7"/><polygon points="39,28 55,36 39,44" fill="#16A34A"/><rect x="16" y="66" width="50" height="5" rx="2.5" fill="#CBD5E1"/><rect x="16" y="76" width="32" height="4" rx="2" fill="#E2E8F0"/></svg>"##;
    const AUDIO_DOC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 88 96"><rect x="6" y="4" width="76" height="88" rx="6" fill="#FFFFFF" stroke="#E2E8F0" stroke-width="2"/><rect x="20" y="34" width="6" height="22" rx="3" fill="#22C55E"/><rect x="31" y="24" width="6" height="36" rx="3" fill="#4ADE80"/><rect x="42" y="18" width="6" height="44" rx="3" fill="#16A34A"/><rect x="53" y="28" width="6" height="30" rx="3" fill="#4ADE80"/><rect x="64" y="36" width="6" height="18" rx="3" fill="#22C55E"/><rect x="20" y="72" width="48" height="4" rx="2" fill="#E2E8F0"/></svg>"##;
    const IMAGE_DOC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 88 96"><rect x="6" y="4" width="76" height="88" rx="6" fill="#FFFFFF" stroke="#E2E8F0" stroke-width="2"/><rect x="14" y="14" width="60" height="48" rx="5" fill="#FEF3C7"/><circle cx="30" cy="29" r="6" fill="#F59E0B"/><path d="M16 56l16-16 12 12 10-8 18 12v6H16Z" fill="#FBBF24"/><rect x="16" y="70" width="46" height="4" rx="2" fill="#E2E8F0"/></svg>"##;
    const GENERIC_DOC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 88 96"><rect x="6" y="4" width="76" height="88" rx="6" fill="#FFFFFF" stroke="#E2E8F0" stroke-width="2"/><rect x="16" y="18" width="34" height="6" rx="3" fill="#22C55E" fill-opacity="0.7"/><rect x="16" y="31" width="56" height="4" rx="2" fill="#E2E8F0"/><rect x="16" y="40" width="50" height="4" rx="2" fill="#E2E8F0"/><rect x="16" y="49" width="54" height="4" rx="2" fill="#E2E8F0"/><rect x="16" y="58" width="36" height="4" rx="2" fill="#E2E8F0"/><rect x="16" y="72" width="24" height="6" rx="3" fill="#CBD5E1"/></svg>"##;

    let bytes = if lower_mime == "application/pdf" || lower_name.ends_with(".pdf") {
        PDF_DOC
    } else if lower_mime.starts_with("video/")
        || [".mp4", ".m4v", ".mov", ".mkv", ".webm"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
    {
        VIDEO_DOC
    } else if lower_mime.starts_with("audio/")
        || [".mp3", ".wav", ".flac", ".ogg", ".m4a"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
    {
        AUDIO_DOC
    } else if lower_mime.starts_with("image/")
        || [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
    {
        IMAGE_DOC
    } else {
        GENERIC_DOC
    };

    svg(svg::Handle::from_memory(bytes))
        .width(Length::Fixed(height * 0.916))
        .height(Length::Fixed(height))
        .into()
}

/// Select an appropriate semantic icon & subtle accent tint for a compact file row.
pub fn file_icon(mime: &str, name: &str) -> (Icon, Color) {
    let p = theme::palette();
    let lower_mime = mime.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    if lower_mime == "application/pdf" || lower_name.ends_with(".pdf") {
        (Icon::File, Color::from_rgb(0.937, 0.267, 0.267))
    } else if lower_mime.starts_with("video/")
        || [".mp4", ".m4v", ".mov", ".mkv", ".webm"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
    {
        (Icon::Video, p.accent_text)
    } else if lower_mime.starts_with("audio/")
        || [".mp3", ".wav", ".flac", ".ogg", ".m4a"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
    {
        (Icon::Audio, p.accent_text)
    } else if lower_mime.starts_with("image/")
        || [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
    {
        (Icon::Image, p.brass)
    } else {
        (Icon::File, p.fog)
    }
}
