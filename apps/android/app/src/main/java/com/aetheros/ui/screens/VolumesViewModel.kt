package com.aetheros.ui.screens

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.DesktopStatus
import com.aetheros.nativebridge.EngineFile
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.nativebridge.PairedPeer
import com.aetheros.nativebridge.RecoveryKitResult
import com.aetheros.nativebridge.VolumeHealth
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

@HiltViewModel
class VolumesViewModel @Inject constructor(
    private val vaultRepo: VaultRepository
) : ViewModel() {

    val vaults: StateFlow<List<EngineVolume>> = vaultRepo.volumes
    val providers: StateFlow<List<EngineProvider>> = vaultRepo.providers
    val recentFiles: StateFlow<List<EngineFile>> = vaultRepo.recentFiles
    val desktopStatus: StateFlow<DesktopStatus> = vaultRepo.desktopStatus
    val pairedPeers: StateFlow<List<PairedPeer>> = vaultRepo.pairedPeers
    val mountedVolumeIds: StateFlow<Set<String>> = vaultRepo.mountedVolumeIds

    fun toggleVaultMount(vault: EngineVolume) {
        val nowMounted = vaultRepo.toggleVaultMount(vault.id)
        _statusBanner.value = if (nowMounted) {
            "\"${vault.name}\" mounted in Android Files & pickers"
        } else {
            "\"${vault.name}\" unmounted from Files"
        }
    }

    private val _isBusy = MutableStateFlow(false)
    val isBusy: StateFlow<Boolean> = _isBusy

    private val _dialogError = MutableStateFlow<String?>(null)
    val dialogError: StateFlow<String?> = _dialogError

    private val _statusBanner = MutableStateFlow<String?>(null)
    val statusBanner: StateFlow<String?> = _statusBanner

    private val _generatedRecoveryKit = MutableStateFlow<RecoveryKitResult?>(null)
    val generatedRecoveryKit: StateFlow<RecoveryKitResult?> = _generatedRecoveryKit

    private val _vaultHealthTarget = MutableStateFlow<Pair<EngineVolume, VolumeHealth?>?>(null)
    val vaultHealthTarget: StateFlow<Pair<EngineVolume, VolumeHealth?>?> = _vaultHealthTarget

    init {
        refresh(tryPeerSync = true)
    }

    fun refresh(tryPeerSync: Boolean = false) {
        viewModelScope.launch {
            vaultRepo.refreshAll(tryPeerSync = tryPeerSync)
        }
    }

    fun clearDialogError() {
        _dialogError.value = null
    }

    fun clearBanner() {
        _statusBanner.value = null
    }

    fun hasBiometricKey(volumeId: String): Boolean = vaultRepo.hasBiometricKey(volumeId)

    suspend fun hasRecoveryKit(volumeId: String): Boolean = vaultRepo.hasRecoveryKit(volumeId)

    fun createVault(
        name: String,
        description: String,
        kind: String,
        targetProviderId: Long,
        passphrase: String,
        onSuccess: (String) -> Unit
    ) {
        viewModelScope.launch {
            _isBusy.value = true
            _dialogError.value = null
            val res = vaultRepo.createVolume(name, description, kind, targetProviderId, passphrase)
            _isBusy.value = false
            res.onSuccess { vol ->
                onSuccess(vol.id)
            }.onFailure { err ->
                _dialogError.value = err.message ?: "Could not create vault"
            }
        }
    }

    fun unlockVault(
        volumeId: String,
        passphrase: String,
        rememberBiometric: Boolean = false,
        onSuccess: () -> Unit
    ) {
        viewModelScope.launch {
            _isBusy.value = true
            _dialogError.value = null
            val res = vaultRepo.unlockVolumeWithRemember(volumeId, passphrase, rememberBiometric)
            _isBusy.value = false
            res.onSuccess {
                onSuccess()
            }.onFailure { err ->
                _dialogError.value = err.message ?: "Incorrect passphrase"
            }
        }
    }

    fun createBiometricUnwrapCipher(): Result<javax.crypto.Cipher> =
        vaultRepo.createBiometricUnwrapCipher()

    fun reportDialogError(message: String) {
        _dialogError.value = message
    }

    fun unlockBiometrically(
        volumeId: String,
        authenticatedCipher: javax.crypto.Cipher,
        onSuccess: () -> Unit
    ) {
        viewModelScope.launch {
            _isBusy.value = true
            _dialogError.value = null
            val res = vaultRepo.unlockVolumeBiometrically(volumeId, authenticatedCipher)
            _isBusy.value = false
            res.onSuccess {
                onSuccess()
            }.onFailure { err ->
                _dialogError.value = err.message ?: "Biometric unlock failed"
            }
        }
    }

    fun recoverWithKey(volumeId: String, recoveryKey: String, onSuccess: () -> Unit) {
        viewModelScope.launch {
            _isBusy.value = true
            _dialogError.value = null
            val res = vaultRepo.recoverVolume(volumeId, recoveryKey)
            _isBusy.value = false
            res.onSuccess {
                onSuccess()
            }.onFailure { err ->
                _dialogError.value = err.message ?: "Invalid recovery key"
            }
        }
    }

    fun generateRecoveryKit(volumeId: String) {
        viewModelScope.launch {
            _isBusy.value = true
            val res = vaultRepo.generateRecoveryKit(volumeId)
            _isBusy.value = false
            res.onSuccess { kit ->
                _generatedRecoveryKit.value = kit
            }.onFailure { err ->
                _statusBanner.value = err.message ?: "Failed to generate recovery kit"
            }
        }
    }

    fun dismissRecoveryKit() {
        _generatedRecoveryKit.value = null
    }

    fun inspectVaultHealth(vault: EngineVolume) {
        viewModelScope.launch {
            _vaultHealthTarget.value = vault to null
            val res = vaultRepo.getVolumeHealth(vault.id)
            res.onSuccess { h ->
                _vaultHealthTarget.value = vault to h
            }.onFailure { err ->
                _vaultHealthTarget.value = null
                _statusBanner.value = err.message ?: "Failed to check health"
            }
        }
    }

    fun dismissVaultHealth() {
        _vaultHealthTarget.value = null
    }

    fun migrateStorage(
        volumeId: String,
        kind: String,
        targetProviderId: Long,
        dataShards: Int,
        parityShards: Int,
        onDone: () -> Unit
    ) {
        viewModelScope.launch {
            _isBusy.value = true
            _dialogError.value = null
            val res = vaultRepo.migrateVolumeStorage(volumeId, kind, targetProviderId, dataShards, parityShards)
            _isBusy.value = false
            res.onSuccess { count ->
                _statusBanner.value = "Migrated $count encrypted chunk(s)"
                onDone()
            }.onFailure { err ->
                _dialogError.value = err.message ?: "Migration failed"
            }
        }
    }

    fun lockVault(volumeId: String) {
        viewModelScope.launch {
            vaultRepo.lockVolume(volumeId)
        }
    }

    fun lockAllVaults() {
        viewModelScope.launch {
            vaultRepo.lockAll()
            _statusBanner.value = "All vaults locked"
        }
    }

    fun checkPieces(volumeId: String) {
        viewModelScope.launch {
            _isBusy.value = true
            val res = vaultRepo.scrubVolume(volumeId)
            _isBusy.value = false
            res.onSuccess { count ->
                _statusBanner.value = "Verified $count file chunks"
            }.onFailure { err ->
                _statusBanner.value = err.message ?: "Integrity check failed"
            }
        }
    }

    fun deleteVault(volumeId: String) {
        viewModelScope.launch {
            val res = vaultRepo.deleteVolume(volumeId)
            res.onFailure { err ->
                _statusBanner.value = err.message ?: "Could not delete empty vault"
            }
        }
    }

    fun syncWithDesktop() {
        viewModelScope.launch {
            _isBusy.value = true
            val res = vaultRepo.syncWithDesktop()
            _isBusy.value = false
            res.onSuccess { sr ->
                _statusBanner.value = "Synced with Desktop (${sr.filesUpserted} files updated)"
            }.onFailure { err ->
                _statusBanner.value = err.message ?: "Desktop unreachable"
            }
        }
    }
}
