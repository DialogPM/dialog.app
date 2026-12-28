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
import android.util.Log

/**
 * Foreground service for phones without Google services (Dart side:
 * mobile/lib/services/keep_alive.dart).
 *
 * Without Google services no push reaches the phone, so nothing wakes the app for a new message
 * or a call. The app then keeps its connection to the server open in the background
 * (lib/state/background.dart), and this service keeps Android from freezing or killing the
 * process meanwhile. It runs only while an account is open on such a phone and shows an ongoing
 * notification (tapping it opens the app).
 *
 * It holds no wake lock: the server's ping every 30 s and every message arrive as network
 * traffic, which wakes the phone by itself. In Doze the network is cut for apps that are not
 * exempt from battery optimization, which is why the app asks for the exemption (battery.dart).
 *
 * The connection lives in the Flutter engine, which goes with the activity: when the user swipes
 * the app away the service stops too (stopWithTask in the manifest) instead of showing a
 * notification that is no longer true. It is not restarted after the process dies or the phone
 * restarts either: the local data opens only with the user's password.
 */
class KeepAliveService : Service() {
    companion object {
        private const val TAG = "KeepAliveService"
        private const val CHANNEL_ID = "keep_alive"
        private const val NOTIFICATION_ID = 7303
        private const val ACTION_START = "pm.dialog.chat.keepalive.START"

        fun start(context: Context, title: String, text: String, channelName: String) {
            val intent = Intent(context, KeepAliveService::class.java).apply {
                action = ACTION_START
                putExtra("title", title)
                putExtra("text", text)
                putExtra("channelName", channelName)
            }
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) context.startForegroundService(intent) else context.startService(intent)
            } catch (e: Exception) {
                // Not allowed from the background: asked again the next time the app is shown.
                Log.w(TAG, "cannot start the keep-alive service: $e")
            }
        }

        fun stop(context: Context) {
            try {
                context.stopService(Intent(context, KeepAliveService::class.java))
            } catch (e: Exception) {
                Log.w(TAG, "cannot stop the keep-alive service: $e")
            }
        }

        /**
         * True when Google services are on the phone and usable, which is what push needs.
         * Asked through reflection so the app builds the same with or without the Google
         * libraries; when they are not in the build there is no push either.
         */
        fun googleServices(context: Context): Boolean {
            return try {
                val cls = Class.forName("com.google.android.gms.common.GoogleApiAvailabilityLight")
                val instance = cls.getMethod("getInstance").invoke(null)
                val code = cls.getMethod("isGooglePlayServicesAvailable", Context::class.java).invoke(instance, context) as Int
                code == 0 // ConnectionResult.SUCCESS
            } catch (e: Throwable) {
                Log.w(TAG, "Google services check: $e")
                false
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
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
        } catch (e: Exception) {
            Log.w(TAG, "startForeground refused: $e")
            stopSelf()
        }
        return START_NOT_STICKY
    }

    private fun buildNotification(intent: Intent): Notification {
        val title = intent.getStringExtra("title") ?: ""
        val text = intent.getStringExtra("text") ?: ""
        val channelName = intent.getStringExtra("channelName") ?: "Connection"
        val immutable = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0
        val open = Intent(this, DialogActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
        }
        val openPending = PendingIntent.getActivity(this, 3, open, PendingIntent.FLAG_UPDATE_CURRENT or immutable)
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            val existing = nm.getNotificationChannel(CHANNEL_ID)
            if (existing == null || existing.name != channelName) {
                // The least intrusive kind: no sound, no icon in the status bar.
                val channel = existing?.apply { name = channelName }
                    ?: NotificationChannel(CHANNEL_ID, channelName, NotificationManager.IMPORTANCE_MIN).apply {
                        setShowBadge(false)
                        setSound(null, null)
                        enableVibration(false)
                    }
                nm.createNotificationChannel(channel)
            }
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this).setPriority(Notification.PRIORITY_MIN)
        }
        // Nothing about the account or its conversations: only that the app is connected.
        builder
            .setSmallIcon(applicationInfo.icon)
            .setContentTitle(title)
            .setContentIntent(openPending)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_SERVICE)
        if (text.isNotEmpty()) builder.setContentText(text)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        return builder.build()
    }
}
