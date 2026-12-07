package com.aetheros.nativebridge

import com.google.gson.Gson
import com.google.gson.annotations.SerializedName
import com.google.gson.reflect.TypeToken
import java.lang.reflect.Type

data class EngineVolume(
    val id: String = "",
    val name: String = "",
    val description: String = "",
    val kind: String = "single_cloud",
    @SerializedName("crypto_version") val cryptoVersion: Int = 3,
    @SerializedName("data_shards") val dataShards: Int = 1,
    @SerializedName("parity_shards") val parityShards: Int = 0,
    @SerializedName("target_provider_id") val targetProviderId: Long? = null,
    val unlocked: Boolean = false,
    @SerializedName("created_at") val createdAt: String = "",
    @SerializedName("updated_at") val updatedAt: String = ""
) {
    val kindLabel: String
        get() = if (kind == "multi_cloud") "Multi-cloud" else "Single cloud"
}

internal fun providerKindLabel(kind: String?): String = when (kind?.lowercase()) {
    "gdrive" -> "Google Drive"
    "dropbox" -> "Dropbox"
    "s3" -> "Amazon S3 / MinIO"
    "r2" -> "Cloudflare R2"
    "b2" -> "Backblaze B2"
    "azure" -> "Azure Blob"
    "peer" -> "Peer storage (P2P)"
    "local" -> "On-device storage"
    else -> kind ?: "Unknown"
}

data class EngineProvider(
    val id: Long = 0,
    val kind: String = "local",
    @SerializedName("display_name") val displayName: String = "",
    val status: String = "unknown",
    @SerializedName("latency_ms") val latencyMs: Long? = null
) {
    val kindLabel: String
        get() = providerKindLabel(kind)
}

data class EngineFolder(
    val id: Long = 0,
    @SerializedName("volume_id") val volumeId: String = "",
    @SerializedName("parent_id") val parentId: Long? = null,
    val name: String = "",
    @SerializedName("created_at") val createdAt: String = ""
)

data class EngineFile(
    val id: Long = 0,
    @SerializedName("volume_id") val volumeId: String = "",
    @SerializedName("volume_name") val volumeName: String = "",
    @SerializedName("folder_id") val folderId: Long? = null,
    val name: String = "",
    @SerializedName("size_bytes") val sizeBytes: Long = 0,
    @SerializedName("mime_type") val mimeType: String = "application/octet-stream",
    @SerializedName("has_thumbnail") val hasThumbnail: Boolean = false,
    @SerializedName("is_pinned") val isPinned: Boolean = false,
    @SerializedName("conflict_label") val conflictLabel: String? = null,
    @SerializedName("created_at") val createdAt: String = "",
    @SerializedName("updated_at") val updatedAt: String = ""
)

data class EngineDirectory(
    val folders: List<EngineFolder> = emptyList(),
    val files: List<EngineFile> = emptyList()
)

data class EngineTransfer(
    @SerializedName("transfer_id") val transferId: String = "",
    @SerializedName("volume_id") val volumeId: String = "",
    val name: String = "",
    val kind: String = "upload",
    val stage: String = "queued",
    @SerializedName("total_bytes") val totalBytes: Long = 0,
    @SerializedName("completed_bytes") val completedBytes: Long = 0,
    val error: String? = null
)

data class EngineJobCounts(
    val queued: Long = 0,
    val running: Long = 0,
    val completed: Long = 0,
    val failed: Long = 0
)

data class EngineJob(
    val id: Long = 0,
    @SerializedName("job_type") val jobType: String = "",
    val status: String = "",
    val attempts: Int = 0,
    @SerializedName("max_attempts") val maxAttempts: Int = 10,
    @SerializedName("last_error") val lastError: String? = null,
    @SerializedName("created_at") val createdAt: String = ""
)

data class EngineActivitySnapshot(
    val transfers: List<EngineTransfer> = emptyList(),
    @SerializedName("job_counts") val jobCounts: EngineJobCounts = EngineJobCounts(),
    val jobs: List<EngineJob> = emptyList()
)

data class EngineMediaStream(
    val url: String = "",
    @SerializedName("file_name") val fileName: String = "",
    @SerializedName("mime_type") val mimeType: String = "video/mp4",
    @SerializedName("size_bytes") val sizeBytes: Long = 0
)

data class OAuthStatusResult(
    val state: String = "idle",
    val message: String = "",
    @SerializedName("authorize_url") val authorizeUrl: String? = null
)

data class OAuthAvailability(
    @SerializedName("google_drive") val googleDrive: Boolean = false,
    val dropbox: Boolean = false
)

data class PairResult(
    @SerializedName("peer_url") val peerUrl: String = "",
    @SerializedName("desktop_name") val desktopName: String = "",
    @SerializedName("providers_synced") val providersSynced: Int = 0,
    @SerializedName("volumes_synced") val volumesSynced: Int = 0,
    @SerializedName("files_synced") val filesSynced: Int = 0
)

