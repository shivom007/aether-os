package com.aetheros.sync

import android.content.Context
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.time.Instant
import javax.inject.Inject
import javax.inject.Singleton

data class CameraBackupConfig(
    val enabled: Boolean = false,
    val targetVolumeId: String? = null,
    val backedUpTotal: Int = 0,
    val lastBackupAt: String? = null,
    val lastBackupCount: Int = 0,
    val lastBackupStatus: String = "Off"
)

@Singleton
class CameraBackupPreferences @Inject constructor(
    @ApplicationContext private val context: Context
) {
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val _config = MutableStateFlow(readConfig())
    val config: StateFlow<CameraBackupConfig> = _config

    private fun readConfig(): CameraBackupConfig {
        val keys = prefs.getStringSet(KEY_UPLOADED_KEYS, emptySet()) ?: emptySet()
        return CameraBackupConfig(
            enabled = prefs.getBoolean(KEY_ENABLED, false),
            targetVolumeId = prefs.getString(KEY_TARGET_VOLUME_ID, null),
            backedUpTotal = keys.size,
            lastBackupAt = prefs.getString(KEY_LAST_AT, null),
            lastBackupCount = prefs.getInt(KEY_LAST_COUNT, 0),
            lastBackupStatus = prefs.getString(KEY_LAST_STATUS, "Off") ?: "Off"
        )
    }

    fun setEnabled(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_ENABLED, enabled).apply()
        if (!enabled) {
            prefs.edit().putString(KEY_LAST_STATUS, "Off").apply()
        } else if (prefs.getString(KEY_LAST_STATUS, "Off") == "Off") {
            prefs.edit().putString(KEY_LAST_STATUS, "Ready").apply()
        }
        _config.value = readConfig()
    }

    fun setTargetVolumeId(volumeId: String?) {
        prefs.edit().putString(KEY_TARGET_VOLUME_ID, volumeId).apply()
        _config.value = readConfig()
    }

    fun uploadedMediaKeys(): Set<String> =
        prefs.getStringSet(KEY_UPLOADED_KEYS, emptySet())?.toSet() ?: emptySet()

    @Synchronized
    fun markUploaded(mediaKey: String) {
        val next = uploadedMediaKeys() + mediaKey
        prefs.edit().putStringSet(KEY_UPLOADED_KEYS, next).apply()
        _config.value = readConfig()
    }

    fun recordRunStatus(status: String, uploadedInRun: Int? = null, touchTimestamp: Boolean = false) {
        val editor = prefs.edit().putString(KEY_LAST_STATUS, status)
        if (uploadedInRun != null) {
            editor.putInt(KEY_LAST_COUNT, uploadedInRun)
        }
        if (touchTimestamp) {
            editor.putString(KEY_LAST_AT, Instant.now().toString())
        }
        editor.apply()
        _config.value = readConfig()
    }

    companion object {
        private const val PREFS_NAME = "aether_camera_backup"
        private const val KEY_ENABLED = "enabled"
        private const val KEY_TARGET_VOLUME_ID = "target_volume_id"
        private const val KEY_UPLOADED_KEYS = "uploaded_media_keys"
        private const val KEY_LAST_AT = "last_backup_at"
        private const val KEY_LAST_COUNT = "last_backup_count"
        private const val KEY_LAST_STATUS = "last_backup_status"
    }
}
