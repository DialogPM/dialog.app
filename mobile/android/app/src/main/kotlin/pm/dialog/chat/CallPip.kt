package pm.dialog.chat

import android.app.Activity
import android.app.PendingIntent
import android.app.PictureInPictureParams
import android.app.RemoteAction
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.graphics.drawable.Icon
import android.os.Build
import android.util.Log
import android.util.Rational
import androidx.core.content.ContextCompat
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

/**
 * The system's picture-in-picture window during a video call (mobile/lib/services/call_pip.dart,
 * channel "dialog/pip"). Dart says when a video call is on screen ("update"); leaving the app then
 * shrinks it into a floating window that stays over other apps, with Mute and Hang up buttons.
 *
 * Android 12+ enters it by itself as the app goes to the background (auto-enter, a smooth
 * animation); Android 8 to 11 when the user leaves with Home or Recents (onUserLeaveHint). Older
 * versions, phones without the feature and users who turned it off for the app keep the ongoing
 * call notification only. Dart is told when the window opens and closes, and shows only the
 * other side's video in it.
 */
class CallPip(private val activity: Activity, private val channel: MethodChannel) {
    companion object {
        private const val TAG = "CallPip"
        private const val ACTION = "pm.dialog.chat.pip.ACTION"
        private const val EXTRA = "what"
    }

    /** A video call is on screen: leaving the app opens the window. */
    private var active = false
    private var muted = false
    private var width = 9
    private var height = 16
    private var muteLabel = "Mute"
    private var unmuteLabel = "Unmute"
    private var hangUpLabel = "Hang up"
    private var receiver: BroadcastReceiver? = null

    val supported: Boolean
        get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            activity.packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "supported" -> result.success(supported)
            "update" -> {
                active = call.argument<Boolean>("active") ?: false
                muted = call.argument<Boolean>("muted") ?: false
                width = (call.argument<Int>("width") ?: 9).coerceAtLeast(1)
                height = (call.argument<Int>("height") ?: 16).coerceAtLeast(1)
                call.argument<String>("mute")?.let { muteLabel = it }
                call.argument<String>("unmute")?.let { unmuteLabel = it }
                call.argument<String>("hangUp")?.let { hangUpLabel = it }
                apply()
                result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    /** Home or Recents pressed (Android 8 to 11: no auto-enter there). */
    fun onUserLeaveHint() {
        if (!active || !supported || Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) return
        if (activity.isInPictureInPictureMode) return
        try {
            activity.enterPictureInPictureMode(params() ?: return)
        } catch (e: Exception) {
            // Turned off for the app in the system settings.
            Log.w(TAG, "enterPictureInPictureMode: $e")
        }
    }

    fun onModeChanged(inPip: Boolean) {
        channel.invokeMethod("changed", inPip)
    }

    fun dispose() {
        active = false
        unregister()
    }

    private fun apply() {
        if (!supported) return
        if (active) register() else unregister()
        try {
            val p = params() ?: return
            activity.setPictureInPictureParams(p)
        } catch (e: Exception) {
            Log.w(TAG, "setPictureInPictureParams: $e")
        }
    }

    private fun params(): PictureInPictureParams? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return null
        // Android accepts ratios between 1:2.39 and 2.39:1.
        val ratio = width.toDouble() / height
        val aspect = when {
            ratio > 2.3 -> Rational(23, 10)
            ratio < 1 / 2.3 -> Rational(10, 23)
            else -> Rational(width, height)
        }
        val builder = PictureInPictureParams.Builder()
            .setAspectRatio(aspect)
            .setActions(if (active) actions() else emptyList())
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setAutoEnterEnabled(active)
            // The call is a live picture, not something to resize smoothly.
            builder.setSeamlessResizeEnabled(false)
        }
        return builder.build()
    }

    private fun actions(): List<RemoteAction> {
        val immutable = PendingIntent.FLAG_IMMUTABLE
        fun pending(what: String, code: Int): PendingIntent {
            val intent = Intent(ACTION).setPackage(activity.packageName).putExtra(EXTRA, what)
            return PendingIntent.getBroadcast(activity, 4400 + code, intent, PendingIntent.FLAG_UPDATE_CURRENT or immutable)
        }
        // Each button says what it wants, whatever happened since it was drawn: muting never
        // turns the microphone on. Two codes, so that one does not become the other.
        val muteTitle = if (muted) unmuteLabel else muteLabel
        val mute = RemoteAction(
            Icon.createWithResource(activity, if (muted) R.drawable.ic_pip_mic_off else R.drawable.ic_pip_mic),
            muteTitle,
            muteTitle,
            if (muted) pending("unmute", 2) else pending("mute", 0),
        )
        val hangUp = RemoteAction(
            Icon.createWithResource(activity, R.drawable.ic_pip_hang_up),
            hangUpLabel,
            hangUpLabel,
            pending("hangUp", 1),
        )
        return listOf(mute, hangUp)
    }

    private fun register() {
        if (receiver != null) return
        val r = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                when (intent?.getStringExtra(EXTRA)) {
                    "mute" -> channel.invokeMethod("mute", true)
                    "unmute" -> channel.invokeMethod("mute", false)
                    "hangUp" -> channel.invokeMethod("hangUp", null)
                }
            }
        }
        // Sent by the system on our behalf (our own PendingIntent): not exported. Before Android
        // 13 androidx asks the sender for a permission only this app holds.
        ContextCompat.registerReceiver(activity, r, IntentFilter(ACTION), ContextCompat.RECEIVER_NOT_EXPORTED)
        receiver = r
    }

    private fun unregister() {
        val r = receiver ?: return
        receiver = null
        try {
            activity.unregisterReceiver(r)
        } catch (e: IllegalArgumentException) {
            // Already gone.
        }
    }
}
