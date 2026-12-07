package com.aetheros.ui.screens

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.OAuthAvailability
import com.aetheros.nativebridge.OAuthStatusResult
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

@HiltViewModel
class ProvidersViewModel @Inject constructor(
    private val vaultRepo: VaultRepository
) : ViewModel() {

    val providers: StateFlow<List<EngineProvider>> = vaultRepo.providers
    val oauthStatus: StateFlow<OAuthStatusResult> = vaultRepo.oauthStatus
    val oauthAvailability: StateFlow<OAuthAvailability> = vaultRepo.oauthAvailability

    private val _isBusy = MutableStateFlow(false)
    val isBusy: StateFlow<Boolean> = _isBusy

    private val _message = MutableStateFlow<String?>(null)
    val message: StateFlow<String?> = _message

    init {
        viewModelScope.launch {
            vaultRepo.refreshAll()
        }
    }

    fun clearMessage() {
        _message.value = null
    }

    fun probeHealth() {
        viewModelScope.launch {
            _isBusy.value = true
            val res = vaultRepo.probeProviders()
            _isBusy.value = false
            res.onSuccess {
                _message.value = "Provider health check complete"
            }.onFailure { err ->
                _message.value = err.message ?: "Health check failed"
            }
        }
    }

    fun linkLocal(displayName: String, rootPath: String) {
        viewModelScope.launch {
            _isBusy.value = true
            val res = vaultRepo.linkLocalProvider(displayName, rootPath)
            _isBusy.value = false
            res.onSuccess {
                _message.value = "Added \"${it.displayName}\""
            }.onFailure { err ->
                _message.value = err.message ?: "Failed to add local folder"
            }
        }
    }

    fun linkS3(
        displayName: String,
        kind: String,
        endpointUrl: String,
        region: String,
        bucket: String,
        accessKey: String,
        secretKey: String,
        allowHttp: Boolean
    ) {
        viewModelScope.launch {
            _isBusy.value = true
            val res = vaultRepo.linkS3Provider(
                displayName, kind, endpointUrl, region, bucket, accessKey, secretKey, allowHttp
            )
            _isBusy.value = false
            res.onSuccess {
                _message.value = "Linked \"${it.displayName}\""
            }.onFailure { err ->
                _message.value = err.message ?: "Failed to link bucket"
            }
        }
    }

    fun startOAuth(
        kind: String,
        clientId: String,
        clientSecret: String,
        onOpenUrl: (String) -> Unit
    ) {
        viewModelScope.launch {
            _isBusy.value = true
            val res = vaultRepo.startOAuth(kind, clientId, clientSecret)
            _isBusy.value = false
            res.onSuccess { st ->
                st.authorizeUrl?.let(onOpenUrl)
                pollUntilDone()
            }.onFailure { err ->
                _message.value = err.message ?: "Could not start sign-in"
            }
        }
    }

    private fun pollUntilDone() {
        viewModelScope.launch {
            repeat(90) {
                delay(1500)
                val st = vaultRepo.pollOAuthStatus()
                if (st.state == "completed") {
                    _message.value = st.message
                    return@launch
                } else if (st.state == "failed") {
                    _message.value = st.message
                    return@launch
                }
            }
        }
    }

    fun unlinkProvider(providerId: Long) {
        viewModelScope.launch {
            val res = vaultRepo.unlinkProvider(providerId)
            res.onFailure { err ->
                _message.value = err.message ?: "Provider is in use by an active vault"
            }
        }
    }
}
