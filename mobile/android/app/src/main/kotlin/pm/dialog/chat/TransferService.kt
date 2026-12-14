package pm.dialog.chat

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log

/**
 * Foreground service for the duration of a direct file transfer (TransferFiles.kt, Dart side:
 * mobile/lib/services/transfer_files.dart).
 *
 * A transfer of many gigabytes takes hours; without a foreground service Android freezes or
 * kills an app that is in the background and the transfer stops. The service runs only while a
 * transfer the user started or accepted is going on, shows an ongoing notification (tapping it
 * opens the app) and keeps the processor awake with the screen off.
 *
 * Android 15 gives services of the "dataSync" type six hours a day in the background: after
 * that the service is stopped (onTimeout) and the transfer goes on only while the app is open.
 */
class TransferService : Service() {
    companion object {
        private const val TAG = "TransferService"
        private const val CHANNEL_ID = "file_transfer"
        private const val NOTIFICATION_ID = 7302
        private const val ACTION_START = "pm.dialog.chat.transfer.START"
        private const val WAKE_LIMIT_MS = 24 * 60 * 60 * 1000L

        private var wake: PowerManager.WakeLock? = null

        fun start(context: Context, title: String, channelName: String) {
            val intent = Intent(context, TransferService::class.java).apply {
                action = ACTION_START
                putExtra("title", title)
                putExtra("channelName", channelName)
            }
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) context.startForegroundService(intent) else context.startService(intent)
            } catch (e: Exception) {
                // Not allowed from the background: the transfer goes on while the app is open.
                Log.w(TAG, "cannot start the transfer service: $e")
            }
        }

        fun stop(context: Context) {
            setWake(context, false)
            try {
                context.stopService(Intent(context, TransferService::class.java))
            } catch (e: Exception) {
                Log.w(TAG, "cannot stop the transfer service: $e")
            }
        }

        @Synchronized
        private fun setWake(context: Context, on: Boolean) {
            if (on) {
                if (wake?.isHeld == true) return
                val pm = context.getSystemService(Context.POWER_SERVICE) as PowerManager
                val lock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "dialog:file-transfer")
                lock.setReferenceCounted(false)
                try {
                    lock.acquire(WAKE_LIMIT_MS)
                    wake = lock
                } catch (e: Exception) {
                    Log.w(TAG, "wake lock: $e")
                }
            } else {
                val lock = wake ?: return
                wake = null
                try {
                    if (lock.isHeld) lock.release()
                } catch (e: Exception) {
                    Log.w(TAG, "wake lock release: $e")
                }
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action != ACTION_START) {
            stopSelf()
            return START_NOT_STICKY
        }
        val notification = buildNotification(intent)
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            setWake(this, true)
        } catch (e: Exception) {
            Log.w(TAG, "startForeground refused: $e")
            stopSelf()
        }
        return START_NOT_STICKY
    }

    /** Android 15: the day's background time of this kind of service is used up. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        Log.w(TAG, "the transfer service ran out of background time")
        setWake(this, false)
        stopSelf()
    }

    override fun onDestroy() {
        setWake(this, false)
        super.onDestroy()
    }

    private fun buildNotification(intent: Intent): Notification {
        val title = intent.getStringExtra("title") ?: ""
        val channelName = intent.getStringExtra("channelName") ?: "Transfers"
        val immutable = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0
        val open = Intent(this, DialogActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
        }
        val openPending = PendingIntent.getActivity(this, 2, open, PendingIntent.FLAG_UPDATE_CURRENT or immutable)
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            val existing = nm.getNotificationChannel(CHANNEL_ID)
            if (existing == null || existing.name != channelName) {
                val channel = existing?.apply { name = channelName }
                    ?: NotificationChannel(CHANNEL_ID, channelName, NotificationManager.IMPORTANCE_LOW).apply {
                        setShowBadge(false)
                        setSound(null, null)
                        enableVibration(false)
                    }
                nm.createNotificationChannel(channel)
            }
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this).setPriority(Notification.PRIORITY_LOW)
        }
        // Nothing about the files or the person: the title only says a transfer is running.
        builder
            .setSmallIcon(applicationInfo.icon)
            .setContentTitle(title)
            .setContentIntent(openPending)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_PROGRESS)
            .setProgress(0, 0, true)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        return builder.build()
    }
}
