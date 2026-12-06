package com.aetheros.nativebridge

import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import dagger.hilt.android.qualifiers.ApplicationContext
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.spec.MGF1ParameterSpec
import javax.crypto.Cipher
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource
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
        ).also { sp ->
            purgeLegacyUnboundEntries(sp)
        }
    }

    private val peerPrefs by lazy {
        context.getSharedPreferences(PEER_PREFS_NAME, Context.MODE_PRIVATE)
    }

    private fun purgeLegacyUnboundEntries(sp: android.content.SharedPreferences) {
        val legacy = sp.all.keys.filter { isLegacyUnauthenticatedKeyName(it) }
        if (legacy.isNotEmpty() || sp.contains(KEY_PEER_HOST_ENABLED)) {
            val ed = sp.edit()
            legacy.forEach { ed.remove(it) }
            ed.remove(KEY_PEER_HOST_ENABLED)
            ed.apply()
        }
    }

    private fun getOrCreateKeystoreRsaKey(): KeyStore.PrivateKeyEntry {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        val existing = ks.getEntry(KEYSTORE_RSA_ALIAS, null) as? KeyStore.PrivateKeyEntry
        if (existing != null) return existing

        val kpg = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_RSA, ANDROID_KEYSTORE)
        val builder = KeyGenParameterSpec.Builder(
            KEYSTORE_RSA_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        )
            .setKeySize(2048)
            .setDigests(KeyProperties.DIGEST_SHA256, KeyProperties.DIGEST_SHA1)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_RSA_OAEP)
            .setUserAuthenticationRequired(true)
            .setInvalidatedByBiometricEnrollment(true)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            builder.setUnlockedDeviceRequired(true)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            builder.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
        } else {
            @Suppress("DEPRECATION")
            builder.setUserAuthenticationValidityDurationSeconds(-1)
        }

        kpg.initialize(builder.build())
        kpg.generateKeyPair()
        return (ks.getEntry(KEYSTORE_RSA_ALIAS, null) as? KeyStore.PrivateKeyEntry)
            ?: throw IllegalStateException("Failed to load generated AndroidKeyStore RSA entry")
    }

    private fun clearAllWrappedVolumeKeys() {
        val all = prefs.all.keys.filter { it.startsWith(VMK_V2_PREFIX) }
        if (all.isNotEmpty()) {
            val ed = prefs.edit()
            all.forEach { ed.remove(it) }
            ed.apply()
        }
        runCatching {
            val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
            if (ks.containsAlias(KEYSTORE_RSA_ALIAS)) {
                ks.deleteEntry(KEYSTORE_RSA_ALIAS)
            }
        }
    }

    fun hasSavedKey(volumeId: String): Boolean =
        !prefs.getString(v2KeyName(volumeId), null).isNullOrBlank()

    fun saveVolumeKey(volumeId: String, rawKey: ByteArray) {
        if (rawKey.size != 32) return
        val entry = getOrCreateKeystoreRsaKey()
        val cipher = Cipher.getInstance(RSA_OAEP_TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, entry.certificate.publicKey, buildOaepSpec())
        val wrapped = cipher.doFinal(rawKey)
        prefs.edit()
            .putString(v2KeyName(volumeId), Base64.encodeToString(wrapped, Base64.NO_WRAP))
            .apply()
    }

    fun createUnwrapCipher(): Result<Cipher> {
        return try {
            val entry = getOrCreateKeystoreRsaKey()
            val cipher = Cipher.getInstance(RSA_OAEP_TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, entry.privateKey, buildOaepSpec())
            Result.success(cipher)
        } catch (_: KeyPermanentlyInvalidatedException) {
            clearAllWrappedVolumeKeys()
            Result.failure(
                IllegalStateException(
                    "Biometric credentials changed on this device. Unlock once with your passphrase to re-enable biometric unlock."
                )
            )
        } catch (e: Exception) {
            Result.failure(IllegalStateException(e.message ?: "Unable to initialize biometric cipher", e))
        }
    }

    fun unwrapVolumeKey(volumeId: String, authenticatedCipher: Cipher): ByteArray? {
        val b64 = prefs.getString(v2KeyName(volumeId), null) ?: return null
        val wrapped = runCatching { Base64.decode(b64, Base64.NO_WRAP) }.getOrNull() ?: return null
        return try {
            val plain = authenticatedCipher.doFinal(wrapped)
            if (plain.size == 32) {
                plain
            } else {
                plain.fill(0)
                null
            }
        } catch (_: Exception) {
            null
        }
    }

    fun deleteVolumeKey(volumeId: String) {
        prefs.edit()
            .remove(v2KeyName(volumeId))
            .remove("vmk_$volumeId")
            .apply()
    }

    var isPeerHostServiceEnabled: Boolean
        get() = peerPrefs.getBoolean(KEY_PEER_HOST_ENABLED, DEFAULT_PEER_HOST_ENABLED)
        set(value) {
            peerPrefs.edit().putBoolean(KEY_PEER_HOST_ENABLED, value).apply()
        }

    private fun v2KeyName(volumeId: String): String = "$VMK_V2_PREFIX$volumeId"

    companion object {
        const val ANDROID_KEYSTORE = "AndroidKeyStore"
        const val KEYSTORE_RSA_ALIAS = "aether_bio_vmk_rsa_v2"
        const val RSA_OAEP_TRANSFORMATION = "RSA/ECB/OAEPWithSHA-256AndMGF1Padding"
        const val PEER_PREFS_NAME = "aether_peer_prefs"
        const val KEY_PEER_HOST_ENABLED = "peer_host_service_enabled"
        const val DEFAULT_PEER_HOST_ENABLED = false
        private const val VMK_V2_PREFIX = "vmk_v2_"

        fun buildOaepSpec(): OAEPParameterSpec =
            OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT)

        fun isLegacyUnauthenticatedKeyName(key: String): Boolean =
            key.startsWith("vmk_") && !key.startsWith(VMK_V2_PREFIX)
    }
}
