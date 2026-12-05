//! Dynamic appearance presets, typography tokens & Iced 0.13 style helpers.

use std::path::Path;
#[cfg(not(test))]
use std::sync::{OnceLock, RwLock};

use iced::overlay::menu;
use iced::widget::{
    button, checkbox, container, pick_list, progress_bar, row, slider, text, text_input, toggler,
};
use iced::{Alignment, Border, Color, Element, Font, Shadow, Theme, Vector};
use serde::{Deserialize, Serialize};

/// Surface & background theme preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeMode {
    /// Crisp pure-white surfaces over soft mist canvas.
    #[default]
    CloudyLight,
    /// Deep charcoal basalt dark mode with high-contrast text.
    BasaltDark,
    /// Cool midnight slate dark mode.
    NordicSlate,
    /// Soft warm paper light mode.
    WarmPaper,
}

impl ThemeMode {
    /// All selectable theme presets in display order.
    pub const ALL: &'static [Self] = &[
        Self::CloudyLight,
        Self::BasaltDark,
        Self::NordicSlate,
        Self::WarmPaper,
    ];
}

impl std::fmt::Display for ThemeMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::CloudyLight => "Cloudy light",
            Self::BasaltDark => "Basalt dark",
            Self::NordicSlate => "Nordic slate",
            Self::WarmPaper => "Warm paper",
        };
        f.write_str(label)
    }
}

/// Brand & interactive accent color preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AccentPreset {
    /// Vibrant emerald green (`#22C55E`).
    #[default]
    Emerald,
    /// Cool sky glacier blue (`#0EA5E9`).
    Glacier,
    /// Crisp violet (`#8B5CF6`).
    Violet,
    /// Warm brass amber (`#F59E0B`).
    Amber,
    /// Coral rose (`#F43F5E`).
    Rose,
}

impl AccentPreset {
    /// All selectable accent colors in display order.
    pub const ALL: &'static [Self] = &[
        Self::Emerald,
        Self::Glacier,
        Self::Violet,
        Self::Amber,
        Self::Rose,
    ];

    /// Primary color used for swatch dots and previews.
    pub const fn swatch_color(self) -> Color {
        match self {
            Self::Emerald => Color::from_rgb(0.133, 0.773, 0.369),
            Self::Glacier => Color::from_rgb(0.055, 0.647, 0.914),
            Self::Violet => Color::from_rgb(0.545, 0.361, 0.965),
            Self::Amber => Color::from_rgb(0.961, 0.620, 0.043),
            Self::Rose => Color::from_rgb(0.957, 0.247, 0.369),
        }
    }
}

impl std::fmt::Display for AccentPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Emerald => "Emerald",
            Self::Glacier => "Glacier",
            Self::Violet => "Violet",
            Self::Amber => "Amber",
            Self::Rose => "Rose",
        };
        f.write_str(label)
    }
}

/// Font family preset across headings, body copy, and controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontFamilyPreset {
    /// Operating system default proportional sans-serif font.
    #[default]
    SystemSans,
    /// Segoe UI proportional sans-serif font.
    SegoeUi,
    /// Classic proportional serif typeface.
    Serif,
    /// Georgia editorial serif typeface.
    Georgia,
    /// Monospace fixed-width typeface.
    Monospace,
    /// Consolas clean technical monospace typeface.
    Consolas,
}

impl FontFamilyPreset {
    /// All selectable font families in display order.
    pub const ALL: &'static [Self] = &[
        Self::SystemSans,
        Self::SegoeUi,
        Self::Serif,
        Self::Georgia,
        Self::Monospace,
        Self::Consolas,
    ];

    const fn family(self) -> iced::font::Family {
        match self {
            Self::SystemSans => iced::font::Family::SansSerif,
            Self::SegoeUi => iced::font::Family::Name("Segoe UI"),
            Self::Serif => iced::font::Family::Serif,
            Self::Georgia => iced::font::Family::Name("Georgia"),
            Self::Monospace => iced::font::Family::Monospace,
            Self::Consolas => iced::font::Family::Name("Consolas"),
        }
    }
}

impl std::fmt::Display for FontFamilyPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::SystemSans => "System sans",
            Self::SegoeUi => "Segoe UI",
            Self::Serif => "Serif",
            Self::Georgia => "Georgia",
            Self::Monospace => "Monospace",
            Self::Consolas => "Consolas",
        };
        f.write_str(label)
    }
}

/// Font slant / style preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontStylePreset {
    /// Upright standard letterforms.
    #[default]
    Normal,
    /// Italicized letterforms.
    Italic,
}

impl FontStylePreset {
    /// All selectable font styles in display order.
    pub const ALL: &'static [Self] = &[Self::Normal, Self::Italic];

