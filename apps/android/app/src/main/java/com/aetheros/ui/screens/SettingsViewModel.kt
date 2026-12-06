package com.aetheros.ui.screens

import android.content.Context
import android.net.Uri
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.BiometricVaultKeyStore
import com.aetheros.nativebridge.DesktopStatus
import com.aetheros.nativebridge.EngineInfo
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.nativebridge.GeneratedPairingCode
import com.aetheros.nativebridge.PairedPeer
import com.aetheros.sync.CameraBackupConfig
import com.aetheros.sync.CameraBackupPreferences
import com.aetheros.sync.CameraBackupWorker
import com.aetheros.sync.PeerHostService
import com.aetheros.ui.theme.AccentPreset
import com.aetheros.ui.theme.AppearanceRepository
import com.aetheros.ui.theme.AppearanceSettings
import com.aetheros.ui.theme.CornerPreset
import com.aetheros.ui.theme.FontFamilyPreset
import com.aetheros.ui.theme.FontSizePreset
import com.aetheros.ui.theme.FontStylePreset
import com.aetheros.ui.theme.FontWeightPreset
import com.aetheros.ui.theme.ThemeMode
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

@HiltViewModel
class SettingsViewModel @Inject constructor(
    private val appearanceRepo: AppearanceRepository,
    private val vaultRepository: VaultRepository,
    private val biometricKeyStore: BiometricVaultKeyStore,
    private val cameraBackupPrefs: CameraBackupPreferences
) : ViewModel() {

    val appearance: StateFlow<AppearanceSettings> = appearanceRepo.settings
    val providers: StateFlow<List<EngineProvider>> = vaultRepository.providers
    val vaults: StateFlow<List<EngineVolume>> = vaultRepository.volumes
    val desktopStatus: StateFlow<DesktopStatus> = vaultRepository.desktopStatus
    val pairedPeers: StateFlow<List<PairedPeer>> = vaultRepository.pairedPeers
    val engineInfo: StateFlow<EngineInfo> = vaultRepository.engineInfo
    val cameraBackupConfig: StateFlow<CameraBackupConfig> = cameraBackupPrefs.config

    private val _syncBusy = MutableStateFlow(false)
    val syncBusy: StateFlow<Boolean> = _syncBusy

    private val _syncMessage = MutableStateFlow<String?>(null)
    val syncMessage: StateFlow<String?> = _syncMessage

    private val _syncError = MutableStateFlow<String?>(null)
    val syncError: StateFlow<String?> = _syncError

    private val _generatedPairing = MutableStateFlow<GeneratedPairingCode?>(null)
    val generatedPairing: StateFlow<GeneratedPairingCode?> = _generatedPairing

    private val _peerHostEnabled = MutableStateFlow(biometricKeyStore.isPeerHostServiceEnabled)
    val peerHostEnabled: StateFlow<Boolean> = _peerHostEnabled

    init {
        refresh()
    }

    fun setTheme(mode: ThemeMode) = appearanceRepo.update { it.copy(theme = mode) }
    fun setAccent(accent: AccentPreset) = appearanceRepo.update { it.copy(accent = accent) }
    fun setFontFamily(family: FontFamilyPreset) = appearanceRepo.update { it.copy(fontFamily = family) }
    fun setFontStyle(style: FontStylePreset) = appearanceRepo.update { it.copy(fontStyle = style) }
    fun setFontWeight(weight: FontWeightPreset) = appearanceRepo.update { it.copy(fontWeight = weight) }
    fun setFontSize(size: FontSizePreset) = appearanceRepo.update { it.copy(fontSize = size) }
    fun setCorners(corners: CornerPreset) = appearanceRepo.update { it.copy(corners = corners) }
    fun resetAppearance() = appearanceRepo.reset()

    fun refresh() {
        viewModelScope.launch {
            vaultRepository.refreshAll()
        }
    }

    fun pairWithDesktop(pairingCode: String, onPaired: () -> Unit = {}) {
        viewModelScope.launch {
            _syncBusy.value = true
            _syncError.value = null
            _syncMessage.value = null
            val res = vaultRepository.pairWithDesktop(pairingCode)
            _syncBusy.value = false
            res.onSuccess { pr ->
                _syncMessage.value = "Paired with ${pr.desktopName} (${pr.providersSynced} providers, ${pr.volumesSynced} vaults)"
                onPaired()
            }.onFailure { err ->
                android.util.Log.w("AetherSettings", "Desktop QR pairing failed: ${err.message}", err)
                _syncError.value = err.message ?: "Pairing failed"
            }
        }
    }

    fun generateDevicePairingCode(preferDirect: Boolean) {
        viewModelScope.launch {
            _syncBusy.value = true
            _syncError.value = null
            _syncMessage.value = null
            val res = vaultRepository.generateDevicePairingCode(preferDirect)
            _syncBusy.value = false
            res.onSuccess { code ->
                _generatedPairing.value = code
            }.onFailure { err ->
                _syncError.value = err.message ?: "Could not generate pairing code"
            }
        }
    }

    fun clearGeneratedPairingCode() {
        _generatedPairing.value = null
    }

    fun revokePairedPeer(deviceId: String) {
        viewModelScope.launch {
            vaultRepository.revokePairedPeer(deviceId)
        }
    }

    fun togglePeerHostService(context: Context, enabled: Boolean) {
        biometricKeyStore.isPeerHostServiceEnabled = enabled
        _peerHostEnabled.value = enabled
        if (enabled) {
            PeerHostService.start(context)
        } else {
            PeerHostService.stop(context)
        }
    }

    fun setCameraBackupEnabled(context: Context, enabled: Boolean) {
        if (enabled && cameraBackupPrefs.config.value.targetVolumeId.isNullOrBlank()) {
            val defaultVol = vaultRepository.volumes.value.firstOrNull { it.unlocked }
                ?: vaultRepository.volumes.value.firstOrNull()
            cameraBackupPrefs.setTargetVolumeId(defaultVol?.id)
        }
        cameraBackupPrefs.setEnabled(enabled)
        if (enabled) {
            CameraBackupWorker.scheduleWatcher(context)
            CameraBackupWorker.runNow(context)
        } else {
            CameraBackupWorker.cancel(context)
        }
    }

    fun setCameraBackupTargetVault(context: Context, volumeId: String) {
        cameraBackupPrefs.setTargetVolumeId(volumeId)
        if (cameraBackupPrefs.config.value.enabled) {
            CameraBackupWorker.runNow(context)
        }
    }

    fun backupCameraNow(context: Context) {
        CameraBackupWorker.runNow(context)
        _syncMessage.value = "Camera backup scheduled"
    }

    fun backedUpMediaUris(context: Context): List<Uri> =
        CameraBackupWorker.queryBackedUpMediaUris(context, cameraBackupPrefs.uploadedMediaKeys())

    fun syncNow() {
        viewModelScope.launch {
            _syncBusy.value = true
            _syncError.value = null
            val res = vaultRepository.syncWithDesktop()
            _syncBusy.value = false
            res.onSuccess { sr ->
                _syncMessage.value = "Synced (${sr.volumesUpserted} vaults, ${sr.filesUpserted} files)"
            }.onFailure { err ->
                _syncError.value = err.message ?: "No paired peers reachable over Tailscale"
            }
        }
    }

    fun unpairDesktop() {
        viewModelScope.launch {
            _syncBusy.value = true
            vaultRepository.unpairDesktop()
            _syncBusy.value = false
            _syncMessage.value = "Peer host unpaired. Cloud links and vaults kept on this device."
        }
    }

    fun lockAllVaults() {
        viewModelScope.launch {
            vaultRepository.lockAll()
            _syncMessage.value = "All vaults locked"
        }
    }
}
