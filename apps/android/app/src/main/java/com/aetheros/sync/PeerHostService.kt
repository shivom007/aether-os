package com.aetheros.sync

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.content.ContextCompat
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.BiometricVaultKeyStore
import dagger.hilt.android.AndroidEntryPoint
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import javax.inject.Inject

@AndroidEntryPoint
class PeerHostService : Service() {
    @Inject
    lateinit var vaultRepository: VaultRepository

    @Inject
    lateinit var biometricKeyStore: BiometricVaultKeyStore

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var syncLoopJob: Job? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP || !biometricKeyStore.isPeerHostServiceEnabled) {
            if (intent?.action == ACTION_STOP) {
                biometricKeyStore.isPeerHostServiceEnabled = false
            }
            syncLoopJob?.cancel()
            syncLoopJob = null
            scope.launch {
                runCatching { vaultRepository.setMobilePeerServerEnabled(false) }
            }
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }

        val notif = TransferNotifications.buildPeerHostNotification(
            this,
            "Encrypted P2P peer server active (iroh + TLS :17444)"
        )
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                TransferNotifications.NOTIFICATION_PEER_HOST,
                notif,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            )
        } else {
            startForeground(TransferNotifications.NOTIFICATION_PEER_HOST, notif)
        }

        if (syncLoopJob?.isActive == true) {
            scope.launch {
                vaultRepository.ensureInitialized()
                vaultRepository.refreshPeerHostFromTailscale()
                vaultRepository.setMobilePeerServerEnabled(true)
            }
            return START_STICKY
        }

        syncLoopJob = scope.launch {
            vaultRepository.ensureInitialized()
            vaultRepository.refreshPeerHostFromTailscale()
            vaultRepository.setMobilePeerServerEnabled(true)
            runCatching { vaultRepository.syncWithDesktop() }
            while (isActive) {
                delay(120_000L)
                vaultRepository.refreshPeerHostFromTailscale()
                vaultRepository.syncWithDesktop()
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        syncLoopJob?.cancel()
        syncLoopJob = null
        runCatching { vaultRepository.disableMobilePeerServerNow() }
        scope.cancel()
        super.onDestroy()
    }

    companion object {
        const val ACTION_STOP = "com.aetheros.sync.STOP_PEER_HOST"

        fun start(context: Context) {
            val intent = Intent(context, PeerHostService::class.java)
            ContextCompat.startForegroundService(context, intent)
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, PeerHostService::class.java))
        }
    }
}
