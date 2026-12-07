package com.aetheros.data

import android.content.Context
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import com.aetheros.nativebridge.AetherEngineJson
import com.aetheros.nativebridge.AetherNativeBridge
import com.aetheros.nativebridge.AndroidKeystoreKeyProvider
import com.aetheros.nativebridge.BiometricVaultKeyStore
import com.aetheros.nativebridge.DesktopStatus
import com.aetheros.nativebridge.EngineActivitySnapshot
import com.aetheros.nativebridge.EngineDirectory
import com.aetheros.nativebridge.EngineFile
import com.aetheros.nativebridge.EngineFolder
import com.aetheros.nativebridge.EngineInfo
import com.aetheros.nativebridge.EngineMediaStream
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.nativebridge.GeneratedPairingCode
import com.aetheros.nativebridge.OAuthAvailability
import com.aetheros.nativebridge.OAuthStatusResult
import com.aetheros.nativebridge.PairResult
import com.aetheros.nativebridge.PairedPeer
import com.aetheros.nativebridge.RecoveryKitResult
import com.aetheros.nativebridge.SyncResult
import com.aetheros.nativebridge.VolumeHealth
import com.aetheros.provider.AetherDocumentsProvider
import com.aetheros.provider.SafMountStore
import com.aetheros.sync.CameraBackupPreferences
import com.aetheros.sync.CameraBackupWorker
import com.aetheros.sync.TransferNotifications
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.withContext
import java.io.File
import java.util.UUID
import java.util.concurrent.atomic.AtomicInteger
import javax.inject.Inject
import javax.inject.Singleton