    const fn style(self) -> iced::font::Style {
        match self {
            Self::Normal => iced::font::Style::Normal,
            Self::Italic => iced::font::Style::Italic,
        }
    }
}

impl std::fmt::Display for FontStylePreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Normal => "Normal",
            Self::Italic => "Italic",
        };
        f.write_str(label)
    }
}

/// Base font weight preset applied consistently across body, labels, and headings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontWeightPreset {
    /// Lighter body weight (`300`) with proportional step-ups for headings.
    Light,
    /// Standard regular body weight (`400`) with `500` labels and `600` headings.
    #[default]
    Regular,
    /// Medium body weight (`500`) with `600` labels and `700` headings.
    Medium,
    /// Semibold body weight (`600`) with `700` labels and `800` headings.
    Semibold,
    /// Bold body weight (`700`) with `800` labels and `900` headings.
    Bold,
}

impl FontWeightPreset {
    /// All selectable font weights in display order.
    pub const ALL: &'static [Self] = &[
        Self::Light,
        Self::Regular,
        Self::Medium,
        Self::Semibold,
        Self::Bold,
    ];

    const fn body_weight(self) -> iced::font::Weight {
        match self {
            Self::Light => iced::font::Weight::Light,
            Self::Regular => iced::font::Weight::Normal,
            Self::Medium => iced::font::Weight::Medium,
            Self::Semibold => iced::font::Weight::Semibold,
            Self::Bold => iced::font::Weight::Bold,
        }
    }

    const fn medium_weight(self) -> iced::font::Weight {
        match self {
            Self::Light => iced::font::Weight::Normal,
            Self::Regular => iced::font::Weight::Medium,
            Self::Medium => iced::font::Weight::Semibold,
            Self::Semibold => iced::font::Weight::Bold,
            Self::Bold => iced::font::Weight::ExtraBold,
        }
    }

    const fn semibold_weight(self) -> iced::font::Weight {
        match self {
            Self::Light => iced::font::Weight::Medium,
            Self::Regular => iced::font::Weight::Semibold,
            Self::Medium => iced::font::Weight::Bold,
            Self::Semibold => iced::font::Weight::ExtraBold,
            Self::Bold => iced::font::Weight::Black,
        }
    }
}

impl std::fmt::Display for FontWeightPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Light => "Light",
            Self::Regular => "Regular",
            Self::Medium => "Medium",
            Self::Semibold => "Semibold",
            Self::Bold => "Bold",
        };
        f.write_str(label)
    }
}

/// Text scale preset across the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontSizePreset {
    /// 90% dense scale.
    Compact,
    /// 100% default scale.
    #[default]
    Default,
    /// 112% relaxed reading scale.
    Comfortable,
    /// 125% large accessibility scale.
    Large,
}

impl FontSizePreset {
    /// All selectable text sizes in display order.
    pub const ALL: &'static [Self] = &[
        Self::Compact,
        Self::Default,
        Self::Comfortable,
        Self::Large,
    ];

    const fn scale(self) -> f32 {
        match self {
            Self::Compact => 0.90,
            Self::Default => 1.00,
            Self::Comfortable => 1.12,
            Self::Large => 1.25,
        }
    }
}

impl std::fmt::Display for FontSizePreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Compact => "Compact (90%)",
            Self::Default => "Default (100%)",
            Self::Comfortable => "Comfortable (112%)",
            Self::Large => "Large (125%)",
        };
        f.write_str(label)
    }
}

/// Corner roundness preset for cards, inputs, and buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CornerPreset {
    /// Crisp architectural corners (`0.35x` radius).
    Sharp,
    /// Standard Cloudy rounded corners (`1.0x` radius).
    #[default]
    Rounded,
    /// Extra-pillowy soft corners (`1.5x` radius).
    Soft,
}

impl CornerPreset {
    /// All selectable corner styles in display order.
    pub const ALL: &'static [Self] = &[Self::Sharp, Self::Rounded, Self::Soft];

    const fn multiplier(self) -> f32 {
        match self {
            Self::Sharp => 0.35,
            Self::Rounded => 1.0,
            Self::Soft => 1.5,
        }
    }
}

impl std::fmt::Display for CornerPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Sharp => "Sharp",
            Self::Rounded => "Rounded",
            Self::Soft => "Soft",
        };
        f.write_str(label)
    }
}

const fn default_true() -> bool {
    true
}

/// Persistent user customization for theme, accent, typography, corners, and tray behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    /// Surface & canvas theme preset.
    pub theme: ThemeMode,
    /// Primary accent color preset.
    pub accent: AccentPreset,
    /// Font family across UI copy.
    pub font_family: FontFamilyPreset,
    /// Font style (normal or italic).
    pub font_style: FontStylePreset,
    /// Font weight scale.
    pub font_weight: FontWeightPreset,
    /// Global text size multiplier.
    pub font_size: FontSizePreset,
    /// Corner radius preset.
    pub corners: CornerPreset,
    /// Minimize to the system tray instead of exiting when clicking the window close button.
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::default(),
            accent: AccentPreset::default(),
            font_family: FontFamilyPreset::default(),
            font_style: FontStylePreset::default(),
            font_weight: FontWeightPreset::default(),
            font_size: FontSizePreset::default(),
            corners: CornerPreset::default(),
            minimize_to_tray: true,
        }
    }
}