data class SyncResult(
    @SerializedName("providers_synced") val providersSynced: Int = 0,
    @SerializedName("volumes_upserted") val volumesUpserted: Int = 0,
    @SerializedName("folders_upserted") val foldersUpserted: Int = 0,
    @SerializedName("files_upserted") val filesUpserted: Int = 0,
    @SerializedName("tombstones_applied") val tombstonesApplied: Int = 0,
    @SerializedName("server_time") val serverTime: String = ""
)

data class DesktopStatus(
    val paired: Boolean = false,
    @SerializedName("peer_url") val peerUrl: String? = null,
    @SerializedName("device_name") val deviceName: String? = null,
    @SerializedName("last_sync_at") val lastSyncAt: String? = null,
    val online: Boolean = false,
    @SerializedName("latency_ms") val latencyMs: Long? = null
)

data class EngineInfo(
    @SerializedName("db_path") val dbPath: String = "",
    @SerializedName("crypto_version") val cryptoVersion: String = "v3",
    @SerializedName("provider_count") val providerCount: Int = 0,
    @SerializedName("volume_count") val volumeCount: Int = 0,
    @SerializedName("unlocked_count") val unlockedCount: Int = 0
)

data class GeneratedPairingCode(
    @SerializedName("pairing_uri") val pairingUri: String = "",
    @SerializedName("expires_at") val expiresAt: String = "",
    val mode: String = "desktop_delegated",
    @SerializedName("host_name") val hostName: String = ""
)

data class PairedPeer(
    @SerializedName("device_id") val deviceId: String = "",
    @SerializedName("device_name") val deviceName: String = "",
    @SerializedName("last_seen_at") val lastSeenAt: String? = null,
    val revoked: Boolean = false,
    @SerializedName("paired_via") val pairedVia: String? = null
)

data class RecoveryKitResult(
    @SerializedName("recovery_key") val recoveryKey: String = "",
    @SerializedName("volume_name") val volumeName: String = ""
)

data class VolumeProviderUsage(
    @SerializedName("provider_id") val providerId: Long = 0,
    @SerializedName("display_name") val displayName: String = "",
    val kind: String? = null,
    val status: String = "unknown",
    @SerializedName("latency_ms") val latencyMs: Long? = null,
    @SerializedName("total_shards") val totalShards: Int = 0,
    @SerializedName("healthy_shards") val healthyShards: Int = 0,
    @SerializedName("missing_shards") val missingShards: Int = 0,
    @SerializedName("corrupted_shards") val corruptedShards: Int = 0,
    @SerializedName("pending_shards") val pendingShards: Int = 0
) {
    val kindLabel: String
        get() = providerKindLabel(kind)
}

data class VolumeHealth(
    @SerializedName("total_chunks") val totalChunks: Int = 0,
    @SerializedName("at_risk_chunks") val atRiskChunks: Int = 0,
    @SerializedName("total_shards") val totalShards: Int = 0,
    @SerializedName("healthy_shards") val healthyShards: Int = 0,
    @SerializedName("missing_shards") val missingShards: Int = 0,
    @SerializedName("corrupted_shards") val corruptedShards: Int = 0,
    @SerializedName("pending_shards") val pendingShards: Int = 0,
    val providers: List<VolumeProviderUsage> = emptyList()
)

data class SafStreamHandle(
    val handle: Long = 0,
    @SerializedName("file_name") val fileName: String = "",
    @SerializedName("mime_type") val mimeType: String = "application/octet-stream",
    @SerializedName("size_bytes") val sizeBytes: Long = 0
)

data class SafWriteHandle(
    val handle: Long = 0,
    @SerializedName("chunk_size") val chunkSize: Long = 0
)

private data class Envelope<T>(
    val ok: Boolean = false,
    val data: T? = null,
    val error: String? = null
)

object AetherEngineJson {
    private val gson = Gson()

    inline fun <reified T> parseResult(json: String): Result<T> {
        return parseWithType(json, object : TypeToken<Envelope<T>>() {}.type)
    }

    fun <T> parseWithType(json: String, envelopeType: Type): Result<T> {
        return try {
            val env: Envelope<T> = gson.fromJson(json, envelopeType)
            if (env.ok && env.data != null) {
                Result.success(env.data)
            } else {
                Result.failure(IllegalStateException(env.error ?: "Unknown engine error"))
            }
        } catch (e: Exception) {
            Result.failure(IllegalStateException("Malformed engine response: ${e.message}", e))
        }
    }

    fun <T> envelopeType(innerType: Type): Type {
        return TypeToken.getParameterized(Envelope::class.java, innerType).type
    }

    fun listVolumesType(): Type =
        envelopeType<List<EngineVolume>>(TypeToken.getParameterized(List::class.java, EngineVolume::class.java).type)

    fun listProvidersType(): Type =
        envelopeType<List<EngineProvider>>(TypeToken.getParameterized(List::class.java, EngineProvider::class.java).type)

    fun listFilesType(): Type =
        envelopeType<List<EngineFile>>(TypeToken.getParameterized(List::class.java, EngineFile::class.java).type)

    fun listPairedPeersType(): Type =
        envelopeType<List<PairedPeer>>(TypeToken.getParameterized(List::class.java, PairedPeer::class.java).type)

