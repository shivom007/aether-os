package com.aetheros.ui.theme

import android.content.Context
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.sp
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import javax.inject.Inject
import javax.inject.Singleton

val LocalAetherPalette = staticCompositionLocalOf {
    AetherPalette.from(AppearanceSettings())
}

@Singleton
class AppearanceRepository @Inject constructor(
    @ApplicationContext context: Context
) {
    private val prefs = context.getSharedPreferences("aether_appearance", Context.MODE_PRIVATE)

    private val _settings = MutableStateFlow(loadFromPrefs())
    val settings: StateFlow<AppearanceSettings> = _settings

    private fun loadFromPrefs(): AppearanceSettings {
        fun <T : Enum<T>> readEnum(key: String, values: Array<T>, fallback: T): T {
            val saved = prefs.getString(key, null) ?: return fallback
            return values.firstOrNull { it.name == saved } ?: fallback
        }
        return AppearanceSettings(
            theme = readEnum("theme", ThemeMode.entries.toTypedArray(), ThemeMode.CloudyLight),
            accent = readEnum("accent", AccentPreset.entries.toTypedArray(), AccentPreset.Emerald),
            fontFamily = readEnum("fontFamily", FontFamilyPreset.entries.toTypedArray(), FontFamilyPreset.SystemSans),
            fontStyle = readEnum("fontStyle", FontStylePreset.entries.toTypedArray(), FontStylePreset.Normal),
            fontWeight = readEnum("fontWeight", FontWeightPreset.entries.toTypedArray(), FontWeightPreset.Regular),
            fontSize = readEnum("fontSize", FontSizePreset.entries.toTypedArray(), FontSizePreset.Default),
            corners = readEnum("corners", CornerPreset.entries.toTypedArray(), CornerPreset.Rounded)
        )
    }

    fun update(transform: (AppearanceSettings) -> AppearanceSettings) {
        val next = transform(_settings.value)
        _settings.value = next
        prefs.edit()
            .putString("theme", next.theme.name)
            .putString("accent", next.accent.name)
            .putString("fontFamily", next.fontFamily.name)
            .putString("fontStyle", next.fontStyle.name)
            .putString("fontWeight", next.fontWeight.name)
            .putString("fontSize", next.fontSize.name)
            .putString("corners", next.corners.name)
            .apply()
    }

    fun reset() {
        update { AppearanceSettings() }
    }
}

private fun buildTypography(settings: AppearanceSettings): Typography {
    val scale = settings.fontSize.scale
    val family = settings.fontFamily.family
    val style = settings.fontStyle.style
    val bodyW = settings.fontWeight.body
    val medW = settings.fontWeight.medium
    val semiW = settings.fontWeight.semibold

    return Typography(
        headlineMedium = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = semiW,
            fontSize = (24f * scale).sp,
            lineHeight = (30f * scale).sp
        ),
        headlineSmall = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = semiW,
            fontSize = (20f * scale).sp,
            lineHeight = (26f * scale).sp
        ),
        titleLarge = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = semiW,
            fontSize = (18f * scale).sp,
            lineHeight = (24f * scale).sp
        ),
        titleMedium = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = semiW,
            fontSize = (15f * scale).sp,
            lineHeight = (21f * scale).sp
        ),
        bodyLarge = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = bodyW,
            fontSize = (15f * scale).sp,
            lineHeight = (21f * scale).sp
        ),
        bodyMedium = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = bodyW,
            fontSize = (13.5f * scale).sp,
            lineHeight = (19f * scale).sp
        ),
        bodySmall = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = bodyW,
            fontSize = (12f * scale).sp,
            lineHeight = (16f * scale).sp
        ),
        labelLarge = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = medW,
            fontSize = (13.5f * scale).sp,
            lineHeight = (18f * scale).sp
        ),
        labelMedium = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = medW,
            fontSize = (12f * scale).sp,
            lineHeight = (16f * scale).sp
        ),
        labelSmall = TextStyle(
            fontFamily = family,
            fontStyle = style,
            fontWeight = medW,
            fontSize = (11f * scale).sp,
            lineHeight = (14f * scale).sp
        )
    )
}

@Composable
fun AetherOSTheme(
    settings: AppearanceSettings = AppearanceSettings(),
    content: @Composable () -> Unit
) {
    val palette = AetherPalette.from(settings)
    val colorScheme = if (palette.isDark) {
        darkColorScheme(
            primary = palette.accent,
            secondary = palette.accentDark,
            background = palette.canvas,
            surface = palette.surface,
            surfaceVariant = palette.surfaceWell,
            onPrimary = palette.primaryBtnFg,
            onSecondary = palette.primaryBtnFg,
            onBackground = palette.text,
            onSurface = palette.text,
            onSurfaceVariant = palette.fog,
            outline = palette.border,
            error = palette.danger
        )
    } else {
        lightColorScheme(
            primary = palette.accent,
            secondary = palette.accentDark,
            background = palette.canvas,
            surface = palette.surface,
            surfaceVariant = palette.surfaceWell,
            onPrimary = palette.primaryBtnFg,
            onSecondary = palette.primaryBtnFg,
            onBackground = palette.text,
            onSurface = palette.text,
            onSurfaceVariant = palette.fog,
            outline = palette.border,
            error = palette.danger
        )
    }

    CompositionLocalProvider(LocalAetherPalette provides palette) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography = buildTypography(settings),
            content = content
        )
    }
}