impl AppearanceSettings {
    /// Load saved appearance preferences from `path`, falling back to [`Default`] if absent or invalid.
    pub fn load_from_path(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Persist appearance preferences to `path`, ignoring non-fatal filesystem errors.
    pub fn save_to_path(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

/// Resolved runtime color & geometry tokens derived from [`AppearanceSettings`].
#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    /// Whether the active surface theme is dark.
    pub is_dark: bool,
    /// Window viewport background.
    pub canvas: Color,
    /// Primary card, rail, top bar & modal surface.
    pub surface: Color,
    /// Preview well, input & secondary button hover surface.
    pub surface_well: Color,
    /// Pressed/hovered surface tint.
    pub surface_hover: Color,
    /// Primary foreground text.
    pub text: Color,
    /// Muted secondary metadata text.
    pub fog: Color,
    /// Hairline border.
    pub border: Color,
    /// Hover/focus hairline border.
    pub border_strong: Color,
    /// Interior row divider.
    pub divider: Color,
    /// Vibrant accent hue.
    pub accent: Color,
    /// Deeper saturated accent shade.
    pub accent_dark: Color,
    /// Readable accent text & icon tint tuned for the current surface polarity.
    pub accent_text: Color,
    /// Soft accent fill wash for active pills & Storage card.
    pub accent_soft: Color,
    /// Subtle accent border for active pills & outlined accent controls.
    pub accent_border: Color,
    /// Light gradient stop hex for accent SVG artwork.
    pub accent_light_hex: &'static str,
    /// Base accent hex for SVG artwork.
    pub accent_hex: &'static str,
    /// Dark accent hex for SVG artwork.
    pub accent_dark_hex: &'static str,
    /// Primary CTA background.
    pub primary_btn_bg: Color,
    /// Primary CTA hover background.
    pub primary_btn_hover: Color,
    /// Primary CTA pressed background.
    pub primary_btn_pressed: Color,
    /// Primary CTA foreground text & icon color.
    pub primary_btn_fg: Color,
    /// Warm amber accent for open-vault & active lock states.
    pub brass: Color,
    /// Warm brass button background.
    pub brass_soft: Color,
    /// Warm brass hover background.
    pub brass_hover: Color,
    /// Warm brass pressed background.
    pub brass_pressed: Color,
    /// Danger red reserved strictly for Delete & failure states.
    pub danger: Color,
    /// Deep theater backdrop for media playback.
    pub cinema: Color,
    /// Progress bar track fill.
    pub progress_track: Color,
    /// Shadow opacity multiplier.
    pub shadow_alpha: f32,
}

impl UiPalette {
    /// Compute the full resolved token palette for `settings`.
    pub fn from_appearance(settings: AppearanceSettings) -> Self {
        let (is_dark, canvas, surface, surface_well, surface_hover, text, fog, border, border_strong, divider, progress_track) =
            match settings.theme {
                ThemeMode::CloudyLight => (
                    false,
                    Color::from_rgb(0.961, 0.965, 0.973),
                    Color::from_rgb(1.0, 1.0, 1.0),
                    Color::from_rgb(0.953, 0.957, 0.965),
                    Color::from_rgb(0.918, 0.929, 0.949),
                    Color::from_rgb(0.078, 0.086, 0.098),
                    Color::from_rgb(0.431, 0.459, 0.510),
                    Color::from_rgb(0.902, 0.910, 0.925),
                    Color::from_rgb(0.816, 0.835, 0.867),
                    Color::from_rgb(0.933, 0.941, 0.953),
                    Color::from_rgb(0.875, 0.902, 0.918),
                ),
                ThemeMode::WarmPaper => (
                    false,
                    Color::from_rgb(0.973, 0.961, 0.941),
                    Color::from_rgb(1.0, 0.992, 0.976),
                    Color::from_rgb(0.949, 0.925, 0.890),
                    Color::from_rgb(0.910, 0.875, 0.824),
                    Color::from_rgb(0.122, 0.106, 0.086),
                    Color::from_rgb(0.431, 0.396, 0.357),
                    Color::from_rgb(0.894, 0.859, 0.808),
                    Color::from_rgb(0.812, 0.765, 0.698),
                    Color::from_rgb(0.925, 0.894, 0.847),
                    Color::from_rgb(0.878, 0.843, 0.796),
                ),
                ThemeMode::BasaltDark => (
                    true,
                    Color::from_rgb(0.051, 0.067, 0.090),
                    Color::from_rgb(0.086, 0.106, 0.133),
                    Color::from_rgb(0.122, 0.149, 0.188),
                    Color::from_rgb(0.153, 0.192, 0.247),
                    Color::from_rgb(0.941, 0.957, 0.973),
                    Color::from_rgb(0.545, 0.580, 0.620),
                    Color::from_rgb(0.169, 0.204, 0.251),
                    Color::from_rgb(0.239, 0.286, 0.345),
                    Color::from_rgb(0.129, 0.157, 0.200),
                    Color::from_rgb(0.180, 0.220, 0.275),
                ),
                ThemeMode::NordicSlate => (
                    true,
                    Color::from_rgb(0.067, 0.094, 0.153),
                    Color::from_rgb(0.118, 0.161, 0.231),
                    Color::from_rgb(0.153, 0.208, 0.286),
                    Color::from_rgb(0.200, 0.255, 0.333),
                    Color::from_rgb(0.945, 0.961, 0.976),
                    Color::from_rgb(0.580, 0.639, 0.722),
                    Color::from_rgb(0.200, 0.255, 0.333),
                    Color::from_rgb(0.278, 0.333, 0.412),
                    Color::from_rgb(0.161, 0.208, 0.282),
                    Color::from_rgb(0.215, 0.275, 0.360),
                ),
            };

        let (
            accent,
            accent_dark,
            accent_light,
            accent_soft_light,
            accent_border_light,
            accent_light_hex,
            accent_hex,
            accent_dark_hex,
        ) = match settings.accent {
            AccentPreset::Emerald => (
                Color::from_rgb(0.133, 0.773, 0.369),
                Color::from_rgb(0.086, 0.639, 0.290),
                Color::from_rgb(0.290, 0.871, 0.502),
                Color::from_rgb(0.925, 0.992, 0.953),
                Color::from_rgb(0.733, 0.969, 0.816),
                "#4ADE80",
                "#22C55E",
                "#16A34A",
            ),
            AccentPreset::Glacier => (
                Color::from_rgb(0.055, 0.647, 0.914),
                Color::from_rgb(0.008, 0.518, 0.780),
                Color::from_rgb(0.220, 0.741, 0.973),
                Color::from_rgb(0.941, 0.976, 1.000),
                Color::from_rgb(0.729, 0.902, 0.992),
                "#38BDF8",
                "#0EA5E9",
                "#0284C7",
            ),
            AccentPreset::Violet => (
                Color::from_rgb(0.545, 0.361, 0.965),
                Color::from_rgb(0.486, 0.227, 0.929),
                Color::from_rgb(0.655, 0.545, 0.980),
                Color::from_rgb(0.961, 0.953, 1.000),
                Color::from_rgb(0.867, 0.839, 0.996),
                "#A78BFA",
                "#8B5CF6",
                "#7C3AED",
            ),
            AccentPreset::Amber => (
                Color::from_rgb(0.961, 0.620, 0.043),
                Color::from_rgb(0.851, 0.467, 0.024),
                Color::from_rgb(0.984, 0.749, 0.141),
                Color::from_rgb(1.000, 0.984, 0.922),
                Color::from_rgb(0.992, 0.902, 0.541),
                "#FBBF24",
                "#F59E0B",
                "#D97706",
            ),
            AccentPreset::Rose => (
                Color::from_rgb(0.957, 0.247, 0.369),
                Color::from_rgb(0.882, 0.114, 0.282),
                Color::from_rgb(0.984, 0.443, 0.522),
                Color::from_rgb(1.000, 0.945, 0.949),
                Color::from_rgb(0.996, 0.804, 0.827),
                "#FB7185",
                "#F43F5E",
                "#E11D48",
            ),
        };

        let (accent_text, accent_soft, accent_border) = if is_dark {
            (
                accent_light,
                Color::from_rgba(accent.r, accent.g, accent.b, 0.16),
                Color::from_rgba(accent.r, accent.g, accent.b, 0.38),
            )
        } else {
            (accent_dark, accent_soft_light, accent_border_light)
        };

        let (primary_btn_bg, primary_btn_hover, primary_btn_pressed, primary_btn_fg) = if is_dark {
            (
                accent_dark,
                accent,
                Color::from_rgb(
                    (accent_dark.r * 0.85).clamp(0.0, 1.0),
                    (accent_dark.g * 0.85).clamp(0.0, 1.0),
                    (accent_dark.b * 0.85).clamp(0.0, 1.0),
                ),
                Color::WHITE,
            )
        } else {
            (
                Color::from_rgb(0.078, 0.086, 0.098),
                Color::from_rgb(0.165, 0.180, 0.204),
                Color::from_rgb(0.04, 0.05, 0.06),
                Color::WHITE,
            )
        };

        let (brass, brass_soft, brass_hover, brass_pressed) = if is_dark {
            (
                Color::from_rgb(0.984, 0.749, 0.141),
                Color::from_rgba(0.961, 0.620, 0.043, 0.16),
                Color::from_rgba(0.961, 0.620, 0.043, 0.26),
                Color::from_rgba(0.961, 0.620, 0.043, 0.34),
            )
        } else {
            (
                Color::from_rgb(0.851, 0.467, 0.024),
                Color::from_rgb(0.998, 0.973, 0.925),
                Color::from_rgb(0.996, 0.953, 0.878),
                Color::from_rgb(0.992, 0.902, 0.745),
            )
        };

        let danger = if is_dark {
            Color::from_rgb(0.937, 0.267, 0.267)
        } else {
            Color::from_rgb(0.863, 0.149, 0.149)
        };

        Self {
            is_dark,
            canvas,
            surface,
            surface_well,
            surface_hover,
            text,
            fog,
            border,
            border_strong,
            divider,
            accent,
            accent_dark,
            accent_text,
            accent_soft,
            accent_border,
            accent_light_hex,
            accent_hex,
            accent_dark_hex,
            primary_btn_bg,
            primary_btn_hover,
            primary_btn_pressed,
            primary_btn_fg,
            brass,
            brass_soft,
            brass_hover,
            brass_pressed,
            danger,
            cinema: Color::from_rgb(0.055, 0.067, 0.086),
            progress_track,
            shadow_alpha: if is_dark { 0.28 } else { 0.04 },
        }
    }
}

#[cfg(not(test))]
static ACTIVE_APPEARANCE: OnceLock<RwLock<AppearanceSettings>> = OnceLock::new();

#[cfg(not(test))]
fn active_cell() -> &'static RwLock<AppearanceSettings> {
    ACTIVE_APPEARANCE.get_or_init(|| RwLock::new(AppearanceSettings::default()))
}

#[cfg(test)]
std::thread_local! {
    static TEST_ACTIVE_APPEARANCE: std::cell::Cell<AppearanceSettings> =
        std::cell::Cell::new(AppearanceSettings::default());
}

/// Update the active UI appearance snapshot used by style closures and text helpers.
pub fn set_active_appearance(settings: AppearanceSettings) {
    #[cfg(not(test))]
    if let Ok(mut guard) = active_cell().write() {
        *guard = settings;
    }
    #[cfg(test)]
    TEST_ACTIVE_APPEARANCE.with(|cell| cell.set(settings));
}

/// Read the active UI appearance snapshot.
pub fn active_appearance() -> AppearanceSettings {
    #[cfg(not(test))]
    {
        active_cell().read().map(|g| *g).unwrap_or_default()
    }
    #[cfg(test)]
    {
        TEST_ACTIVE_APPEARANCE.with(|cell| cell.get())
    }
}

/// Resolve the active [`UiPalette`] from the current appearance settings.
pub fn palette() -> UiPalette {
    UiPalette::from_appearance(active_appearance())
}

/// Standard body font respecting the active font family, style, and weight preset.
pub fn body_font() -> Font {
    let app = active_appearance();
    Font {
        family: app.font_family.family(),
        weight: app.font_weight.body_weight(),
        style: app.font_style.style(),
        ..Font::DEFAULT
    }
}

/// Medium emphasis font respecting the active font family, style, and weight preset.
pub fn medium_font() -> Font {
    let app = active_appearance();
    Font {
        family: app.font_family.family(),
        weight: app.font_weight.medium_weight(),
        style: app.font_style.style(),
        ..Font::DEFAULT
    }
}

/// Heading / semibold font respecting the active font family, style, and weight preset.
pub fn semibold_font() -> Font {
    let app = active_appearance();
    Font {
        family: app.font_family.family(),
        weight: app.font_weight.semibold_weight(),
        style: app.font_style.style(),
        ..Font::DEFAULT
    }
}

/// Monospace font for file paths, hashes, and vault/file identifiers.
pub fn mono_font() -> Font {
    Font::MONOSPACE
}

/// Scale a base font size in pixels according to the active [`FontSizePreset`].
pub fn scaled(base_px: f32) -> f32 {
    let scale = active_appearance().font_size.scale();
    (base_px * scale).round().max(9.0)
}

/// Scale a base corner radius according to the active [`CornerPreset`].
pub fn radius(base_px: f32) -> f32 {
    let mult = active_appearance().corners.multiplier();
    (base_px * mult).round()
}

/// Create body text using the active font family, style, weight, and size scale.
pub fn ui_text<'a>(content: impl text::IntoFragment<'a>, base_px: f32) -> text::Text<'a> {
    text(content).size(scaled(base_px)).font(body_font())
}

