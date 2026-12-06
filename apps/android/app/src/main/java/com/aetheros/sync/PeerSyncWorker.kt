package com.aetheros.sync

import android.content.Context
import androidx.hilt.work.HiltWorker
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.aetheros.data.VaultRepository
import dagger.assisted.Assisted
import dagger.assisted.AssistedInject
import java.util.concurrent.TimeUnit

@HiltWorker
class PeerSyncWorker @AssistedInject constructor(
    @Assisted appContext: Context,
    @Assisted params: WorkerParameters,
    private val vaultRepository: VaultRepository
) : CoroutineWorker(appContext, params) {

    override suspend fun doWork(): Result {
        vaultRepository.ensureInitialized()
        vaultRepository.refreshPeerHostFromTailscale()
        vaultRepository.refreshAll()
        val status = vaultRepository.refreshDesktopStatus()
        val hasPeerProviders = vaultRepository.providers.value.any { it.kind == "peer" }
        if (!status.paired && !hasPeerProviders) {
            return Result.success()
        }
        val syncRes = vaultRepository.syncWithDesktop()
        return if (syncRes.isSuccess) {
            Result.success()
        } else {
            Result.retry()
        }
    }

    companion object {
        private const val WORK_NAME = "aether_periodic_peer_sync"

        fun schedulePeriodicSync(context: Context) {
            val req = PeriodicWorkRequestBuilder<PeerSyncWorker>(15, TimeUnit.MINUTES)
                .build()
            WorkManager.getInstance(context).enqueueUniquePeriodicWork(
                WORK_NAME,
                ExistingPeriodicWorkPolicy.KEEP,
                req
            )
        }
    }
}
