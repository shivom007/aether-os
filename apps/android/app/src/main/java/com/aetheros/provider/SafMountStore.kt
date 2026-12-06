package com.aetheros.provider

import android.content.Context
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import javax.inject.Inject
import javax.inject.Singleton

@Singleton
class SafMountStore @Inject constructor(
    @ApplicationContext private val context: Context
) {
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val _mountedVolumeIds = MutableStateFlow(readSet())
    val mountedVolumeIds: StateFlow<Set<String>> = _mountedVolumeIds

    private fun readSet(): Set<String> =
        prefs.getStringSet(KEY_MOUNTED_IDS, emptySet())?.toSet() ?: emptySet()

    fun isMounted(volumeId: String): Boolean = _mountedVolumeIds.value.contains(volumeId)

    fun mount(volumeId: String) {
        val next = readSet() + volumeId
        prefs.edit().putStringSet(KEY_MOUNTED_IDS, next).apply()
        _mountedVolumeIds.value = next
    }

    fun unmount(volumeId: String) {
        val cur = readSet()
        if (!cur.contains(volumeId)) return
        val next = cur - volumeId
        prefs.edit().putStringSet(KEY_MOUNTED_IDS, next).apply()
        _mountedVolumeIds.value = next
    }

    fun unmountAll() {
        prefs.edit().remove(KEY_MOUNTED_IDS).apply()
        _mountedVolumeIds.value = emptySet()
    }

    companion object {
        private const val PREFS_NAME = "aether_saf_mounts"
        private const val KEY_MOUNTED_IDS = "mounted_volume_ids"

        fun isMounted(context: Context, volumeId: String): Boolean {
            val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            return prefs.getStringSet(KEY_MOUNTED_IDS, emptySet())?.contains(volumeId) == true
        }
    }
}