/// Create medium-weight text using the active font family, style, and size scale.
pub fn ui_medium<'a>(content: impl text::IntoFragment<'a>, base_px: f32) -> text::Text<'a> {
    text(content).size(scaled(base_px)).font(medium_font())
}

/// Create semibold heading text using the active font family, style, and size scale.
pub fn ui_semibold<'a>(content: impl text::IntoFragment<'a>, base_px: f32) -> text::Text<'a> {
    text(content).size(scaled(base_px)).font(semibold_font())
}

/// Create monospace text (strictly for paths, hashes, commands, and IDs) respecting text size scaling.
pub fn ui_mono<'a>(content: impl text::IntoFragment<'a>, base_px: f32) -> text::Text<'a> {
    text(content).size(scaled(base_px)).font(mono_font())
}

/// Subtle 1px full-width horizontal divider.
pub fn hairline_divider<'a, M: 'a>() -> Element<'a, M> {
    let p = palette();
    container(text("").size(1))
        .width(iced::Length::Fill)
        .height(1)
        .style(move |_| container::Style {
            background: Some(p.divider.into()),
            ..Default::default()
        })
        .into()
}

/// Render a 6px status dot paired with a sentence-case word (no all-caps badges, no bullets).
pub fn status_dot<'a, M: 'a>(color: Color, label: impl Into<String>) -> Element<'a, M> {
    let p = palette();
    let dot = container(text("").size(1))
        .width(6)
        .height(6)
        .style(move |_| container::Style {
            background: Some(color.into()),
            border: Border {
                radius: 3.0.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    row![dot, ui_text(label.into(), 12.0).color(p.fog)]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
}

/// Soft tinted rounded badge container for empty states & provider icons.
pub fn icon_badge_style(tint: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Color::from_rgba(tint.r, tint.g, tint.b, 0.12).into()),
        border: Border {
            color: Color::from_rgba(tint.r, tint.g, tint.b, 0.28),
            width: 1.0,
            radius: radius(10.0).into(),
        },
        ..Default::default()
    }
}

