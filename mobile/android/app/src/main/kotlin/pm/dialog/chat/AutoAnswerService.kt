package pm.dialog.chat

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log

/**
 * Auto-answer (Dart side: mobile/lib/services/auto_answer_service.dart, channel
 * "dialog/auto_answer"): a phone left somewhere on purpose takes calls from the people the user
 * chose by itself, also locked with the screen off. Never with nothing on screen: the call is
 * answered by Dart only once DialogActivity is in front, which the incoming-call notification's
 * full-screen intent does over the lock screen (mobile/lib/state/auto_answer.dart).
 *
 * Android gives an app in the background the microphone and the camera only through a
 * foreground service of type "microphone" / "camera" that was started while the app was on
 * screen; one started from the background gets neither (and Android 12+ refuses most starts
 * from the background outright). An auto-answered call usually arrives with the phone locked,
 * and may go on after the screen turns off or the app is left, when the ongoing-call service
 * (CallService.kt) cannot be started. This service is therefore
 * started while the app is visible (when the user turns auto-answer on, and again each time the
 * app comes to the foreground) and keeps that access while the phone sleeps. It also keeps the
 * process from being frozen, so the app's connection to the server stays open (Dart:
 * lib/state/background.dart) and the offer arrives without a push.
 *
 * Its notification says that auto-answer is on (Android requires one, and it is the sign that
 * the phone is in this mode). During a call that began while the app was hidden, the call runs
 * under this service instead of CallService: the notification becomes "Call in progress" with
 * "Hang up", and goes back once the call ends.
 *
 * Wake lock: none while waiting (the server's pings and the offer arrive as network traffic,
 * which wakes the phone). Dart takes a partial one from the moment an offer is to be answered
 * until the call ends, so the CPU does not sleep between the offer and the media.
 *
 * Like KeepAliveService it goes with the task (stopWithTask: the connection lives in the
 * Flutter engine) and is not restarted after a reboot.
 */
