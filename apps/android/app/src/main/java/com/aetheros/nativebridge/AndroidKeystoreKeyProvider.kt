package com.aetheros.nativebridge

import android.content.Context
import android.util.Base64
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import dagger.hilt.android.qualifiers.ApplicationContext
import java.security.SecureRandom
import java.util.UUID
import javax.inject.Inject
import javax.inject.Singleton

@Singleton
class AndroidKeystoreKeyProvider @Inject constructor(
    @ApplicationContext private val context: Context
) {
    private val prefs by lazy {
        val masterKey = MasterKey.Builder(context)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        EncryptedSharedPreferences.create(
            context,
            "aether_keystore_secrets",
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM
        )
    }

    fun getOrCreateWrappingKey(): ByteArray {
        val existing = prefs.getString("wrapping_key_b64", null)
        if (!existing.isNullOrBlank()) {
            val decoded = Base64.decode(existing, Base64.NO_WRAP)
            if (decoded.size == 32) {
                return decoded
            }
        }
        val key = ByteArray(32).also { SecureRandom().nextBytes(it) }
        prefs.edit()
            .putString("wrapping_key_b64", Base64.encodeToString(key, Base64.NO_WRAP))
            .apply()
        return key
    }

    fun getOrCreateDeviceId(): String {
        val existing = prefs.getString("peer_device_id", null)
        if (!existing.isNullOrBlank()) {
            return existing
        }
        val created = UUID.randomUUID().toString()
        prefs.edit().putString("peer_device_id", created).apply()
        return created
    }
}
