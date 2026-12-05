package com.aetheros

import com.aetheros.nativebridge.AetherEngineJson
import com.aetheros.nativebridge.DesktopStatus
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.ui.theme.AetherPalette
import com.aetheros.ui.theme.AppearanceSettings
import com.aetheros.ui.theme.ThemeMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AetherCoreUnitTest {
    @Test
    fun parsesEngineVolumesAndProvidersEnvelopes() {
        val volJson = """
            {"ok":true,"data":[
                {"id":"v1","name":"Personal","description":"","kind":"single_cloud","crypto_version":3,"data_shards":1,"parity_shards":0,"unlocked":true,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z"},
                {"id":"v2","name":"Multi","description":"","kind":"multi_cloud","crypto_version":3,"data_shards":10,"parity_shards":4,"unlocked":false,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z"}
            ]}
        """.trimIndent()
        val vols = AetherEngineJson.parseWithType<List<EngineVolume>>(
            volJson,
            AetherEngineJson.listVolumesType()
        ).getOrThrow()
        assertEquals(2, vols.size)
        assertEquals("Single cloud", vols[0].kindLabel)
        assertEquals("Multi-cloud", vols[1].kindLabel)
        assertTrue(vols[0].unlocked)
        assertFalse(vols[1].unlocked)

        val provJson = """
            {"ok":true,"data":[
                {"id":1,"kind":"peer","display_name":"Windows Disk","status":"healthy","latency_ms":14},
                {"id":2,"kind":"gdrive","display_name":"Google Drive","status":"healthy","latency_ms":120}
            ]}
        """.trimIndent()
        val provs = AetherEngineJson.parseWithType<List<EngineProvider>>(
            provJson,
            AetherEngineJson.listProvidersType()
        ).getOrThrow()
        assertEquals("Desktop storage (Tailscale)", provs[0].kindLabel)
        assertEquals("Google Drive", provs[1].kindLabel)
    }

    @Test
    fun parsesEngineErrorAndDesktopStatus() {
        val errRes = AetherEngineJson.parseResult<DesktopStatus>("""{"ok":false,"error":"Pairing code expired"}""")
        assertTrue(errRes.isFailure)
        assertEquals("Pairing code expired", errRes.exceptionOrNull()?.message)
    }

    @Test
    fun appearancePalettesResolveLightAndDarkModes() {
        val light = AetherPalette.from(AppearanceSettings(theme = ThemeMode.CloudyLight))
        val dark = AetherPalette.from(AppearanceSettings(theme = ThemeMode.BasaltDark))
        assertFalse(light.isDark)
        assertTrue(dark.isDark)
    }
}
