package com.aetheros.ui.screens

import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.aetheros.data.VaultRepository
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import javax.inject.Inject

data class Breadcrumb(val id: Long?, val name: String)

sealed class AetherItem {
    abstract val id: Long
    abstract val name: String

    data class Folder(
        override val id: Long,
        override val name: String
    ) : AetherItem()

    data class File(
        override val id: Long,
        override val name: String,
        val sizeBytes: Long,
        val size: String,
        val mimeType: String,
        val hasThumbnail: Boolean,
        val isPinned: Boolean = false,
        val conflictLabel: String? = null
    ) : AetherItem() {
        val isVideoOrAudio: Boolean
            get() = mimeType.startsWith("video/") ||
                mimeType.startsWith("audio/") ||
                listOf(".mp4", ".m4v", ".mov", ".mkv", ".webm", ".mp3", ".wav", ".flac", ".m4a")
                    .any { name.lowercase().endsWith(it) }

        val isImage: Boolean
            get() = mimeType.startsWith("image/") ||
                listOf(".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp")
                    .any { name.lowercase().endsWith(it) }
    }
}

@HiltViewModel
class FileBrowserViewModel @Inject constructor(
    private val vaultRepo: VaultRepository,
    savedStateHandle: SavedStateHandle
) : ViewModel() {

    val volumeId: String = checkNotNull(savedStateHandle["volumeId"])

    private val _vaultName = MutableStateFlow("Vault")
    val vaultName: StateFlow<String> = _vaultName

    private val _vaultKind = MutableStateFlow("Single cloud")
    val vaultKind: StateFlow<String> = _vaultKind

    private val _isUnlocked = MutableStateFlow(false)
    val isUnlocked: StateFlow<Boolean> = _isUnlocked

    private val _items = MutableStateFlow<List<AetherItem>>(emptyList())
    val items: StateFlow<List<AetherItem>> = _items

    private val _thumbnails = MutableStateFlow<Map<Long, ImageBitmap>>(emptyMap())
    val thumbnails: StateFlow<Map<Long, ImageBitmap>> = _thumbnails

    private val _isLoading = MutableStateFlow(false)
    val isLoading: StateFlow<Boolean> = _isLoading

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error

    private val _statusBanner = MutableStateFlow<String?>(null)
    val statusBanner: StateFlow<String?> = _statusBanner

    private val _path = MutableStateFlow<List<Breadcrumb>>(listOf(Breadcrumb(null, "Root")))
    val path: StateFlow<List<Breadcrumb>> = _path

    private val _previewImage = MutableStateFlow<Pair<String, ImageBitmap>?>(null)
    val previewImage: StateFlow<Pair<String, ImageBitmap>?> = _previewImage

    init {
        refreshLockState()
    }

    fun refreshLockState() {
        viewModelScope.launch {
            vaultRepo.refreshAll()
            val vol = vaultRepo.volumes.value.firstOrNull { it.id == volumeId }
            if (vol != null) {
                _vaultName.value = vol.name
                _vaultKind.value = vol.kindLabel
                _isUnlocked.value = vol.unlocked
                if (vol.unlocked) {
                    loadItems()
                }
            }
        }
    }

    fun hasBiometricKey(): Boolean = vaultRepo.hasBiometricKey(volumeId)

    fun createBiometricUnwrapCipher(): Result<javax.crypto.Cipher> =
        vaultRepo.createBiometricUnwrapCipher()

    fun reportError(message: String) {
        _error.value = message
    }

    fun unlockVault(passphrase: String, rememberBiometric: Boolean = false) {
        viewModelScope.launch {
            _isLoading.value = true
            _error.value = null
            val res = vaultRepo.unlockVolumeWithRemember(volumeId, passphrase, rememberBiometric)
            _isLoading.value = false
            res.onSuccess {
                _isUnlocked.value = true
                loadItems()
            }.onFailure { err ->
                _error.value = err.message ?: "Incorrect passphrase"
            }
        }
    }

    fun unlockBiometrically(
        authenticatedCipher: javax.crypto.Cipher,
        onSuccess: () -> Unit = {}
    ) {
        viewModelScope.launch {
            _isLoading.value = true
            _error.value = null
            val res = vaultRepo.unlockVolumeBiometrically(volumeId, authenticatedCipher)
            _isLoading.value = false
            res.onSuccess {
                _isUnlocked.value = true
                loadItems()
                onSuccess()
            }.onFailure { err ->
                _error.value = err.message ?: "Biometric unlock failed"
            }
        }
    }

    fun lockVault() {
        viewModelScope.launch {
            vaultRepo.lockVolume(volumeId)
            _isUnlocked.value = false
            _items.value = emptyList()
            _thumbnails.value = emptyMap()
        }
    }

    fun toggleFilePinned(file: AetherItem.File) {
        viewModelScope.launch {
            _isLoading.value = true
            val res = vaultRepo.setFilePinned(file.id, !file.isPinned)
            _isLoading.value = false
            res.onSuccess { nowPinned ->
                _statusBanner.value = if (nowPinned) {
                    "Pinned \"${file.name}\" for offline access"
                } else {
                    "Removed offline pin for \"${file.name}\""
                }
                loadItems()
            }.onFailure { err ->
                _error.value = err.message ?: "Failed to update offline pin"
            }
        }
    }

    fun loadItems() {
        viewModelScope.launch {
            if (!_isUnlocked.value) return@launch
            _isLoading.value = true
            _error.value = null
            val currentFolderId = _path.value.last().id
            val res = vaultRepo.listDirectory(volumeId, currentFolderId)
            _isLoading.value = false
            res.onSuccess { dir ->
                val folders = dir.folders.map { AetherItem.Folder(it.id, it.name) }
                val files = dir.files.map {
                    AetherItem.File(
                        id = it.id,
                        name = it.name,
                        sizeBytes = it.sizeBytes,
                        size = formatBytes(it.sizeBytes),
                        mimeType = it.mimeType,
                        hasThumbnail = it.hasThumbnail,
                        isPinned = it.isPinned,
                        conflictLabel = it.conflictLabel
                    )
                }
                _items.value = folders + files
                files.filter { it.hasThumbnail && !_thumbnails.value.containsKey(it.id) }
                    .take(24)
                    .forEach { file -> loadThumbnailAsync(file.id) }
            }.onFailure { err ->
                _error.value = err.message ?: "Could not load directory"
            }
        }
    }

    private fun loadThumbnailAsync(fileId: Long) {
        viewModelScope.launch {
            val bytes = vaultRepo.loadThumbnail(fileId) ?: return@launch
            val bmp = withContext(Dispatchers.Default) {
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
            } ?: return@launch
            _thumbnails.value = _thumbnails.value + (fileId to bmp)
        }
    }

    fun enterFolder(folder: AetherItem.Folder) {
        _path.value = _path.value + Breadcrumb(folder.id, folder.name)
        loadItems()
    }

    fun navigateToBreadcrumb(index: Int) {
        if (index < _path.value.size) {
            _path.value = _path.value.take(index + 1)
            loadItems()
        }
    }

    fun navigateUp(): Boolean {
        if (_path.value.size > 1) {
            _path.value = _path.value.dropLast(1)
            loadItems()
            return true
        }
        return false
    }

    fun createFolder(name: String) {
        val clean = name.trim()
        if (clean.isEmpty()) return
        viewModelScope.launch {
            val res = vaultRepo.createFolder(volumeId, _path.value.last().id, clean)
            res.onSuccess {
                loadItems()
            }.onFailure { err ->
                _error.value = err.message ?: "Could not create folder"
            }
        }
    }

    fun uploadFile(uri: Uri) {
        viewModelScope.launch {
            _statusBanner.value = "Encrypting and uploading..."
            _error.value = null
            val res = vaultRepo.uploadUri(volumeId, _path.value.last().id, uri)
            res.onSuccess { file ->
                _statusBanner.value = "Encrypted & uploaded \"${file.name}\""
                loadItems()
            }.onFailure { err ->
                _statusBanner.value = null
                _error.value = err.message ?: "Upload failed"
            }
        }
    }

    fun uploadCapturedFile(file: File, mimeType: String) {
        viewModelScope.launch {
            _statusBanner.value = "Encrypting capture..."
            _error.value = null
            val res = vaultRepo.uploadLocalFile(
                volumeId = volumeId,
                parentId = _path.value.last().id,
                localFile = file,
                mimeType = mimeType,
                deleteSourceAfter = true
            )
            res.onSuccess { saved ->
                _statusBanner.value = "Encrypted capture saved as \"${saved.name}\""
                loadItems()
            }.onFailure { err ->
                _statusBanner.value = null
                _error.value = err.message ?: "Capture upload failed"
            }
        }
    }

    fun exportDecryptedFile(file: AetherItem.File, destUri: Uri) {
        viewModelScope.launch {
            _statusBanner.value = "Decrypting \"${file.name}\"..."
            _error.value = null
            val res = vaultRepo.exportFileToUri(file.id, destUri)
            res.onSuccess {
                _statusBanner.value = "Saved decrypted copy of \"${file.name}\""
            }.onFailure { err ->
                _statusBanner.value = null
                _error.value = err.message ?: "Download failed"
            }
        }
    }

    fun previewImageFile(context: Context, file: AetherItem.File) {
        viewModelScope.launch {
            _statusBanner.value = "Decrypting preview..."
            val stageDir = File(context.cacheDir, "img_preview")
            stageDir.mkdirs()
            val outFile = File(stageDir, file.name)
            val res = withContext(Dispatchers.IO) {
                com.aetheros.nativebridge.AetherEngineJson.parseResult<Boolean>(
                    com.aetheros.nativebridge.AetherNativeBridge.nativeDownloadFile(file.id, outFile.absolutePath)
                )
            }
            _statusBanner.value = null
            if (res.isSuccess && outFile.exists()) {
                val bmp = withContext(Dispatchers.Default) {
                    BitmapFactory.decodeFile(outFile.absolutePath)?.asImageBitmap()
                }
                outFile.delete()
                if (bmp != null) {
                    _previewImage.value = file.name to bmp
                } else {
                    _error.value = "Could not decode image"
                }
            } else {
                _error.value = res.exceptionOrNull()?.message ?: "Could not decrypt image"
            }
        }
    }

    fun closeImagePreview() {
        _previewImage.value = null
    }

    fun deleteItem(item: AetherItem) {
        viewModelScope.launch {
            val res = when (item) {
                is AetherItem.Folder -> vaultRepo.deleteFolder(item.id)
                is AetherItem.File -> vaultRepo.deleteFile(item.id)
            }
            res.onSuccess {
                _statusBanner.value = "Deleted \"${item.name}\""
                loadItems()
            }.onFailure { err ->
                _error.value = err.message ?: "Could not delete item"
            }
        }
    }

    fun dismissBanner() {
        _statusBanner.value = null
    }

    private fun formatBytes(bytes: Long): String {
        return when {
            bytes < 1024 -> "$bytes B"
            bytes < 1024 * 1024 -> "${bytes / 1024} KB"
            bytes < 1024L * 1024 * 1024 -> String.format("%.1f MB", bytes / (1024.0 * 1024.0))
            else -> String.format("%.2f GB", bytes / (1024.0 * 1024.0 * 1024.0))
        }
    }
}
