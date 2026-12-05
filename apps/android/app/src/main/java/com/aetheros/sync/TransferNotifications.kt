package com.aetheros.sync

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.work.ForegroundInfo
import com.aetheros.MainActivity

object TransferNotifications {
    const val CHANNEL_SYNC = "aether_sync"
    const val CHANNEL_TRANSFERS = "aether_transfers"
    const val NOTIFICATION_PEER_HOST = 2001

    fun ensureChannels(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        if (nm.getNotificationChannel(CHANNEL_SYNC) == null) {
            nm.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_SYNC,
                    "Peer sync & local vault host",
                    NotificationManager.IMPORTANCE_LOW
                ).apply {
                    description = "Background Tailscale sync and local vault reachability"
                }
            )
        }
        if (nm.getNotificationChannel(CHANNEL_TRANSFERS) == null) {
            nm.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_TRANSFERS,
                    "Encrypted uploads & downloads",
                    NotificationManager.IMPORTANCE_LOW
                ).apply {
                    description = "Progress notifications for encrypted chunk transfers"
                }
            )
        }
    }

    fun buildPeerHostNotification(context: Context, subtitle: String): Notification {
        ensureChannels(context)
        val openIntent = PendingIntent.getActivity(
            context,
            0,
            Intent(context, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val stopIntent = PendingIntent.getService(
            context,
            1,
            Intent(context, PeerHostService::class.java).setAction(PeerHostService.ACTION_STOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        return NotificationCompat.Builder(context, CHANNEL_SYNC)
            .setSmallIcon(android.R.drawable.stat_sys_upload_done)
            .setContentTitle("Aether-OS Peer Host Active")
            .setContentText(subtitle)
            .setOngoing(true)
            .setContentIntent(openIntent)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop", stopIntent)
            .build()
    }

    fun createSyncForegroundInfo(context: Context, subtitle: String): ForegroundInfo {
        val notification = buildPeerHostNotification(context, subtitle)
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ForegroundInfo(
                NOTIFICATION_PEER_HOST + 1,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            )
        } else {
            ForegroundInfo(NOTIFICATION_PEER_HOST + 1, notification)
        }
    }

    fun showTransferProgress(
        context: Context,
        notificationId: Int,
        title: String,
        subtitle: String,
        indeterminate: Boolean
    ) {
        ensureChannels(context)
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        val notif = NotificationCompat.Builder(context, CHANNEL_TRANSFERS)
            .setSmallIcon(android.R.drawable.stat_sys_upload)
            .setContentTitle(title)
            .setContentText(subtitle)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setProgress(100, 0, indeterminate)
            .build()
        try {
            nm.notify(notificationId, notif)
        } catch (_: SecurityException) {
        }
    }

    fun finishTransferNotification(
        context: Context,
        notificationId: Int,
        title: String,
        subtitle: String,
        isError: Boolean
    ) {
        ensureChannels(context)
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        val notif = NotificationCompat.Builder(context, CHANNEL_TRANSFERS)
            .setSmallIcon(
                if (isError) android.R.drawable.stat_notify_error
                else android.R.drawable.stat_sys_download_done
            )
            .setContentTitle(title)
            .setContentText(subtitle)
            .setAutoCancel(true)
            .setOngoing(false)
            .build()
        try {
            nm.notify(notificationId, notif)
        } catch (_: SecurityException) {
        }
    }
}