    fun formatDeviceName(manufacturer: String?, model: String?): String {
        val mfg = manufacturer?.trim().orEmpty()
        val mdl = model?.trim().orEmpty()
        val combined = when {
            mfg.isEmpty() && mdl.isEmpty() -> ""
            mfg.isEmpty() -> mdl
            mdl.isEmpty() -> mfg
            mdl.startsWith(mfg, ignoreCase = true) -> mdl
            else -> "$mfg $mdl"
        }
        return combined.ifEmpty { "Aether Android" }
    }

    fun defaultDeviceName(): String =
        formatDeviceName(android.os.Build.MANUFACTURER, android.os.Build.MODEL)
}

object AetherNativeBridge {
    init {
        System.loadLibrary("aether_jni")
    }

    external fun nativeInit(
        dbPath: String,
        defaultLocalRoot: String,
        wrappingKey: ByteArray,
        deviceName: String
    ): String
    external fun nativeListVolumes(): String
    external fun nativeCreateVolume(
        name: String,
        description: String,
        kind: String,
        targetProviderId: Long,
        passphrase: String
    ): String
    external fun nativeUnlockVolume(volumeId: String, passphrase: String): String
    external fun nativeLockVolume(volumeId: String): String
    external fun nativeLockAll(): String
    external fun nativeDeleteVolume(volumeId: String): String
    external fun nativeScrubVolume(volumeId: String): String

    external fun nativeListProviders(): String
    external fun nativeLinkLocalProvider(displayName: String, rootPath: String): String
    external fun nativeLinkS3Provider(
        displayName: String,
        kind: String,
        endpointUrl: String,
        region: String,
        bucket: String,
        accessKey: String,
        secretKey: String,
        allowHttp: Boolean
    ): String
    external fun nativeGetOAuthAvailability(): String
    external fun nativeStartOAuth(kind: String, clientId: String, clientSecret: String): String
    external fun nativePollOAuthStatus(): String
    external fun nativeProbeProviders(): String
    external fun nativeUnlinkProvider(providerId: Long): String

    external fun nativeListDirectory(volumeId: String, parentId: Long): String
    external fun nativeListRecentFiles(limit: Int): String
    external fun nativeCreateFolder(volumeId: String, parentId: Long, name: String): String
    external fun nativeDeleteFolder(folderId: Long): String
    external fun nativeDeleteFile(fileId: Long): String
    external fun nativeUploadFile(
        volumeId: String,
        parentId: Long,
        localPath: String,
        mimeType: String
    ): String
    external fun nativeDownloadFile(fileId: Long, destPath: String): String
    external fun nativeLoadThumbnail(fileId: Long): ByteArray?

    external fun nativeOpenMediaStream(fileId: Long): String
    external fun nativeCloseMediaStream(): String

    external fun nativeSnapshotActivity(): String
    external fun nativeDrainJobs(): String
    external fun nativeRetryFailedJobs(): String
    external fun nativeRunGc(): String

    external fun nativePairWithDesktop(
        pairingCode: String,
        deviceId: String,
        deviceName: String
    ): String
    external fun nativeSyncWithDesktop(): String
    external fun nativeDesktopStatus(): String
    external fun nativeUnpairDesktop(): String
    external fun nativeSetMobilePeerHost(host: String): String
    external fun nativeSetMobilePeerServerEnabled(enabled: Boolean, allowLan: Boolean): String
    external fun nativeEngineInfo(): String

    external fun nativeGenerateDevicePairingCode(preferDirect: Boolean): String
    external fun nativeListPairedPeers(): String
    external fun nativeRevokePairedPeer(deviceId: String): String
    external fun nativeExportVolumeKey(volumeId: String): ByteArray?
    external fun nativeUnlockVolumeWithKey(volumeId: String, rawKey: ByteArray): String
    external fun nativeGenerateRecoveryKit(volumeId: String): String
    external fun nativeHasRecoveryKit(volumeId: String): String
    external fun nativeRecoverVolume(volumeId: String, recoveryKey: String): String
    external fun nativeGetVolumeHealth(volumeId: String): String
    external fun nativeMigrateVolumeStorage(
        volumeId: String,
        kind: String,
        targetProviderId: Long,
        dataShards: Int,
        parityShards: Int
    ): String
    external fun nativeSetFilePinned(fileId: Long, pinned: Boolean): String
    external fun nativeListPinnedFileIds(): String

    external fun nativeOpenSafReadStream(fileId: Long): String
    external fun nativeReadSafStreamRange(handle: Long, offset: Long, length: Int): ByteArray?
    external fun nativeCloseSafReadStream(handle: Long): String

    external fun nativeOpenSafWriteStream(
        volumeId: String,
        parentId: Long,
        fileName: String,
        mimeType: String,
        sizeHint: Long
    ): String

    external fun nativeWriteSafStreamChunk(
        handle: Long,
        offset: Long,
        data: ByteArray,
        length: Int
    ): String

    external fun nativeFinishSafWriteStream(handle: Long, replaceFileId: Long): String
    external fun nativeAbortSafWriteStream(handle: Long): String
}