/// Custom Iced [`Theme`] computed from the active [`AppearanceSettings`].
pub fn app_theme(appearance: &AppearanceSettings) -> Theme {
    let p = UiPalette::from_appearance(*appearance);
    Theme::custom(
        format!("Aether {}", appearance.theme),
        iced::theme::Palette {
            background: p.canvas,
            text: p.text,
            primary: p.accent,
            success: p.accent,
            danger: p.danger,
        },
    )
}

/// Background canvas for the main content viewport.
pub fn canvas_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.canvas.into()),
        text_color: Some(p.text),
        ..Default::default()
    }
}

/// Top search & status bar style.
pub fn top_bar_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: 0.0.into(),
        },
        text_color: Some(p.text),
        ..Default::default()
    }
}

/// Left navigation rail style.
pub fn sidebar_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: 0.0.into(),
        },
        text_color: Some(p.text),
        ..Default::default()
    }
}

/// Accent-tinted Storage summary card in the bottom-left of the sidebar.
pub fn storage_card_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.accent_soft.into()),
        border: Border {
            color: p.accent_border,
            width: 1.0,
            radius: radius(10.0).into(),
        },
        text_color: Some(p.text),
        ..Default::default()
    }
}

/// Elevated card container style.
pub fn card_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: radius(12.0).into(),
        },
        text_color: Some(p.text),
        shadow: Shadow {
            color: Color::from_rgba(0.02, 0.04, 0.08, p.shadow_alpha),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
    }
}

