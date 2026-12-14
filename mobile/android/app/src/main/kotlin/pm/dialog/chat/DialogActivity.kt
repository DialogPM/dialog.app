package pm.dialog.chat

import android.app.Activity
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.WindowManager
import io.flutter.embedding.android.FlutterFragmentActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

// FlutterFragmentActivity is required by local_auth (biometric app lock).
//
// The launcher does not open this activity by its own name but through one of the
// activity-aliases of the manifest (the standard icon, ".MainActivity" — the name this activity
// had before, so home-screen shortcuts made by older versions keep working — or a disguised
// icon; mobile/lib/services/app_icon.dart). Exactly one alias is enabled at a time.
class DialogActivity : FlutterFragmentActivity() {
    companion object {
        /** Id of the incoming-call notification (mobile/lib/services/notifications.dart). */
        const val CALL_NOTIFICATION_ID = 2

        /** Launcher aliases of the manifest, by the names Dart uses (services/app_icon.dart). */
        val LAUNCHER_ALIASES = linkedMapOf(
            "default" to "MainActivity",
            "weather" to "LauncherWeather",
            "notes" to "LauncherNotes",
            "calc" to "LauncherCalc",
        )
    }

    private fun aliasComponent(alias: String) = ComponentName(packageName, "${DialogActivity::class.java.`package`!!.name}.$alias")

    /** The icon in use: the enabled launcher alias ("default" when none is, which the manifest
     *  never leaves). */
    private fun currentLauncherIcon(): String {
        for ((name, alias) in LAUNCHER_ALIASES) {
            val state = packageManager.getComponentEnabledSetting(aliasComponent(alias))
            val enabled = when (state) {
                PackageManager.COMPONENT_ENABLED_STATE_ENABLED -> true
                PackageManager.COMPONENT_ENABLED_STATE_DEFAULT -> name == "default"
                else -> false
            }
            if (enabled) return name
        }
        return "default"
    }

    /** Enables the alias of [name] first, then disables the others (the app never has no
     *  launcher entry). DONT_KILL_APP: the process keeps running; the launcher picks the change
     *  up by itself, usually within seconds. The manifest's own value is used where it already
     *  says the right thing (DEFAULT), so a fresh install and "default" look the same. */
    private fun setLauncherIcon(name: String) {
        require(LAUNCHER_ALIASES.containsKey(name)) { "unknown icon $name" }
        val flags = PackageManager.DONT_KILL_APP
        fun set(alias: String, on: Boolean) {
            val isDefault = alias == LAUNCHER_ALIASES["default"]
            val state = when {
                on == isDefault -> PackageManager.COMPONENT_ENABLED_STATE_DEFAULT
                on -> PackageManager.COMPONENT_ENABLED_STATE_ENABLED
                else -> PackageManager.COMPONENT_ENABLED_STATE_DISABLED
            }
            packageManager.setComponentEnabledSetting(aliasComponent(alias), state, flags)
        }
        set(LAUNCHER_ALIASES.getValue(name), true)
        for ((other, alias) in LAUNCHER_ALIASES) if (other != name) set(alias, false)
    }

    private val handler = Handler(Looper.getMainLooper())
    private var clearClipboard: Runnable? = null

    // Username links (https://dialog.pm/@name, dialog://u/name; mobile/lib/services/user_links.dart):
    // the address only, which Dart parses and asks the user about.
    private var linksChannel: MethodChannel? = null
    private var launchLink: String? = null

