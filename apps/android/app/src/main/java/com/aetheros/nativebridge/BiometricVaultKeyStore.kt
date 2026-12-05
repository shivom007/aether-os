package com.aetheros.nativebridge

import android.content.Context
import android.util.Base64
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import dagger.hilt.android.qualifiers.ApplicationContext
import javax.inject.Inject
import javax.inject.Singleton

@Singleton
class BiometricVaultKeyStore @Inject constructor(
    @ApplicationContext private val context: Context
) {
    private val prefs by lazy {
        val masterKey = MasterKey.Builder(context)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        EncryptedSharedPreferences.create(
            context,
            "aether_biometric_vmk_store",
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM
        )
    }

    fun hasSavedKey(volumeId: String): Boolean =
        !prefs.getString(keyName(volumeId), null).isNullOrBlank()

    fun saveVolumeKey(volumeId: String, rawKey: ByteArray) {
        if (rawKey.size != 32) return
        prefs.edit()
            .putString(keyName(volumeId), Base64.encodeToString(rawKey, Base64.NO_WRAP))
            .apply()
    }

    fun loadVolumeKey(volumeId: String): ByteArray? {
        val b64 = prefs.getString(keyName(volumeId), null) ?: return null
        val decoded = Base64.decode(b64, Base64.NO_WRAP)
        return if (decoded.size == 32) decoded else null
    }

    fun deleteVolumeKey(volumeId: String) {
        prefs.edit().remove(keyName(volumeId)).apply()
    }

    var isPeerHostServiceEnabled: Boolean
        get() = prefs.getBoolean("peer_host_service_enabled", false)
        set(value) {
            prefs.edit().putBoolean("peer_host_service_enabled", value).apply()
        }

    private fun keyName(volumeId: String): String = "vmk_$volumeId"
}
