package com.aetheros.ui.screens

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.DesktopStatus
import com.aetheros.nativebridge.EngineFile
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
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

    private val _isBusy = MutableStateFlow(false)
    val isBusy: StateFlow<Boolean> = _isBusy

    private val _dialogError = MutableStateFlow<String?>(null)
    val dialogError: StateFlow<String?> = _dialogError

    private val _statusBanner = MutableStateFlow<String?>(null)
    val statusBanner: StateFlow<String?> = _statusBanner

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

    fun unlockVault(volumeId: String, passphrase: String, onSuccess: () -> Unit) {
        viewModelScope.launch {
            _isBusy.value = true
            _dialogError.value = null
            val res = vaultRepo.unlockVolume(volumeId, passphrase)
            _isBusy.value = false
            res.onSuccess {
                onSuccess()
            }.onFailure { err ->
                _dialogError.value = err.message ?: "Incorrect passphrase"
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