/// Clean outer table container style.
pub fn list_surface_style(_theme: &Theme) -> container::Style {
    card_style(_theme)
}

/// Soft neutral preview well inside folder and file cards.
pub fn preview_well_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface_well.into()),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: radius(8.0).into(),
        },
        text_color: Some(p.text),
        ..Default::default()
    }
}

/// Recessed neutral block for revealed commands or inspector blocks.
pub fn panel_alt_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface_well.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: radius(8.0).into(),
        },
        text_color: Some(p.text),
        ..Default::default()
    }
}

/// Deep dark theater viewport for video/media playback.
pub fn cinema_surface_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.cinema.into()),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: radius(12.0).into(),
        },
        text_color: Some(Color::WHITE),
        ..Default::default()
    }
}

/// 24px bottom performance status bar style.
pub fn status_bar_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: 0.0.into(),
        },
        text_color: Some(p.fog),
        ..Default::default()
    }
}

/// Elevated floating toast card style.
pub fn toast_style(accent: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| {
        let p = palette();
        container::Style {
            background: Some(p.surface.into()),
            border: Border {
                color: Color::from_rgba(accent.r, accent.g, accent.b, 0.50),
                width: 1.0,
                radius: radius(10.0).into(),
            },
            text_color: Some(p.text),
            shadow: Shadow {
                color: Color::from_rgba(0.02, 0.04, 0.08, if p.is_dark { 0.42 } else { 0.12 }),
                offset: Vector::new(0.0, 6.0),
                blur_radius: 18.0,
            },
        }
    }
}

