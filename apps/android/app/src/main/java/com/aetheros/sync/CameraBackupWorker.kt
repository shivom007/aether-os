package com.aetheros.sync

import android.Manifest
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import androidx.core.content.ContextCompat
import androidx.hilt.work.HiltWorker
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.aetheros.data.VaultRepository
import dagger.assisted.Assisted
import dagger.assisted.AssistedInject
import java.util.concurrent.TimeUnit

@HiltWorker
class CameraBackupWorker @AssistedInject constructor(
    @Assisted appContext: Context,
    @Assisted params: WorkerParameters,
    private val vaultRepository: VaultRepository,
    private val prefs: CameraBackupPreferences
) : CoroutineWorker(appContext, params) {

    override suspend fun doWork(): Result {
        val cfg = prefs.config.value
        val targetVolumeId = cfg.targetVolumeId
        if (!cfg.enabled || targetVolumeId.isNullOrBlank()) {
            return Result.success()
        }

        if (!hasMediaPermission(applicationContext)) {
            prefs.recordRunStatus("Media permission required")
            return Result.success()
        }

        vaultRepository.ensureInitialized()
        vaultRepository.refreshAll()
        val vault = vaultRepository.volumes.value.firstOrNull { it.id == targetVolumeId }
        if (vault == null) {
            prefs.recordRunStatus("Target vault not found")
            return Result.success()
        }
        if (!vault.unlocked) {
            prefs.recordRunStatus("Waiting for \"${vault.name}\" to unlock")
            scheduleWatcher(applicationContext)
            return Result.success()
        }

        val folderId = ensureCameraUploadsFolder(targetVolumeId)
        val existingKeys = prefs.uploadedMediaKeys()
        val pending = collectNewCameraMedia(applicationContext, existingKeys, maxItems = 40)
        if (pending.isEmpty()) {
            prefs.recordRunStatus("Up to date", uploadedInRun = 0, touchTimestamp = true)
            scheduleWatcher(applicationContext)
            return Result.success()
        }

        var uploadedCount = 0
        for ((mediaKey, uri) in pending) {
            val res = vaultRepository.uploadUri(targetVolumeId, folderId, uri)
            if (res.isSuccess) {
                prefs.markUploaded(mediaKey)
                uploadedCount++
            }
        }
        prefs.recordRunStatus(
            status = if (uploadedCount > 0) "Backed up $uploadedCount new item(s)" else "Backup finished",
            uploadedInRun = uploadedCount,
            touchTimestamp = true
        )
        scheduleWatcher(applicationContext)
        return Result.success()
    }

    private suspend fun ensureCameraUploadsFolder(volumeId: String): Long? {
        val dirRes = vaultRepository.listDirectory(volumeId, null)
        val existing = dirRes.getOrNull()?.folders?.firstOrNull {
            it.name.equals(CAMERA_FOLDER_NAME, ignoreCase = true)
        }
        if (existing != null) return existing.id
        return vaultRepository.createFolder(volumeId, null, CAMERA_FOLDER_NAME).getOrNull()?.id
    }

    private fun collectNewCameraMedia(
        context: Context,
        alreadyUploaded: Set<String>,
        maxItems: Int
    ): List<Pair<String, Uri>> {
        val results = mutableListOf<Pair<String, Uri>>()
        val remaining = maxItems
        results += queryMediaCollection(
            context = context,
            collectionUri = MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
            keyPrefix = "img",
            alreadyUploaded = alreadyUploaded,
            limit = remaining
        )
        if (results.size < maxItems) {
            results += queryMediaCollection(
                context = context,
                collectionUri = MediaStore.Video.Media.EXTERNAL_CONTENT_URI,
                keyPrefix = "vid",
                alreadyUploaded = alreadyUploaded,
                limit = maxItems - results.size
            )
        }
        return results
    }

    private fun queryMediaCollection(
        context: Context,
        collectionUri: Uri,
        keyPrefix: String,
        alreadyUploaded: Set<String>,
        limit: Int
    ): List<Pair<String, Uri>> {
        if (limit <= 0) return emptyList()
        val out = mutableListOf<Pair<String, Uri>>()
        val selection: String
        val selectionArgs: Array<String>
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            selection = "${MediaStore.MediaColumns.RELATIVE_PATH} LIKE ?"
            selectionArgs = arrayOf("DCIM/Camera%")
        } else {
            @Suppress("DEPRECATION")
            selection = "${MediaStore.MediaColumns.DATA} LIKE ?"
            selectionArgs = arrayOf("%/DCIM/Camera/%")
        }
        val projection = arrayOf(MediaStore.MediaColumns._ID)
        val sortOrder = "${MediaStore.MediaColumns.DATE_ADDED} DESC"
        context.contentResolver.query(collectionUri, projection, selection, selectionArgs, sortOrder)
            ?.use { cursor ->
                val idIdx = cursor.getColumnIndexOrThrow(MediaStore.MediaColumns._ID)
                while (cursor.moveToNext() && out.size < limit) {
                    val id = cursor.getLong(idIdx)
                    val key = "$keyPrefix:$id"
                    if (!alreadyUploaded.contains(key)) {
                        out += key to ContentUris.withAppendedId(collectionUri, id)
                    }
                }
            }
        return out
    }

    companion object {
        private const val CAMERA_FOLDER_NAME = "Camera Uploads"
        private const val WATCHER_WORK_NAME = "aether_camera_backup_watcher"
        private const val PERIODIC_WORK_NAME = "aether_camera_backup_periodic"
        private const val IMMEDIATE_WORK_NAME = "aether_camera_backup_now"

        fun requiredMediaPermissions(): Array<String> {
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                arrayOf(
                    Manifest.permission.READ_MEDIA_IMAGES,
                    Manifest.permission.READ_MEDIA_VIDEO
                )
            } else {
                arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE)
            }
        }

        fun hasMediaPermission(context: Context): Boolean {
            return requiredMediaPermissions().any { perm ->
                ContextCompat.checkSelfPermission(context, perm) == PackageManager.PERMISSION_GRANTED
            }
        }

        fun scheduleWatcher(context: Context) {
            val wm = WorkManager.getInstance(context)
            val constraints = Constraints.Builder()
                .addContentUriTrigger(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true)
                .addContentUriTrigger(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, true)
                .setTriggerContentUpdateDelay(2, TimeUnit.SECONDS)
                .setTriggerContentMaxDelay(10, TimeUnit.SECONDS)
                .build()
            val triggerReq = OneTimeWorkRequestBuilder<CameraBackupWorker>()
                .setConstraints(constraints)
                .build()
            wm.enqueueUniqueWork(WATCHER_WORK_NAME, ExistingWorkPolicy.REPLACE, triggerReq)

            val periodicReq = PeriodicWorkRequestBuilder<CameraBackupWorker>(15, TimeUnit.MINUTES)
                .build()
            wm.enqueueUniquePeriodicWork(PERIODIC_WORK_NAME, ExistingPeriodicWorkPolicy.KEEP, periodicReq)
        }

        fun runNow(context: Context) {
            val req = OneTimeWorkRequestBuilder<CameraBackupWorker>().build()
            WorkManager.getInstance(context).enqueueUniqueWork(
                IMMEDIATE_WORK_NAME,
                ExistingWorkPolicy.REPLACE,
                req
            )
        }

        fun cancel(context: Context) {
            val wm = WorkManager.getInstance(context)
            wm.cancelUniqueWork(WATCHER_WORK_NAME)
            wm.cancelUniqueWork(IMMEDIATE_WORK_NAME)
            wm.cancelUniqueWork(PERIODIC_WORK_NAME)
        }

        fun queryBackedUpMediaUris(context: Context, uploadedKeys: Set<String>): List<Uri> {
            if (uploadedKeys.isEmpty()) return emptyList()
            val uris = mutableListOf<Uri>()
            for (key in uploadedKeys) {
                val (prefix, rawId) = key.split(":", limit = 2).let {
                    if (it.size == 2) it[0] to it[1].toLongOrNull() else continue
                }
                val id = rawId ?: continue
                val base = when (prefix) {
                    "img" -> MediaStore.Images.Media.EXTERNAL_CONTENT_URI
                    "vid" -> MediaStore.Video.Media.EXTERNAL_CONTENT_URI
                    else -> continue
                }
                val uri = ContentUris.withAppendedId(base, id)
                val exists = runCatching {
                    context.contentResolver.query(
                        uri,
                        arrayOf(MediaStore.MediaColumns._ID),
                        null,
                        null,
                        null
                    )?.use { it.moveToFirst() } ?: false
                }.getOrDefault(false)
                if (exists) {
                    uris += uri
                }
            }
            return uris
        }
    }
}