@Singleton
class VaultRepository @Inject constructor(
    @ApplicationContext private val context: Context,
    private val keyProvider: AndroidKeystoreKeyProvider,
    private val biometricKeyStore: BiometricVaultKeyStore,
    private val safMountStore: SafMountStore,
    private val cameraBackupPrefs: CameraBackupPreferences
) {
    val mountedVolumeIds: StateFlow<Set<String>> = safMountStore.mountedVolumeIds
    private val initLock = Any()
    @Volatile
    private var initialized = false
    private val nextTransferNotifId = AtomicInteger(3100)

    private val _volumes = MutableStateFlow<List<EngineVolume>>(emptyList())
    val volumes: StateFlow<List<EngineVolume>> = _volumes

    private val _providers = MutableStateFlow<List<EngineProvider>>(emptyList())
    val providers: StateFlow<List<EngineProvider>> = _providers

    private val _recentFiles = MutableStateFlow<List<EngineFile>>(emptyList())
    val recentFiles: StateFlow<List<EngineFile>> = _recentFiles

    private val _activity = MutableStateFlow(EngineActivitySnapshot())
    val activity: StateFlow<EngineActivitySnapshot> = _activity

    private val _desktopStatus = MutableStateFlow(DesktopStatus())
    val desktopStatus: StateFlow<DesktopStatus> = _desktopStatus

    private val _pairedPeers = MutableStateFlow<List<PairedPeer>>(emptyList())
    val pairedPeers: StateFlow<List<PairedPeer>> = _pairedPeers

    private val _engineInfo = MutableStateFlow(EngineInfo())
    val engineInfo: StateFlow<EngineInfo> = _engineInfo

    private val _oauthStatus = MutableStateFlow(OAuthStatusResult())
    val oauthStatus: StateFlow<OAuthStatusResult> = _oauthStatus

    private val _oauthAvailability = MutableStateFlow(OAuthAvailability())
    val oauthAvailability: StateFlow<OAuthAvailability> = _oauthAvailability

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error

    fun ensureInitialized() {
        if (initialized) return
        synchronized(initLock) {
            if (initialized) return
            val dbPath = File(context.filesDir, "aether.db").absolutePath
            val localRoot = File(context.filesDir, "local_storage").absolutePath
            val key = keyProvider.getOrCreateWrappingKey()
            val res = AetherEngineJson.parseResult<EngineInfo>(
                AetherNativeBridge.nativeInit(dbPath, localRoot, key, AetherEngineJson.defaultDeviceName())
            )
            res.onSuccess {
                _engineInfo.value = it
                initialized = true
                publishMobilePeerHost()
            }.onFailure {
                _error.value = it.message ?: "Failed to start AetherEngine"
            }
        }
    }

    suspend fun refreshAll(tryPeerSync: Boolean = false) = withContext(Dispatchers.IO) {
        ensureInitialized()
        if (!initialized) return@withContext

        if (tryPeerSync) {
            runCatching {
                publishMobilePeerHost()
                val st = AetherEngineJson.parseResult<DesktopStatus>(
                    AetherNativeBridge.nativeDesktopStatus()
                ).getOrNull()
                val hasPeerProviders = AetherEngineJson.parseWithType<List<EngineProvider>>(
                    AetherNativeBridge.nativeListProviders(),
                    AetherEngineJson.listProvidersType()
                ).getOrElse { emptyList() }.any { it.kind == "peer" }
                if (st?.paired == true || hasPeerProviders) {
                    AetherNativeBridge.nativeSyncWithDesktop()
                }
            }
        }

        reloadAllLocal()
    }

    private fun reloadAllLocal() {
        AetherEngineJson.parseWithType<List<EngineVolume>>(
            AetherNativeBridge.nativeListVolumes(),
            AetherEngineJson.listVolumesType()
        ).onSuccess { _volumes.value = it }

        AetherEngineJson.parseWithType<List<EngineProvider>>(
            AetherNativeBridge.nativeListProviders(),
            AetherEngineJson.listProvidersType()
        ).onSuccess { _providers.value = it }

        AetherEngineJson.parseWithType<List<EngineFile>>(
            AetherNativeBridge.nativeListRecentFiles(12),
            AetherEngineJson.listFilesType()
        ).onSuccess { _recentFiles.value = it }

        AetherEngineJson.parseResult<EngineActivitySnapshot>(
            AetherNativeBridge.nativeSnapshotActivity()
        ).onSuccess { _activity.value = it }

        AetherEngineJson.parseResult<DesktopStatus>(
            AetherNativeBridge.nativeDesktopStatus()
        ).onSuccess { _desktopStatus.value = it }

        AetherEngineJson.parseWithType<List<PairedPeer>>(
            AetherNativeBridge.nativeListPairedPeers(),
            AetherEngineJson.listPairedPeersType()
        ).onSuccess { _pairedPeers.value = it }

        AetherEngineJson.parseResult<EngineInfo>(
            AetherNativeBridge.nativeEngineInfo()
        ).onSuccess { _engineInfo.value = it }

        AetherEngineJson.parseResult<OAuthAvailability>(
            AetherNativeBridge.nativeGetOAuthAvailability()
        ).onSuccess { _oauthAvailability.value = it }
    }

    fun refreshPeerHostFromTailscale() {
        publishMobilePeerHost()
    }

    suspend fun setMobilePeerServerEnabled(enabled: Boolean, allowLan: Boolean = false) =
        withContext(Dispatchers.IO) {
            ensureInitialized()
            if (initialized) {
                AetherNativeBridge.nativeSetMobilePeerServerEnabled(enabled, allowLan)
            }
        }

    fun disableMobilePeerServerNow() {
        if (initialized) {
            runCatching {
                AetherNativeBridge.nativeSetMobilePeerServerEnabled(false, false)
            }
        }
    }

    suspend fun refreshDesktopStatus(): DesktopStatus = withContext(Dispatchers.IO) {
        ensureInitialized()
        val st = AetherEngineJson.parseResult<DesktopStatus>(
            AetherNativeBridge.nativeDesktopStatus()
        ).getOrDefault(DesktopStatus())
        _desktopStatus.value = st
        st
    }

    private fun triggerBackgroundPeerSyncIfOnline() {
        runCatching {
            publishMobilePeerHost()
            val st = AetherEngineJson.parseResult<DesktopStatus>(
                AetherNativeBridge.nativeDesktopStatus()
            ).getOrNull()
            val hasPeerProviders = AetherEngineJson.parseWithType<List<EngineProvider>>(
                AetherNativeBridge.nativeListProviders(),
                AetherEngineJson.listProvidersType()
            ).getOrElse { emptyList() }.any { it.kind == "peer" }
            if (st?.paired == true || hasPeerProviders) {
                AetherNativeBridge.nativeSyncWithDesktop()
            }
        }
    }

    private fun publishMobilePeerHost() {
        runCatching {
            detectDevicePeerHost()?.let { host ->
                AetherNativeBridge.nativeSetMobilePeerHost(host)
            }
        }
    }

    private fun detectDevicePeerHost(): String? {
        var siteLocalFallback: String? = null
        val interfaces = java.net.NetworkInterface.getNetworkInterfaces() ?: return null
        for (iface in java.util.Collections.list(interfaces)) {
            if (!iface.isUp || iface.isLoopback) continue
            for (addr in java.util.Collections.list(iface.inetAddresses)) {
                val ipv4 = addr as? java.net.Inet4Address ?: continue
                if (ipv4.isLoopbackAddress) continue
                val bytes = ipv4.address
                val b0 = bytes[0].toInt() and 0xFF
                val b1 = bytes[1].toInt() and 0xFF
                // Prefer Tailscale CGNAT 100.64.0.0/10
                if (b0 == 100 && (b1 and 0xC0) == 64) {
                    return ipv4.hostAddress
                }
                if (siteLocalFallback == null && ipv4.isSiteLocalAddress) {
                    siteLocalFallback = ipv4.hostAddress
                }
            }
        }
        return siteLocalFallback
    }

    suspend fun createVolume(
        name: String,
        description: String,
        kind: String,
        targetProviderId: Long,
        passphrase: String
    ): Result<EngineVolume> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<EngineVolume>(
            AetherNativeBridge.nativeCreateVolume(name, description, kind, targetProviderId, passphrase)
        )
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    fun hasBiometricKey(volumeId: String): Boolean = biometricKeyStore.hasSavedKey(volumeId)

    fun forgetBiometricKey(volumeId: String) {
        biometricKeyStore.deleteVolumeKey(volumeId)
    }

    suspend fun unlockVolume(volumeId: String, passphrase: String): Result<Boolean> =
        unlockVolumeWithRemember(volumeId, passphrase, rememberBiometric = false)

    suspend fun unlockVolumeWithRemember(
        volumeId: String,
        passphrase: String,
        rememberBiometric: Boolean
    ): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(
            AetherNativeBridge.nativeUnlockVolume(volumeId, passphrase)
        )
        if (res.isSuccess) {
            if (rememberBiometric) {
                AetherNativeBridge.nativeExportVolumeKey(volumeId)?.let { rawKey ->
                    biometricKeyStore.saveVolumeKey(volumeId, rawKey)
                    rawKey.fill(0)
                }
            }
            AetherDocumentsProvider.notifyRootsChanged(context)
            maybeTriggerCameraBackupOnUnlock(volumeId)
            reloadAllLocal()
        }
        res
    }

    fun createBiometricUnwrapCipher(): Result<javax.crypto.Cipher> =
        biometricKeyStore.createUnwrapCipher()

    suspend fun unlockVolumeBiometrically(
        volumeId: String,
        authenticatedCipher: javax.crypto.Cipher
    ): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val rawKey = biometricKeyStore.unwrapVolumeKey(volumeId, authenticatedCipher)
            ?: return@withContext Result.failure(
                IllegalStateException("No hardware-bound biometric key for this vault")
            )
        return@withContext try {
            val res = AetherEngineJson.parseResult<Boolean>(
                AetherNativeBridge.nativeUnlockVolumeWithKey(volumeId, rawKey)
            )
            if (res.isSuccess) {
                AetherDocumentsProvider.notifyRootsChanged(context)
                maybeTriggerCameraBackupOnUnlock(volumeId)
                reloadAllLocal()
            } else {
                biometricKeyStore.deleteVolumeKey(volumeId)
            }
            res
        } finally {
            rawKey.fill(0)
        }
    }

    fun toggleVaultMount(volumeId: String): Boolean {
        val nowMounted = if (safMountStore.isMounted(volumeId)) {
            safMountStore.unmount(volumeId)
            false
        } else {
            safMountStore.mount(volumeId)
            true
        }
        AetherDocumentsProvider.notifyRootsChanged(context)
        return nowMounted
    }

    private fun maybeTriggerCameraBackupOnUnlock(volumeId: String) {
        val cfg = cameraBackupPrefs.config.value
        if (cfg.enabled && cfg.targetVolumeId == volumeId) {
            CameraBackupWorker.runNow(context)
        }
    }

    suspend fun lockVolume(volumeId: String): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(
            AetherNativeBridge.nativeLockVolume(volumeId)
        )
        safMountStore.unmount(volumeId)
        AetherDocumentsProvider.notifyRootsChanged(context)
        reloadAllLocal()
        res
    }

    suspend fun lockAll(): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(AetherNativeBridge.nativeLockAll())
        safMountStore.unmountAll()
        AetherDocumentsProvider.notifyRootsChanged(context)
        reloadAllLocal()
        res
    }

    suspend fun lockAllIfInitialized() {
        if (!initialized) return
        withContext(Dispatchers.IO) {
            runCatching { AetherNativeBridge.nativeLockAll() }
            safMountStore.unmountAll()
            AetherDocumentsProvider.notifyRootsChanged(context)
            reloadAllLocal()
        }
    }

    suspend fun deleteVolume(volumeId: String): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(AetherNativeBridge.nativeDeleteVolume(volumeId))
        if (res.isSuccess) {
            safMountStore.unmount(volumeId)
            AetherDocumentsProvider.notifyRootsChanged(context)
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun scrubVolume(volumeId: String): Result<Int> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Int>(AetherNativeBridge.nativeScrubVolume(volumeId))
        reloadAllLocal()
        res
    }

    suspend fun linkLocalProvider(displayName: String, rootPath: String): Result<EngineProvider> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<EngineProvider>(
            AetherNativeBridge.nativeLinkLocalProvider(displayName, rootPath)
        )
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun linkS3Provider(
        displayName: String,
        kind: String,
        endpointUrl: String,
        region: String,
        bucket: String,
        accessKey: String,
        secretKey: String,
        allowHttp: Boolean
    ): Result<EngineProvider> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<EngineProvider>(
            AetherNativeBridge.nativeLinkS3Provider(
                displayName, kind, endpointUrl, region, bucket, accessKey, secretKey, allowHttp
            )
        )
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun startOAuth(kind: String, clientId: String, clientSecret: String): Result<OAuthStatusResult> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<OAuthStatusResult>(
            AetherNativeBridge.nativeStartOAuth(kind, clientId, clientSecret)
        )
        res.onSuccess { _oauthStatus.value = it }
        res
    }

    suspend fun pollOAuthStatus(): OAuthStatusResult = withContext(Dispatchers.IO) {
        ensureInitialized()
        val st = AetherEngineJson.parseResult<OAuthStatusResult>(
            AetherNativeBridge.nativePollOAuthStatus()
        ).getOrDefault(OAuthStatusResult())
        _oauthStatus.value = st
        if (st.state == "completed") {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        st
    }

    suspend fun probeProviders(): Result<List<EngineProvider>> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseWithType<List<EngineProvider>>(
            AetherNativeBridge.nativeProbeProviders(),
            AetherEngineJson.listProvidersType()
        )
        res.onSuccess { _providers.value = it }
        res
    }

    suspend fun unlinkProvider(providerId: Long): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val beforeVolumeIds = _volumes.value.map { it.id }.toSet()
        val res = AetherEngineJson.parseResult<Boolean>(
            AetherNativeBridge.nativeUnlinkProvider(providerId)
        )
        if (res.isSuccess) {
            reloadAllLocal()
            val afterVolumeIds = _volumes.value.map { it.id }.toSet()
            val removedVolumeIds = beforeVolumeIds - afterVolumeIds
            if (removedVolumeIds.isNotEmpty()) {
                for (vid in removedVolumeIds) {
                    biometricKeyStore.deleteVolumeKey(vid)
                    safMountStore.unmount(vid)
                    if (cameraBackupPrefs.config.value.targetVolumeId == vid) {
                        cameraBackupPrefs.setTargetVolumeId(null)
                    }
                }
                AetherDocumentsProvider.notifyRootsChanged(context)
            }
        }
        res
    }

    suspend fun listDirectory(volumeId: String, parentId: Long?): Result<EngineDirectory> = withContext(Dispatchers.IO) {
        ensureInitialized()
        AetherEngineJson.parseResult(
            AetherNativeBridge.nativeListDirectory(volumeId, parentId ?: -1L)
        )
    }

    suspend fun createFolder(volumeId: String, parentId: Long?, name: String): Result<EngineFolder> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<EngineFolder>(
            AetherNativeBridge.nativeCreateFolder(volumeId, parentId ?: -1L, name)
        )
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun deleteFolder(folderId: Long): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(AetherNativeBridge.nativeDeleteFolder(folderId))
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun deleteFile(fileId: Long): Result<Int> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Int>(AetherNativeBridge.nativeDeleteFile(fileId))
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun uploadUri(volumeId: String, parentId: Long?, uri: Uri): Result<EngineFile> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val resolver = context.contentResolver
        val fileName = queryDisplayName(uri) ?: "upload_${System.currentTimeMillis()}"
        val mime = resolver.getType(uri) ?: guessMime(fileName)
        val stageDir = File(context.cacheDir, "upload_stage/${UUID.randomUUID()}")
        stageDir.mkdirs()
        val tempFile = File(stageDir, File(fileName).name)
        val notifId = nextTransferNotifId.incrementAndGet()

        TransferNotifications.showTransferProgress(
            context,
            notifId,
            "Encrypting & uploading",
            fileName,
            indeterminate = true
        )

        return@withContext try {
            resolver.openInputStream(uri)?.use { input ->
                tempFile.outputStream().use { output ->
                    input.copyTo(output, bufferSize = 256 * 1024)
                }
            } ?: return@withContext Result.failure<EngineFile>(IllegalStateException("Could not open selected file")).also {
                TransferNotifications.finishTransferNotification(context, notifId, "Upload failed", fileName, isError = true)
            }

            val res = AetherEngineJson.parseResult<EngineFile>(
                AetherNativeBridge.nativeUploadFile(
                    volumeId,
                    parentId ?: -1L,
                    tempFile.absolutePath,
                    mime
                )
            )
            if (res.isSuccess) {
                TransferNotifications.finishTransferNotification(context, notifId, "Encrypted upload complete", fileName, isError = false)
                triggerBackgroundPeerSyncIfOnline()
                reloadAllLocal()
            } else {
                TransferNotifications.finishTransferNotification(context, notifId, "Upload failed", res.exceptionOrNull()?.message ?: fileName, isError = true)
            }
            res
        } catch (e: Exception) {
            TransferNotifications.finishTransferNotification(context, notifId, "Upload failed", e.message ?: fileName, isError = true)
            Result.failure(e)
        } finally {
            stageDir.deleteRecursively()
        }
    }

    suspend fun uploadLocalFile(
        volumeId: String,
        parentId: Long?,
        localFile: File,
        mimeType: String,
        deleteSourceAfter: Boolean = true
    ): Result<EngineFile> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val fileName = localFile.name
        val notifId = nextTransferNotifId.incrementAndGet()
        TransferNotifications.showTransferProgress(
            context,
            notifId,
            "Encrypting capture",
            fileName,
            indeterminate = true
        )
        return@withContext try {
            val res = AetherEngineJson.parseResult<EngineFile>(
                AetherNativeBridge.nativeUploadFile(
                    volumeId,
                    parentId ?: -1L,
                    localFile.absolutePath,
                    mimeType
                )
            )
            if (res.isSuccess) {
                TransferNotifications.finishTransferNotification(context, notifId, "Encrypted capture saved", fileName, isError = false)
                triggerBackgroundPeerSyncIfOnline()
                reloadAllLocal()
            } else {
                TransferNotifications.finishTransferNotification(context, notifId, "Capture upload failed", res.exceptionOrNull()?.message ?: fileName, isError = true)
            }
            res
        } catch (e: Exception) {
            TransferNotifications.finishTransferNotification(context, notifId, "Capture upload failed", e.message ?: fileName, isError = true)
            Result.failure(e)
        } finally {
            if (deleteSourceAfter) {
                localFile.delete()
            }
        }
    }

    suspend fun exportFileToUri(fileId: Long, destUri: Uri): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val stageDir = File(context.cacheDir, "download_stage/${UUID.randomUUID()}")
        stageDir.mkdirs()
        val tempFile = File(stageDir, "decrypted.bin")
        val notifId = nextTransferNotifId.incrementAndGet()

        TransferNotifications.showTransferProgress(
            context,
            notifId,
            "Decrypting file",
            "Streaming encrypted shards...",
            indeterminate = true
        )

        return@withContext try {
            val res = AetherEngineJson.parseResult<Boolean>(
                AetherNativeBridge.nativeDownloadFile(fileId, tempFile.absolutePath)
            )
            if (res.isFailure) {
                TransferNotifications.finishTransferNotification(context, notifId, "Download failed", res.exceptionOrNull()?.message ?: "Error", isError = true)
                return@withContext res
            }
            context.contentResolver.openOutputStream(destUri)?.use { out ->
                tempFile.inputStream().use { input ->
                    input.copyTo(out, bufferSize = 256 * 1024)
                }
            } ?: run {
                TransferNotifications.finishTransferNotification(context, notifId, "Download failed", "Could not write destination", isError = true)
                return@withContext Result.failure(IllegalStateException("Could not write destination file"))
            }
            TransferNotifications.finishTransferNotification(context, notifId, "Decrypted download saved", "Saved cleanly", isError = false)
            reloadAllLocal()
            Result.success(true)
        } catch (e: Exception) {
            TransferNotifications.finishTransferNotification(context, notifId, "Download failed", e.message ?: "Error", isError = true)
            Result.failure(e)
        } finally {
            stageDir.deleteRecursively()
        }
    }

    suspend fun loadThumbnail(fileId: Long): ByteArray? = withContext(Dispatchers.IO) {
        ensureInitialized()
        AetherNativeBridge.nativeLoadThumbnail(fileId)
    }

    suspend fun openMediaStream(fileId: Long): Result<EngineMediaStream> = withContext(Dispatchers.IO) {
        ensureInitialized()
        AetherEngineJson.parseResult(AetherNativeBridge.nativeOpenMediaStream(fileId))
    }

    suspend fun closeMediaStream() = withContext(Dispatchers.IO) {
        if (initialized) {
            AetherNativeBridge.nativeCloseMediaStream()
        }
    }

    suspend fun drainJobs(): Result<Int> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Int>(AetherNativeBridge.nativeDrainJobs())
        reloadAllLocal()
        res
    }

    suspend fun retryFailedJobs(): Result<Long> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Long>(AetherNativeBridge.nativeRetryFailedJobs())
        reloadAllLocal()
        res
    }

    suspend fun runGc(): Result<Int> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Int>(AetherNativeBridge.nativeRunGc())
        reloadAllLocal()
        res
    }

    suspend fun pairWithDesktop(pairingCode: String): Result<PairResult> = withContext(Dispatchers.IO) {
        ensureInitialized()
        publishMobilePeerHost()
        val deviceId = keyProvider.getOrCreateDeviceId()
        val deviceName = AetherEngineJson.defaultDeviceName()
        val res = AetherEngineJson.parseResult<PairResult>(
            AetherNativeBridge.nativePairWithDesktop(pairingCode.trim(), deviceId, deviceName)
        )
        if (res.isSuccess) {
            AetherDocumentsProvider.notifyRootsChanged(context)
            reloadAllLocal()
        }
        res
    }

    suspend fun syncWithDesktop(): Result<SyncResult> = withContext(Dispatchers.IO) {
        ensureInitialized()
        publishMobilePeerHost()
        val res = AetherEngineJson.parseResult<SyncResult>(AetherNativeBridge.nativeSyncWithDesktop())
        if (res.isSuccess) {
            AetherDocumentsProvider.notifyRootsChanged(context)
            reloadAllLocal()
        }
        res
    }

    suspend fun unpairDesktop(): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(AetherNativeBridge.nativeUnpairDesktop())
        reloadAllLocal()
        res
    }

    suspend fun generateDevicePairingCode(preferDirect: Boolean): Result<GeneratedPairingCode> = withContext(Dispatchers.IO) {
        ensureInitialized()
        publishMobilePeerHost()
        AetherEngineJson.parseResult(
            AetherNativeBridge.nativeGenerateDevicePairingCode(preferDirect)
        )
    }

    suspend fun revokePairedPeer(deviceId: String): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(AetherNativeBridge.nativeRevokePairedPeer(deviceId))
        reloadAllLocal()
        res
    }

    suspend fun hasRecoveryKit(volumeId: String): Boolean = withContext(Dispatchers.IO) {
        ensureInitialized()
        AetherEngineJson.parseResult<Boolean>(AetherNativeBridge.nativeHasRecoveryKit(volumeId))
            .getOrDefault(false)
    }

    suspend fun generateRecoveryKit(volumeId: String): Result<RecoveryKitResult> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<RecoveryKitResult>(
            AetherNativeBridge.nativeGenerateRecoveryKit(volumeId)
        )
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun recoverVolume(volumeId: String, recoveryKey: String): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(
            AetherNativeBridge.nativeRecoverVolume(volumeId, recoveryKey)
        )
        if (res.isSuccess) {
            AetherDocumentsProvider.notifyRootsChanged(context)
            maybeTriggerCameraBackupOnUnlock(volumeId)
            reloadAllLocal()
        }
        res
    }

    suspend fun getVolumeHealth(volumeId: String): Result<VolumeHealth> = withContext(Dispatchers.IO) {
        ensureInitialized()
        AetherEngineJson.parseResult(AetherNativeBridge.nativeGetVolumeHealth(volumeId))
    }

    suspend fun migrateVolumeStorage(
        volumeId: String,
        kind: String,
        targetProviderId: Long,
        dataShards: Int,
        parityShards: Int
    ): Result<Int> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Int>(
            AetherNativeBridge.nativeMigrateVolumeStorage(volumeId, kind, targetProviderId, dataShards, parityShards)
        )
        if (res.isSuccess) {
            triggerBackgroundPeerSyncIfOnline()
            reloadAllLocal()
        }
        res
    }

    suspend fun setFilePinned(fileId: Long, pinned: Boolean): Result<Boolean> = withContext(Dispatchers.IO) {
        ensureInitialized()
        val res = AetherEngineJson.parseResult<Boolean>(
            AetherNativeBridge.nativeSetFilePinned(fileId, pinned)
        )
        if (res.isSuccess) {
            reloadAllLocal()
        }
        res
    }

    private fun queryDisplayName(uri: Uri): String? {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) return c.getString(idx)
            }
        }
        return null
    }

    private fun guessMime(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        return when (ext) {
            "mp4", "m4v" -> "video/mp4"
            "mov" -> "video/quicktime"
            "mkv" -> "video/matroska"
            "webm" -> "video/webm"
            "mp3" -> "audio/mpeg"
            "wav" -> "audio/wav"
            "flac" -> "audio/flac"
            "ogg" -> "audio/ogg"
            "png" -> "image/png"
            "jpg", "jpeg" -> "image/jpeg"
            "webp" -> "image/webp"
            "gif" -> "image/gif"
            "pdf" -> "application/pdf"
            "txt", "md" -> "text/plain"
            else -> "application/octet-stream"
        }
    }
}
