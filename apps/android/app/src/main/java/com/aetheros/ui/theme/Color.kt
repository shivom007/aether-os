package com.aetheros.ui.theme

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

enum class ThemeMode(val label: String) {
    CloudyLight("Cloudy light"),
    BasaltDark("Basalt dark"),
    NordicSlate("Nordic slate"),
    WarmPaper("Warm paper")
}

enum class AccentPreset(val label: String, val swatch: Color, val dark: Color, val light: Color) {
    Emerald("Emerald", Color(0xFF22C55E), Color(0xFF16A34A), Color(0xFF4ADE80)),
    Glacier("Glacier", Color(0xFF0EA5E9), Color(0xFF0284C7), Color(0xFF38BDF8)),
    Violet("Violet", Color(0xFF8B5CF6), Color(0xFF7C3AED), Color(0xFFA78BFA)),
    Amber("Amber", Color(0xFFF59E0B), Color(0xFFD97706), Color(0xFFFBBF24)),
    Rose("Rose", Color(0xFFF43F5E), Color(0xFFE11D48), Color(0xFFFB7185))
}

enum class FontFamilyPreset(val label: String, val family: FontFamily) {
    SystemSans("System sans", FontFamily.SansSerif),
    Serif("Serif", FontFamily.Serif),
    Monospace("Monospace", FontFamily.Monospace)
}

enum class FontStylePreset(val label: String, val style: FontStyle) {
    Normal("Normal", FontStyle.Normal),
    Italic("Italic", FontStyle.Italic)
}

enum class FontWeightPreset(
    val label: String,
    val body: FontWeight,
    val medium: FontWeight,
    val semibold: FontWeight
) {
    Light("Light", FontWeight.Light, FontWeight.Normal, FontWeight.Medium),
    Regular("Regular", FontWeight.Normal, FontWeight.Medium, FontWeight.SemiBold),
    Medium("Medium", FontWeight.Medium, FontWeight.SemiBold, FontWeight.Bold),
    Semibold("Semibold", FontWeight.SemiBold, FontWeight.Bold, FontWeight.ExtraBold),
    Bold("Bold", FontWeight.Bold, FontWeight.ExtraBold, FontWeight.Black)
}

enum class FontSizePreset(val label: String, val scale: Float) {
    Compact("Compact (90%)", 0.90f),
    Default("Default (100%)", 1.00f),
    Comfortable("Comfortable (112%)", 1.12f),
    Large("Large (125%)", 1.25f)
}

enum class CornerPreset(val label: String, val multiplier: Float) {
    Sharp("Sharp", 0.35f),
    Rounded("Rounded", 1.0f),
    Soft("Soft", 1.5f)
}

data class AppearanceSettings(
    val theme: ThemeMode = ThemeMode.CloudyLight,
    val accent: AccentPreset = AccentPreset.Emerald,
    val fontFamily: FontFamilyPreset = FontFamilyPreset.SystemSans,
    val fontStyle: FontStylePreset = FontStylePreset.Normal,
    val fontWeight: FontWeightPreset = FontWeightPreset.Regular,
    val fontSize: FontSizePreset = FontSizePreset.Default,
    val corners: CornerPreset = CornerPreset.Rounded
)

data class AetherPalette(
    val isDark: Boolean,
    val canvas: Color,
    val surface: Color,
    val surfaceWell: Color,
    val text: Color,
    val fog: Color,
    val border: Color,
    val divider: Color,
    val accent: Color,
    val accentDark: Color,
    val accentText: Color,
    val accentSoft: Color,
    val accentBorder: Color,
    val primaryBtnBg: Color,
    val primaryBtnFg: Color,
    val brass: Color,
    val brassSoft: Color,
    val danger: Color,
    val cornerCard: Dp,
    val cornerControl: Dp
) {
    companion object {
        fun from(settings: AppearanceSettings): AetherPalette {
            val isDark = settings.theme == ThemeMode.BasaltDark || settings.theme == ThemeMode.NordicSlate
            val (canvas, surface, surfaceWell, text, fog, border, divider) = when (settings.theme) {
                ThemeMode.CloudyLight -> PaletteBase(
                    canvas = Color(0xFFF5F6F8),
                    surface = Color(0xFFFFFFFF),
                    surfaceWell = Color(0xFFF3F4F6),
                    text = Color(0xFF141619),
                    fog = Color(0xFF6E7582),
                    border = Color(0xFFE6E8EC),
                    divider = Color(0xFFEEF0F3)
                )
                ThemeMode.WarmPaper -> PaletteBase(
                    canvas = Color(0xFFF8F5F0),
                    surface = Color(0xFFFFFDF9),
                    surfaceWell = Color(0xFFF2ECE3),
                    text = Color(0xFF1F1B16),
                    fog = Color(0xFF6E655B),
                    border = Color(0xFFE4DBCE),
                    divider = Color(0xFFECE4D8)
                )
                ThemeMode.BasaltDark -> PaletteBase(
                    canvas = Color(0xFF0D1117),
                    surface = Color(0xFF161B22),
                    surfaceWell = Color(0xFF1F2630),
                    text = Color(0xFFF0F4F8),
                    fog = Color(0xFF8B949E),
                    border = Color(0xFF2B3440),
                    divider = Color(0xFF212833)
                )
                ThemeMode.NordicSlate -> PaletteBase(
                    canvas = Color(0xFF111827),
                    surface = Color(0xFF1E293B),
                    surfaceWell = Color(0xFF273549),
                    text = Color(0xFFF1F5F9),
                    fog = Color(0xFF94A3B8),
                    border = Color(0xFF334155),
                    divider = Color(0xFF293548)
                )
            }

            val accent = settings.accent.swatch
            val accentDark = settings.accent.dark
            val accentText = if (isDark) settings.accent.light else accentDark
            val accentSoft = if (isDark) accent.copy(alpha = 0.16f) else accent.copy(alpha = 0.10f)
            val accentBorder = if (isDark) accent.copy(alpha = 0.38f) else accent.copy(alpha = 0.28f)

            val primaryBg = if (isDark) accentDark else Color(0xFF141619)
            val primaryFg = Color.White
            val brass = if (isDark) Color(0xFFFBBF24) else Color(0xFFD97706)
            val brassSoft = if (isDark) Color(0xFFF59E0B).copy(alpha = 0.16f) else Color(0xFFFFF8EB)
            val danger = if (isDark) Color(0xFFEF4444) else Color(0xFFDC2626)

            val mult = settings.corners.multiplier
            return AetherPalette(
                isDark = isDark,
                canvas = canvas,
                surface = surface,
                surfaceWell = surfaceWell,
                text = text,
                fog = fog,
                border = border,
                divider = divider,
                accent = accent,
                accentDark = accentDark,
                accentText = accentText,
                accentSoft = accentSoft,
                accentBorder = accentBorder,
                primaryBtnBg = primaryBg,
                primaryBtnFg = primaryFg,
                brass = brass,
                brassSoft = brassSoft,
                danger = danger,
                cornerCard = (14f * mult).dp,
                cornerControl = (10f * mult).dp
            )
        }
    }
}

private data class PaletteBase(
    val canvas: Color,
    val surface: Color,
    val surfaceWell: Color,
    val text: Color,
    val fog: Color,
    val border: Color,
    val divider: Color
)
