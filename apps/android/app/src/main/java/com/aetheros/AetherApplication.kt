package com.aetheros

import android.app.Activity
import android.app.Application
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import androidx.core.content.ContextCompat
import androidx.hilt.work.HiltWorkerFactory
import androidx.work.Configuration
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.BiometricVaultKeyStore
import com.aetheros.sync.CameraBackupPreferences
import com.aetheros.sync.CameraBackupWorker
import com.aetheros.sync.PeerHostService
import com.aetheros.sync.PeerSyncWorker
import com.aetheros.sync.TransferNotifications
import dagger.hilt.android.HiltAndroidApp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import javax.inject.Inject

@HiltAndroidApp
class AetherApplication : Application(), Configuration.Provider {

    @Inject
    lateinit var workerFactory: HiltWorkerFactory

    @Inject
    lateinit var biometricKeyStore: BiometricVaultKeyStore

    @Inject
    lateinit var cameraBackupPrefs: CameraBackupPreferences

    @Inject
    lateinit var vaultRepository: VaultRepository

    private val appScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mainHandler = Handler(Looper.getMainLooper())
    private var startedActivities = 0
    private val backgroundLockRunnable = Runnable {
        appScope.launch {
            vaultRepository.lockAllIfInitialized()
        }
    }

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
        registerAutoLockHooks()
    }

    private fun registerAutoLockHooks() {
        ContextCompat.registerReceiver(
            this,
            object : BroadcastReceiver() {
                override fun onReceive(context: Context?, intent: Intent?) {
                    if (intent?.action == Intent.ACTION_SCREEN_OFF) {
                        mainHandler.removeCallbacks(backgroundLockRunnable)
                        appScope.launch {
                            vaultRepository.lockAllIfInitialized()
                        }
                    }
                }
            },
            IntentFilter(Intent.ACTION_SCREEN_OFF),
            ContextCompat.RECEIVER_NOT_EXPORTED
        )

        registerActivityLifecycleCallbacks(object : ActivityLifecycleCallbacks {
            override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) {}
            override fun onActivityResumed(activity: Activity) {}
            override fun onActivityPaused(activity: Activity) {}
            override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) {}
            override fun onActivityDestroyed(activity: Activity) {}

            override fun onActivityStarted(activity: Activity) {
                startedActivities++
                mainHandler.removeCallbacks(backgroundLockRunnable)
            }

            override fun onActivityStopped(activity: Activity) {
                startedActivities = maxOf(0, startedActivities - 1)
                if (startedActivities == 0 && !activity.isChangingConfigurations) {
                    mainHandler.removeCallbacks(backgroundLockRunnable)
                    mainHandler.postDelayed(backgroundLockRunnable, BACKGROUND_LOCK_GRACE_MS)
                }
            }
        })
    }

    companion object {
        private const val BACKGROUND_LOCK_GRACE_MS = 60_000L
    }
}