/// Elevated floating modal / transfer dock / details drawer style.
pub fn floating_card_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface.into()),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: radius(12.0).into(),
        },
        text_color: Some(p.text),
        shadow: Shadow {
            color: Color::from_rgba(0.02, 0.04, 0.08, if p.is_dark { 0.50 } else { 0.16 }),
            offset: Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
    }
}

/// Translucent modal overlay backdrop.
pub fn backdrop_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(
            Color::from_rgba(0.04, 0.06, 0.09, if p.is_dark { 0.64 } else { 0.42 }).into(),
        ),
        ..Default::default()
    }
}

/// Inline `"More"` menu panel inside a vault card or file card.
pub fn inline_menu_style(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(p.surface_well.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: radius(8.0).into(),
        },
        text_color: Some(p.text),
        ..Default::default()
    }
}

/// Solid square/circle indicator for the piece map & swatches.
pub fn piece_dot_style(color: Color, dot_radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(color.into()),
        border: Border {
            radius: dot_radius.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Primary solid CTA button (`Create`, `Upload files`, `Lock all vaults`).
pub fn primary_button(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let bg = match status {
        button::Status::Hovered => p.primary_btn_hover,
        button::Status::Pressed => p.primary_btn_pressed,
        button::Status::Disabled => p.surface_hover,
        button::Status::Active => p.primary_btn_bg,
    };
    let fg = match status {
        button::Status::Disabled => p.fog,
        _ => p.primary_btn_fg,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: fg,
        border: Border {
            radius: radius(8.0).into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Secondary action tile / outline button (`Upload or drop`, `Create folder`, etc.).
pub fn outline_button(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let bg = match status {
        button::Status::Hovered => p.surface_well,
        button::Status::Pressed => p.surface_hover,
        _ => p.surface,
    };
    let fg = match status {
        button::Status::Disabled => p.fog,
        _ => p.text,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: fg,
        border: Border {
            color: p.border,
            width: 1.0,
            radius: radius(8.0).into(),
        },
        ..Default::default()
    }
}

/// Accent-outlined `"View more"` button.
pub fn emerald_outline_button(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => p.accent_soft,
        _ => p.surface,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.accent_text,
        border: Border {
            color: p.accent_border,
            width: 1.0,
            radius: radius(7.0).into(),
        },
        ..Default::default()
    }
}

/// Segmented option toggle button (List/Grid view, Font style, Corners).
pub fn segmented_toggle_button(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let p = palette();
        let bg = if active {
            p.accent_soft
        } else if matches!(status, button::Status::Hovered) {
            p.surface_well
        } else {
            p.surface
        };
        button::Style {
            background: Some(bg.into()),
            text_color: if active { p.accent_text } else { p.fog },
            border: Border {
                color: if active { p.accent_border } else { p.border },
                width: 1.0,
                radius: radius(6.0).into(),
            },
            ..Default::default()
        }
    }
}

/// Selectable color swatch button for Settings > Accent color.
pub fn accent_swatch_button(
    swatch: Color,
    selected: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let p = palette();
        let bg = if selected {
            Color::from_rgba(swatch.r, swatch.g, swatch.b, if p.is_dark { 0.22 } else { 0.14 })
        } else if matches!(status, button::Status::Hovered) {
            p.surface_well
        } else {
            p.surface
        };
        button::Style {
            background: Some(bg.into()),
            text_color: p.text,
            border: Border {
                color: if selected { swatch } else { p.border },
                width: if selected { 1.5 } else { 1.0 },
                radius: radius(8.0).into(),
            },
            ..Default::default()
        }
    }
}

/// Quiet ghost button style for inline/secondary icon actions.
pub fn ghost_button(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let (bg, fg) = match status {
        button::Status::Hovered => (Some(p.surface_well.into()), p.text),
        button::Status::Pressed => (Some(p.surface_hover.into()), p.text),
        _ => (None, p.fog),
    };
    button::Style {
        background: bg,
        text_color: fg,
        border: Border {
            radius: radius(7.0).into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Clickable preview-well button (neutral idle, subtle highlight on hover).
pub fn preview_tile_button(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let bg = match status {
        button::Status::Hovered => p.surface_hover,
        button::Status::Pressed => p.border_strong,
        _ => p.surface_well,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text,
        border: Border {
            radius: radius(8.0).into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Warm Brass button style for `"Lock all vaults"` while any vault is open.
pub fn brass_button(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let bg = match status {
        button::Status::Hovered => p.brass_hover,
        button::Status::Pressed => p.brass_pressed,
        _ => p.brass_soft,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.brass,
        border: Border {
            color: Color::from_rgba(p.brass.r, p.brass.g, p.brass.b, 0.48),
            width: 1.0,
            radius: radius(8.0).into(),
        },
        ..Default::default()
    }
}

/// Danger red button style — reserved exclusively for confirmed Delete actions.
pub fn danger_button(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let bg = match status {
        button::Status::Hovered => Color::from_rgb(0.76, 0.12, 0.12),
        _ => p.danger,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: Color::WHITE,
        border: Border {
            radius: radius(8.0).into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Rail navigation item style with soft accent wash when active.
pub fn nav_button(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let p = palette();
        let bg = if active {
            Some(p.accent_soft.into())
        } else if matches!(status, button::Status::Hovered) {
            Some(p.surface_well.into())
        } else {
            None
        };
        button::Style {
            background: bg,
            text_color: if active { p.text } else { p.fog },
            border: Border {
                color: if active {
                    p.accent_border
                } else {
                    Color::TRANSPARENT
                },
                width: if active { 1.0 } else { 0.0 },
                radius: radius(8.0).into(),
            },
            ..Default::default()
        }
    }
}

/// Styled text input for search bars and modals.
pub fn input_style(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let p = palette();
    let border_color = match status {
        text_input::Status::Focused => p.accent,
        text_input::Status::Hovered => p.border_strong,
        _ => p.border,
    };
    text_input::Style {
        background: p.surface_well.into(),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius(8.0).into(),
        },
        icon: p.fog,
        placeholder: p.fog,
        value: p.text,
        selection: Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.24),
    }
}

/// Styled `pick_list` matching current surface + hairline border + active accent focus.
pub fn pick_list_style(_theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let p = palette();
    let border_color = match status {
        pick_list::Status::Opened => p.accent,
        pick_list::Status::Hovered => p.border_strong,
        pick_list::Status::Active => p.border,
    };
    let bg = match status {
        pick_list::Status::Hovered | pick_list::Status::Opened => p.surface_well,
        pick_list::Status::Active => p.surface,
    };
    pick_list::Style {
        text_color: p.text,
        placeholder_color: p.fog,
        handle_color: p.fog,
        background: bg.into(),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius(8.0).into(),
        },
    }
}

/// Styled dropdown menu paired with [`pick_list_style`].
pub fn pick_list_menu_style(_theme: &Theme) -> menu::Style {
    let p = palette();
    menu::Style {
        background: p.surface.into(),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: radius(8.0).into(),
        },
        text_color: p.text,
        selected_text_color: p.accent_text,
        selected_background: p.accent_soft.into(),
    }
}

/// Styled checkbox matching active surface & accent check fill.
pub fn checkbox_style(_theme: &Theme, status: checkbox::Status) -> checkbox::Style {
    let p = palette();
    let (is_checked, hovered) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true),
        checkbox::Status::Disabled { is_checked } => (is_checked, false),
    };
    checkbox::Style {
        background: if is_checked {
            p.accent.into()
        } else if hovered {
            p.surface_well.into()
        } else {
            p.surface.into()
        },
        icon_color: Color::WHITE,
        border: Border {
            color: if is_checked || hovered {
                p.accent
            } else {
                p.border_strong
            },
            width: 1.0,
            radius: radius(4.0).into(),
        },
        text_color: Some(p.text),
    }
}

/// Styled toggle switch for Settings.
pub fn toggler_style(_theme: &Theme, status: toggler::Status) -> toggler::Style {
    let p = palette();
    let (toggled, hovered) = match status {
        toggler::Status::Active { is_toggled } => (is_toggled, false),
        toggler::Status::Hovered { is_toggled } => (is_toggled, true),
        toggler::Status::Disabled => (false, false),
    };
    toggler::Style {
        background: if toggled {
            p.accent
        } else if hovered {
            p.border_strong
        } else {
            p.border
        },
        background_border_width: 0.0,
        background_border_color: Color::TRANSPARENT,
        foreground: Color::WHITE,
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
    }
}

/// Styled seek slider for the native media player.
pub fn slider_style(_theme: &Theme, status: slider::Status) -> slider::Style {
    let p = palette();
    let handle_bg = match status {
        slider::Status::Hovered | slider::Status::Dragged => p.accent_dark,
        slider::Status::Active => p.accent,
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (p.accent.into(), p.border.into()),
            width: 4.0,
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 6.0 },
            background: handle_bg.into(),
            border_width: 2.0,
            border_color: Color::WHITE,
        },
    }
}

/// Accent progress bar style for Storage card & transfer dock.
pub fn transfer_progress_style(_theme: &Theme) -> progress_bar::Style {
    let p = palette();
    progress_bar::Style {
        background: p.progress_track.into(),
        bar: p.accent.into(),
        border: Border {
            radius: 4.0.into(),
            ..Default::default()
        },
    }
}