    private var transferFiles: TransferFiles? = null

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (transferFiles?.onActivityResult(requestCode, resultCode, data) == true) return
        super.onActivityResult(requestCode, resultCode, data)
    }

    private fun linkOf(intent: Intent?): String? =
        if (intent?.action == Intent.ACTION_VIEW) intent.dataString else null

    override fun onCreate(savedInstanceState: Bundle?) {
        // Screen security is on by default (like Signal): set before the first frame so the
        // recent-apps thumbnail never shows content. Dart turns it off if the user disabled it.
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        secureWindow = true
        super.onCreate(savedInstanceState)
        showOverLockScreenForCall(intent)
        // Not when Android recreates the activity: the link was handled the first time.
        if (savedInstanceState == null) launchLink = linkOf(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        showOverLockScreenForCall(intent)
        linkOf(intent)?.let { link ->
            val channel = linksChannel
            if (channel != null) channel.invokeMethod("link", link) else launchLink = link
        }
    }

    /** Opened from an incoming-call notification (full-screen intent or Answer): show over the
     *  lock screen and turn the screen on. Never otherwise, so the app does not appear over the
     *  lock screen by itself; Dart turns it off again when the call ends. The activity is
     *  exported (launcher), so the extra alone proves nothing: any app could send it. It is
     *  honoured only while our incoming-call notification is actually showing. */
    private fun showOverLockScreenForCall(intent: Intent?) {
        val payload = intent?.getStringExtra("payload") ?: return
        if (payload.startsWith("call:") && incomingCallNotificationShowing()) setShowWhenLockedCompat(true)
    }

    private fun incomingCallNotificationShowing(): Boolean {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        return nm.activeNotifications.any { it.id == CALL_NOTIFICATION_ID }
    }

    @Suppress("DEPRECATION")
    private fun setShowWhenLockedCompat(on: Boolean) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(on)
            setTurnScreenOn(on)
        } else {
            val flags = WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED or WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON
            if (on) window.addFlags(flags) else window.clearFlags(flags)
        }
    }

    // --- screenshot notices (mobile/lib/services/screen_capture.dart) --------------------------

    /** FLAG_SECURE is on: Android refuses screenshots of the window, nothing to report. */
    private var secureWindow = false
    private var screenCaptureChannel: MethodChannel? = null

    /** Android 14+: told after the user takes a screenshot while this activity is visible
     *  (not screen recordings, not `adb screencap`). Needs DETECT_SCREEN_CAPTURE, a normal
     *  permission. Older versions have no reliable signal. */
    private val screenCaptureCallback: Any? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            Activity.ScreenCaptureCallback {
                if (!secureWindow) screenCaptureChannel?.invokeMethod("captured", "screenshot")
            }
        } else {
            null
        }

    override fun onStart() {
        super.onStart()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            registerScreenCaptureCallback(mainExecutor, screenCaptureCallback as Activity.ScreenCaptureCallback)
        }
    }

    override fun onStop() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            unregisterScreenCaptureCallback(screenCaptureCallback as Activity.ScreenCaptureCallback)
        }
        super.onStop()
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        screenCaptureChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/screen_capture")
        linksChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/links").also {
            it.setMethodCallHandler { call, result ->
                when (call.method) {
                    "initial" -> {
                        result.success(launchLink)
                        launchLink = null
                    }
                    else -> result.notImplemented()
                }
            }
        }
        // Direct file transfers: reading and writing in place, and their foreground service
        // (TransferFiles.kt, mobile/lib/services/transfer_files.dart).
        val files = TransferFiles(this)
        transferFiles = files
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/transfers").setMethodCallHandler(files::handle)
        // Ongoing call: foreground service + proximity wake lock (CallService.kt,
        // mobile/lib/services/ongoing_call.dart).
        val callChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/call_service")
        CallService.onHangUp = { handler.post { callChannel.invokeMethod("hangUp", null) } }
        callChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "start" -> {
                    CallService.start(
                        applicationContext,
                        title = call.argument<String>("title") ?: applicationInfo.loadLabel(packageManager).toString(),
                        text = call.argument<String>("text") ?: "",
                        hangUp = call.argument<String>("hangUp") ?: "Hang up",
                        channelName = call.argument<String>("channelName") ?: "Calls",
                        video = call.argument<Boolean>("video") ?: false,
                    )
                    result.success(null)
                }
                "stop" -> {
                    CallService.stop(applicationContext)
                    result.success(null)
                }
                "alert" -> {
                    CallService.alert(applicationContext)
                    result.success(null)
                }
                "setProximity" -> {
                    CallService.setProximity(applicationContext, call.arguments == true)
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        }
        // Live voice effects in calls (mobile/lib/services/voice_fx.dart).
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/voicefx").setMethodCallHandler { call, result ->
            try {
                when (call.method) {
                    "configure" -> {
                        VoiceFx.configure(call.argument<Int>("effect") ?: 0, call.argument<Boolean>("denoise") ?: false)
                        result.success(VoiceFx.register())
                    }
                    "newCall" -> {
                        VoiceFx.newCall(call.argument<Int>("seed") ?: 1)
                        result.success(VoiceFx.register())
                    }
                    else -> result.notImplemented()
                }
            } catch (e: Throwable) {
                result.error("voicefx", e.message, null)
            }
        }
        // Disguised launcher icon (mobile/lib/services/app_icon.dart).
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/icon").setMethodCallHandler { call, result ->
            when (call.method) {
                "get" -> result.success(currentLauncherIcon())
                "set" -> {
                    try {
                        setLauncherIcon(call.arguments as? String ?: "default")
                        result.success(null)
                    } catch (e: Exception) {
                        result.error("icon", e.message, null)
                    }
                }
                else -> result.notImplemented()
            }
        }
        // Battery optimization exemption (mobile/lib/services/battery.dart).
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/battery").setMethodCallHandler { call, result ->
            val power = getSystemService(android.content.Context.POWER_SERVICE) as android.os.PowerManager
            when (call.method) {
                "isIgnoring" -> result.success(power.isIgnoringBatteryOptimizations(packageName))
                "request" -> {
                    try {
                        startActivity(
                            Intent(android.provider.Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
                                .setData(android.net.Uri.parse("package:$packageName"))
                        )
                    } catch (e: Exception) {
                        // Some OEM builds lack the dialog: open the app's settings instead.
                        startActivity(
                            Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                                .setData(android.net.Uri.parse("package:$packageName"))
                        )
                    }
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        }
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/security").setMethodCallHandler { call, result ->
            when (call.method) {
                "setScreenSecurity" -> {
                    if (call.arguments == true) {
                        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
                    } else {
                        window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
                    }
                    secureWindow = call.arguments == true
                    result.success(null)
                }
                "setOverlayProtection" -> {
                    setOverlayProtection(call.arguments == true)
                    result.success(null)
                }
                "setShowWhenLocked" -> {
                    setShowWhenLockedCompat(call.arguments == true)
                    result.success(null)
                }
                "copySensitive" -> {
                    val text = call.argument<String>("text") ?: ""
                    val seconds = call.argument<Int>("seconds") ?: 60
                    copySensitive(text, seconds)
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        }
    }

    /** Sensitive screens (mobile/lib/services/security.dart, holdSensitiveScreen): touches are
     *  dropped while a window of another app covers ours where the finger lands (tapjacking),
     *  and on Android 12+ the overlay windows of other apps are hidden while the screen shows
     *  (HIDE_OVERLAY_WINDOWS, a normal permission). System windows (status bar, keyboard,
     *  accessibility) are not affected. */
    private fun setOverlayProtection(on: Boolean) {
        window.decorView.filterTouchesWhenObscured = on
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) window.setHideOverlayWindows(on)
    }

    override fun onDestroy() {
        // The engine (and any call) goes with the activity.
        if (isFinishing) {
            CallService.onHangUp = null
            CallService.stop(applicationContext)
            transferFiles?.dispose()
        }
        super.onDestroy()
    }

    /** Copies [text] marked as sensitive and clears it after [seconds] if it is still on the
     *  clipboard. The clearing is scheduled with AlarmManager (survives backgrounding / process
     *  death, see [SensitiveClipboard]); the Runnable below only makes it punctual while we live. */
    private fun copySensitive(text: String, seconds: Int) {
        val (token, hash) = SensitiveClipboard.copy(this, text, seconds)
        clearClipboard?.let { handler.removeCallbacks(it) }
        val task = Runnable {
            clearClipboard = null
            SensitiveClipboard.clearIfOurs(this, token, hash)
        }
        clearClipboard = task
        handler.postDelayed(task, seconds * 1000L)
    }
}
