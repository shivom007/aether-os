package com.aetheros

import android.app.Application
import androidx.hilt.work.HiltWorkerFactory
import androidx.work.Configuration
import com.aetheros.nativebridge.BiometricVaultKeyStore
import com.aetheros.sync.CameraBackupPreferences
import com.aetheros.sync.CameraBackupWorker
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

    @Inject
    lateinit var cameraBackupPrefs: CameraBackupPreferences

    override val workManagerConfiguration: Configuration
        get() = Configuration.Builder()
            .setWorkerFactory(workerFactory)
            .build()

    override fun onCreate() {
        super.onCreate()
        TransferNotifications.ensureChannels(this)
        PeerSyncWorker.schedulePeriodicSync(this)
        if (cameraBackupPrefs.config.value.enabled) {
            CameraBackupWorker.scheduleWatcher(this)
        }
        if (biometricKeyStore.isPeerHostServiceEnabled) {
            runCatching {
                PeerHostService.start(this)
            }
        }
    }
}
