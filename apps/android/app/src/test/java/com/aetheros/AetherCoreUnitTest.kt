package com.aetheros

import com.aetheros.nativebridge.AetherEngineJson
import com.aetheros.nativebridge.BiometricVaultKeyStore
import com.aetheros.nativebridge.DesktopStatus
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.nativebridge.OAuthAvailability
import com.aetheros.nativebridge.SafWriteHandle
import com.aetheros.nativebridge.VolumeHealth
import com.aetheros.ui.screens.calculateImageSampleSize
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
        assertEquals("Peer storage (P2P)", provs[0].kindLabel)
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

    @Test
    fun securityHardeningDefaultsAndKeystoreSpecsHold() {
        assertFalse(BiometricVaultKeyStore.DEFAULT_PEER_HOST_ENABLED)
        assertEquals("aether_peer_prefs", BiometricVaultKeyStore.PEER_PREFS_NAME)
        assertEquals("RSA/ECB/OAEPWithSHA-256AndMGF1Padding", BiometricVaultKeyStore.RSA_OAEP_TRANSFORMATION)
        assertEquals("SHA-256", BiometricVaultKeyStore.buildOaepSpec().digestAlgorithm)
        assertTrue(BiometricVaultKeyStore.isLegacyUnauthenticatedKeyName("vmk_vol-123"))
        assertFalse(BiometricVaultKeyStore.isLegacyUnauthenticatedKeyName("vmk_v2_vol-123"))

        val safRes = AetherEngineJson.parseResult<SafWriteHandle>(
            """{"ok":true,"data":{"handle":7,"chunk_size":4194304}}"""
        ).getOrThrow()
        assertEquals(7L, safRes.handle)
        assertEquals(4194304L, safRes.chunkSize)
    }

    @Test
    fun formatsDeviceNameCleanlyWithoutFallbackWhenPresent() {
        assertEquals("vivo I2401", AetherEngineJson.formatDeviceName("vivo", "I2401"))
        assertEquals("Google Pixel 9", AetherEngineJson.formatDeviceName("Google", "Google Pixel 9"))
        assertEquals("OnePlus CPH2569", AetherEngineJson.formatDeviceName("OnePlus", "CPH2569"))
        assertEquals("Aether Android", AetherEngineJson.formatDeviceName("", ""))
        assertEquals("Aether Android", AetherEngineJson.formatDeviceName(null, null))
    }

    @Test
    fun calculatesPowerOfTwoImageSampleSizes() {
        assertEquals(1, calculateImageSampleSize(1000, 800, 2560))
        assertEquals(2, calculateImageSampleSize(4000, 3000, 2560))
        assertEquals(4, calculateImageSampleSize(8000, 6000, 2560))
        assertEquals(1, calculateImageSampleSize(0, 0, 2560))
    }

    @Test
    fun parsesVolumeHealthWithProviderUsageBreakdown() {
        val json = """
            {"ok":true,"data":{
                "total_chunks":2,"at_risk_chunks":0,"total_shards":4,"healthy_shards":4,
                "missing_shards":0,"corrupted_shards":0,"pending_shards":0,
                "providers":[
                    {"provider_id":1,"display_name":"Windows NVMe","kind":"peer","status":"healthy","latency_ms":18,"total_shards":2,"healthy_shards":2,"missing_shards":0,"corrupted_shards":0,"pending_shards":0},
                    {"provider_id":2,"display_name":"Google Drive","kind":"gdrive","status":"healthy","latency_ms":210,"total_shards":2,"healthy_shards":2,"missing_shards":0,"corrupted_shards":0,"pending_shards":0}
                ]
            }}
        """.trimIndent()
        val health = AetherEngineJson.parseResult<VolumeHealth>(json).getOrThrow()
        assertEquals(2, health.providers.size)
        assertEquals("Windows NVMe", health.providers[0].displayName)
        assertEquals("Peer storage (P2P)", health.providers[0].kindLabel)
        assertEquals(18L, health.providers[0].latencyMs)
        assertEquals("Google Drive", health.providers[1].kindLabel)
    }

    @Test
    fun parsesOAuthAvailabilityEnvelope() {
        val avail = AetherEngineJson.parseResult<OAuthAvailability>(
            """{"ok":true,"data":{"google_drive":true,"dropbox":false}}"""
        ).getOrThrow()
        assertTrue(avail.googleDrive)
        assertFalse(avail.dropbox)
    }
}