class AutoAnswerService : Service() {
    companion object {
        private const val TAG = "AutoAnswerService"
        private const val CHANNEL_ID = "auto_answer"
        private const val NOTIFICATION_ID = 7304
        private const val ACTION_START = "pm.dialog.chat.autoanswer.START"
        private const val ACTION_HANGUP = "pm.dialog.chat.autoanswer.HANGUP"
        /** onRequestPermissionsResult of DialogActivity. */
        const val PERMISSION_REQUEST = 4318
        /** A wake lock that is never released ends by itself after this long. */
        private const val MAX_WAKE_MS = 4 * 60 * 60 * 1000L

        /** Set by DialogActivity: the user tapped "Hang up" on the notification. */
        @Volatile
        var onHangUp: (() -> Unit)? = null

        /** The running service, in the foreground with at least the microphone type. */
        @Volatile
        private var instance: AutoAnswerService? = null

        private val starts = ForegroundStarts()
        private var wakeLock: PowerManager.WakeLock? = null
        private val main = Handler(Looper.getMainLooper())

        val running: Boolean get() = instance?.inForeground == true

        /** The microphone (and the camera for [video]) are granted: what the service types need. */
        fun permitted(context: Context, video: Boolean): Boolean {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return true
            fun granted(p: String) = context.checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED
            return granted(Manifest.permission.RECORD_AUDIO) && (!video || granted(Manifest.permission.CAMERA))
        }

        /**
         * Starts the service, or updates it (title, text, whether the camera type is wanted). Only
         * works while the app is visible: from the background Android refuses the start, or
         * starts it without access to the microphone. False when it could not be asked for.
         */
        fun start(context: Context, title: String, text: String, channelName: String, video: Boolean): Boolean {
            if (!permitted(context, false)) return false
            val intent = Intent(context, AutoAnswerService::class.java).apply {
                action = ACTION_START
                putExtra("title", title)
                putExtra("text", text)
                putExtra("channelName", channelName)
                putExtra("video", video)
            }
            // Refused from the background: asked again the next time the app is shown.
            return starts.start(context, intent, TAG)
        }

        fun stop(context: Context) {
            setWake(context, 0)
            starts.stop(context, AutoAnswerService::class.java, TAG)
        }

        /**
         * A call is in progress while the app is hidden: it runs under this service, whose
         * notification turns into the call's (with "Hang up"). False when the service is not
         * running (the caller falls back to CallService).
         */
        fun inCall(title: String, text: String, hangUp: String): Boolean {
            val service = instance ?: return false
            if (!service.inForeground) return false
            main.post { service.showCall(title, text, hangUp) }
            return true
        }

        /** The call ended: back to the "auto-answer is on" notification. */
        fun idle() {
            val service = instance ?: return
            main.post { service.showIdle() }
        }

        /** Partial wake lock for [ms] milliseconds (0 releases it). Held from the offer to the
         *  end of the call; bounded so that one never released does not drain the battery. */
        @Synchronized
        fun setWake(context: Context, ms: Long) {
            if (ms <= 0) {
                val lock = wakeLock ?: return
                wakeLock = null
                try {
                    if (lock.isHeld) lock.release()
                } catch (e: Exception) {
                    Log.w(TAG, "wake lock release: $e")
                }
                return
            }
            val lock = wakeLock ?: (context.getSystemService(Context.POWER_SERVICE) as PowerManager)
                .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "dialog:auto-answer")
                .also {
                    it.setReferenceCounted(false)
                    wakeLock = it
                }
            try {
                // Acquiring again replaces the timeout of a lock that is not reference counted.
                lock.acquire(ms.coerceAtMost(MAX_WAKE_MS))
            } catch (e: Exception) {
                Log.w(TAG, "wake lock: $e")
            }
        }
    }

    private var inForeground = false
    private var idleIntent: Intent? = null
    /** The call's notification while one runs under this service (shown again on a restart). */
    private var call: Triple<String, String, String>? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_HANGUP -> {
                val hangUp = onHangUp
                if (hangUp == null || !inForeground) {
                    if (!inForeground) stopSelf(startId)
                } else if (call != null) {
                    hangUp()
                }
                return START_NOT_STICKY
            }
            ACTION_START -> {
                idleIntent = Intent(intent)
                val current = call
                val notification = if (current != null) buildCall(current) else buildIdle(intent)
                inForeground = goForeground(notification, intent.getBooleanExtra("video", false))
                // Turned off before the service was up (ForegroundStarts).
                val over = starts.arrived(intent)
                if (inForeground && !over) instance = this else stopSelf(startId)
            }
            // Restarted by the system without its extras (should not happen with START_NOT_STICKY).
            else -> stopSelf(startId)
        }
        return START_NOT_STICKY
    }

    private fun granted(permission: String) = checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    /** Microphone always, the camera when wanted and granted (Android refuses a type whose
     *  permission is missing). Without the microphone there is nothing to keep. */
    private fun goForeground(notification: Notification, video: Boolean): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            // Before Android 11 the background has no while-in-use rule for the microphone and
            // camera: any foreground service keeps the process going.
            return try {
                startForeground(NOTIFICATION_ID, notification)
                true
            } catch (e: Exception) {
                Log.w(TAG, "startForeground refused: $e")
                false
            }
        }
        val mic = ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        if (!granted(Manifest.permission.RECORD_AUDIO)) {
            // Taken away since the start was asked for. startForeground is owed all the same: a
            // service that stops without it ends the process (Android 14+ refuses the type,
            // which counts as called).
            try {
                startForeground(NOTIFICATION_ID, notification, mic)
            } catch (e: Exception) {
                Log.w(TAG, "startForeground without the microphone: $e")
            }
            return false
        }
        val attempts = if (video && granted(Manifest.permission.CAMERA)) {
            listOf(mic or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA, mic)
        } else {
            listOf(mic)
        }
        for (types in attempts) {
            try {
                startForeground(NOTIFICATION_ID, notification, types)
                return true
            } catch (e: Exception) {
                Log.w(TAG, "startForeground(types=$types) refused: $e")
            }
        }
        return false
    }

    private fun notify(n: Notification) {
        try {
            (getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager).notify(NOTIFICATION_ID, n)
        } catch (e: Exception) {
            Log.w(TAG, "notification: $e")
        }
    }

    // Posted with the same id: the foreground service keeps its types, only the notification
    // changes (startForeground again from the background could be refused).
    private fun showCall(title: String, text: String, hangUp: String) {
        if (!inForeground) return
        val c = Triple(title, text, hangUp)
        call = c
        notify(buildCall(c))
    }

    private fun showIdle() {
        call = null
        val intent = idleIntent ?: return
        if (inForeground) notify(buildIdle(intent))
    }

    override fun onDestroy() {
        if (instance === this) instance = null
        inForeground = false
        call = null
        setWake(this, 0)
        super.onDestroy()
    }

    private fun openPending(): PendingIntent {
        val immutable = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0
        val open = Intent(this, DialogActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
        }
        return PendingIntent.getActivity(this, 4, open, PendingIntent.FLAG_UPDATE_CURRENT or immutable)
    }

    private fun builder(channelName: String): Notification.Builder =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            val existing = nm.getNotificationChannel(CHANNEL_ID)
            if (existing == null || existing.name != channelName) {
                // Low: an icon in the status bar (the phone is in this mode), no sound, no banner.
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

    private fun channelName() = idleIntent?.getStringExtra("channelName") ?: "Auto-answer"

    private fun buildIdle(intent: Intent): Notification {
        val title = intent.getStringExtra("title") ?: ""
        val text = intent.getStringExtra("text") ?: ""
        // Nothing about who may call: only that the phone answers by itself.
        val b = builder(intent.getStringExtra("channelName") ?: "Auto-answer")
            .setSmallIcon(applicationInfo.icon)
            .setContentTitle(title)
            .setContentIntent(openPending())
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_SERVICE)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
        if (text.isNotEmpty()) b.setContentText(text)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        return b.build()
    }

    private fun buildCall(c: Triple<String, String, String>): Notification {
        val (title, text, hangUp) = c
        val immutable = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0
        val hangUpIntent = Intent(this, AutoAnswerService::class.java).setAction(ACTION_HANGUP)
        val hangUpPending = PendingIntent.getService(this, 5, hangUpIntent, PendingIntent.FLAG_UPDATE_CURRENT or immutable)
        val b = builder(channelName())
            .setSmallIcon(applicationInfo.icon)
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(openPending())
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(true)
            .setWhen(System.currentTimeMillis())
            .setUsesChronometer(true)
            .setCategory(Notification.CATEGORY_CALL)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
        @Suppress("DEPRECATION")
        b.addAction(Notification.Action.Builder(0, hangUp, hangUpPending).build())
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        return b.build()
    }
}
