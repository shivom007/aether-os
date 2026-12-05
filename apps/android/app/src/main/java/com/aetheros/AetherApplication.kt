package com.aetheros

import android.app.Application
import androidx.hilt.work.HiltWorkerFactory
import androidx.work.Configuration
import com.aetheros.nativebridge.BiometricVaultKeyStore
import com.aetheros.sync.PeerHostService
import com.aetheros.sync.PeerSyncWorker
import com.aetheros.sync.TransferNotifications
import dagger.hilt.android.HiltAndroidApp
import javax.inject.Inject

@HiltAndroidApp
class AetherApplication : Application(), Configuration.Provider {

    @Inject
    lateinit var workerFactory: HiltWorkerFactory

    @Inject
    lateinit var biometricKeyStore: BiometricVaultKeyStore

    override val workManagerConfiguration: Configuration
        get() = Configuration.Builder()
            .setWorkerFactory(workerFactory)
            .build()

    override fun onCreate() {
        super.onCreate()
        TransferNotifications.ensureChannels(this)
        PeerSyncWorker.schedulePeriodicSync(this)
        if (biometricKeyStore.isPeerHostServiceEnabled) {
            try {
                PeerHostService.start(this)
            } catch (_: Exception) {
                biometricKeyStore.isPeerHostServiceEnabled = false
            }
        }
    }
}
