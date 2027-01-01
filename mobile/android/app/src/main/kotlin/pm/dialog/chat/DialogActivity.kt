package pm.dialog.chat

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.Activity
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityManager
import com.cloudwebrtc.webrtc.audio.AudioSwitchManager
import io.flutter.embedding.android.FlutterFragmentActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodChannel

// FlutterFragmentActivity is required by local_auth (biometric app lock).
//
// The launcher does not open this activity by its own name but through one of the
// activity-aliases of the manifest (the standard icon, ".MainActivity" — the name this activity
// had before, so home-screen shortcuts made by older versions keep working — a colour variant
// of it or a disguised icon; mobile/lib/services/app_icon.dart). Exactly one alias is enabled at a time.
class DialogActivity : FlutterFragmentActivity() {
    companion object {
        /** Id of the incoming-call notification (mobile/lib/services/notifications.dart). */
        const val CALL_NOTIFICATION_ID = 2

        /** Launcher aliases of the manifest, by the names Dart uses (services/app_icon.dart). */
        val LAUNCHER_ALIASES = linkedMapOf(
            "default" to "MainActivity",
            "black" to "LauncherBlack",
            "white" to "LauncherWhite",
            "coral" to "LauncherCoral",
            "violet" to "LauncherViolet",
            "weather" to "LauncherWeather",
            "notes" to "LauncherNotes",
            "calc" to "LauncherCalc",
            "clock" to "LauncherClock",
            "calendar" to "LauncherCalendar",
            "compass" to "LauncherCompass",
        )

        /** The icons that show the app as itself: the standard one and its colour variants
         *  (kColorIcons in mobile/lib/state/prefs.dart). All the others are disguises. */
        val OWN_ICONS = setOf("default", "black", "white", "coral", "violet")
    }

    /**
     * Whether the chip has a VP9 encoder (mobile/lib/state/call_video.dart). Before Android 10
     * the list does not say which encoders are hardware: the two makers whose are, by name.
     */
    private fun hardwareVp9Encoder(): Boolean = try {
        android.media.MediaCodecList(android.media.MediaCodecList.REGULAR_CODECS).codecInfos.any { codec ->
            codec.isEncoder &&
                codec.supportedTypes.any { it.equals(android.media.MediaFormat.MIMETYPE_VIDEO_VP9, ignoreCase = true) } &&
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) codec.isHardwareAccelerated
                else codec.name.startsWith("OMX.qcom.") || codec.name.startsWith("OMX.Exynos.")
        }
    } catch (_: Exception) {
        false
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
        syncShareEntry(name)
    }

    /** The entry in other apps' share sheet carries the app's own name and icon: not with a
     *  disguised launcher icon. */
    private fun syncShareEntry(icon: String) {
        val entry = ComponentName(this, ShareActivity::class.java)
        val state = if (icon in OWN_ICONS) {
            PackageManager.COMPONENT_ENABLED_STATE_DEFAULT
        } else {
            PackageManager.COMPONENT_ENABLED_STATE_DISABLED
        }
        if (packageManager.getComponentEnabledSetting(entry) != state) {
            packageManager.setComponentEnabledSetting(entry, state, PackageManager.DONT_KILL_APP)
        }
    }

    private val handler = Handler(Looper.getMainLooper())
    private var clearClipboard: Runnable? = null

    // Username links (https://dialog.pm/@name, dialog://u/name; mobile/lib/services/user_links.dart):
    // the address only, which Dart parses and asks the user about.
    private var linksChannel: MethodChannel? = null
    private var launchLink: String? = null

    // Text and files shared from other apps (ShareIn.kt, mobile/lib/services/share_in.dart).
    private var shareIn: ShareIn? = null

    private var transferFiles: TransferFiles? = null
    private var backupFolder: BackupFolder? = null
    private var audioRoutes: AudioRoutes? = null
    private var callPip: CallPip? = null
    private var noteRecorder: NoteRecorder? = null
    private var nearby: NearbyLink? = null
    private var networkWatch: NetworkWatch? = null

    // Picture-in-picture during a video call (CallPip.kt).
    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        callPip?.onUserLeaveHint()
    }

    override fun onPictureInPictureModeChanged(isInPictureInPictureMode: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        callPip?.onModeChanged(isInPictureInPictureMode)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (transferFiles?.onActivityResult(requestCode, resultCode, data) == true) return
        if (backupFolder?.onActivityResult(requestCode, resultCode, data) == true) return
        if (nearby?.onActivityResult(requestCode, resultCode) == true) return
        super.onActivityResult(requestCode, resultCode, data)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == AudioRoutes.PERMISSION_REQUEST) audioRoutes?.onPermissionResult()
        if (requestCode == NoteRecorder.PERMISSION_REQUEST) noteRecorder?.onPermissionResult()
        if (requestCode == NearbyLink.PERMISSION_REQUEST) nearby?.onPermissionResult()
        if (requestCode == AutoAnswerService.PERMISSION_REQUEST) {
            val result = autoAnswerPermissions ?: return
            autoAnswerPermissions = null
            result.success(grantResults.isNotEmpty() && grantResults.all { it == PackageManager.PERMISSION_GRANTED })
        }
    }

    /** The answer of the auto-answer permission request in progress. */
    private var autoAnswerPermissions: MethodChannel.Result? = null

    private fun linkOf(intent: Intent?): String? =
        if (intent?.action == Intent.ACTION_VIEW) intent.dataString else null

    override fun onCreate(savedInstanceState: Bundle?) {
        // Screen security is on by default (like Signal): set before the first frame so the
        // recent-apps thumbnail never shows content. Dart turns it off if the user disabled it.
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        secureWindow = true
        super.onCreate(savedInstanceState)
        applyAccessibilityDataSensitive()
        showOverLockScreenForCall(intent)
        // Not when Android recreates the activity: the link was handled the first time.
        if (savedInstanceState == null) {
            launchLink = linkOf(intent)
            // The engine (configureFlutterEngine) is there since super.onCreate.
            shareIn?.take(intent, tell = true)
        }
        // An icon chosen before the app had an entry in the share sheet.
        syncShareEntry(currentLauncherIcon())
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        showOverLockScreenForCall(intent)
        shareIn?.take(intent, tell = true)
        linkOf(intent)?.let { link ->
            val channel = linksChannel
            if (channel != null) channel.invokeMethod("link", link) else launchLink = link
        }
    }

    /** Opened from an incoming-call notification (full-screen intent or Answer): show over the
     *  lock screen and turn the screen on. Never otherwise, so the app does not appear over the
     *  lock screen by itself; Dart turns it off again when the call ends. The activity is
     *  exported (launcher), so the extra alone proves nothing: any app could send it. It is
     *  honoured only with the tag this app gave it (CallTag.kt; a notification posted without
     *  one opens the app behind the lock screen) and while our incoming-call notification is
     *  actually showing. */
    private fun showOverLockScreenForCall(intent: Intent?) {
        val payload = intent?.getStringExtra("payload") ?: return
        if (CallTag.valid(this, payload) && incomingCallNotificationShowing()) setShowWhenLockedCompat(true)
    }

    /** Whether Android lets this app start its activity while in the background: always before
     *  Android 10, afterwards only with "display over other apps" granted. */
    private fun overlayAllowed(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.Q || android.provider.Settings.canDrawOverlays(this)

    /** Whether Android (very likely) blocks "display over other apps" for this app as a
     *  restricted setting. Only Android 15+ counts that permission among the restricted ones, and
     *  only for an app installed from a downloaded or local file (a store install is never
     *  blocked). Whether the user already lifted the block cannot be read by the app (the app op
     *  that holds it needs a system permission), so this stays true until the permission itself
     *  is granted; the page words its steps for that. */
    private fun overlayRestricted(): Boolean {
        if (Build.VERSION.SDK_INT < 35) return false
        return try {
            val source = packageManager.getInstallSourceInfo(packageName).packageSource
            source == PackageInstaller.PACKAGE_SOURCE_DOWNLOADED_FILE || source == PackageInstaller.PACKAGE_SOURCE_LOCAL_FILE
        } catch (_: Exception) {
            false
        }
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
        val shareChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/share")
        val share = ShareIn(applicationContext, shareChannel)
        shareIn = share
        shareChannel.setMethodCallHandler(share::handle)
        // Videos sent in standard quality (VideoShrink.kt, mobile/lib/services/video_shrink.dart).
        val videoChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/video")
        val shrink = VideoShrink(applicationContext)
        // Video messages (NoteRecorder.kt, mobile/lib/services/note_recorder.dart).
        val notes = NoteRecorder(this, flutterEngine.renderer, videoChannel)
        noteRecorder = notes
        videoChannel.setMethodCallHandler { call, result -> if (!notes.handle(call, result)) shrink.handle(call, result) }
        // Direct file transfers: reading and writing in place, and their foreground service
        // (TransferFiles.kt, mobile/lib/services/transfer_files.dart).
        val files = TransferFiles(this)
        transferFiles = files
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/transfers").setMethodCallHandler(files::handle)
        // Local backups copied into the folder the user picked (BackupFolder.kt,
        // mobile/lib/services/backup_folder.dart).
        val backups = BackupFolder(this)
        backupFolder = backups
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/backups").setMethodCallHandler(backups::handle)
        // Messages without internet: bytes to and from a phone nearby over Bluetooth Low Energy
        // (NearbyLink.kt).
        val near = NearbyLink(this)
        nearby = near
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/nearby").setMethodCallHandler(near::handle)
        EventChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/nearby/events").setStreamHandler(near)
        // Passkeys: getting back into the account or adding this phone (Passkeys.kt,
        // mobile/lib/services/passkeys.dart).
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/passkeys").setMethodCallHandler(Passkeys(this)::handle)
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
                // Screen sharing: the service's screen capture type (Android 14 requires it).
                "screenCapture" -> result.success(CallService.setScreenCapture(call.arguments == true))
                else -> result.notImplemented()
            }
        }
        // The audio output of calls (AudioRoutes.kt, mobile/lib/state/audio_route.dart). It
        // routes alone: flutter_webrtc's own router (audioswitch) is never started, otherwise it
        // would switch the output too whenever a headset comes or goes.
        AudioSwitchManager.setAudioSessionManagementEnabled(false)
        val routesChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/audio_route")
        val routes = AudioRoutes(this, routesChannel)
        audioRoutes = routes
        routesChannel.setMethodCallHandler(routes::handle)
        // Calls registered with the system (TelecomCalls.kt, mobile/lib/services/telecom.dart).
        val telecomChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/telecom")
        TelecomCalls.channel = telecomChannel
        TelecomCalls.onRouteChanged = { routes.refresh() }
        telecomChannel.setMethodCallHandler { call, result -> TelecomCalls.handle(applicationContext, call, result) }
        // Picture-in-picture during a video call (CallPip.kt, mobile/lib/services/call_pip.dart).
        val pipChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/pip")
        val pip = CallPip(this, pipChannel)
        callPip = pip
        pipChannel.setMethodCallHandler(pip::handle)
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
        // Launcher icon (mobile/lib/services/app_icon.dart).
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
        // Phones without Google services: the connection is kept open (KeepAliveService.kt).
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/keepalive").setMethodCallHandler { call, result ->
            when (call.method) {
                "googleServices" -> result.success(KeepAliveService.googleServices(applicationContext))
                "start" -> {
                    KeepAliveService.start(
                        applicationContext,
                        call.argument<String>("title") ?: "",
                        call.argument<String>("text") ?: "",
                        call.argument<String>("channelName") ?: "Connection",
                    )
                    result.success(null)
                }
                "stop" -> {
                    KeepAliveService.stop(applicationContext)
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        }
        // Auto-answer: its foreground service, the permissions it needs, its wake lock
        // (AutoAnswerService.kt, mobile/lib/services/auto_answer_service.dart).
        val autoAnswerChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/auto_answer")
        AutoAnswerService.onHangUp = { handler.post { autoAnswerChannel.invokeMethod("hangUp", null) } }
        autoAnswerChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "start" -> result.success(
                    AutoAnswerService.start(
                        applicationContext,
                        title = call.argument<String>("title") ?: "",
                        text = call.argument<String>("text") ?: "",
                        channelName = call.argument<String>("channelName") ?: "Auto-answer",
                        video = call.argument<Boolean>("video") ?: false,
                    )
                )
                "stop" -> {
                    AutoAnswerService.stop(applicationContext)
                    result.success(null)
                }
                "running" -> result.success(AutoAnswerService.running)
                "inCall" -> result.success(
                    AutoAnswerService.inCall(
                        title = call.argument<String>("title") ?: "",
                        text = call.argument<String>("text") ?: "",
                        hangUp = call.argument<String>("hangUp") ?: "Hang up",
                    )
                )
                "idle" -> {
                    AutoAnswerService.idle()
                    result.success(null)
                }
                "wake" -> {
                    AutoAnswerService.setWake(applicationContext, (call.arguments as? Number)?.toLong() ?: 0L)
                    result.success(null)
                }
                // The microphone, and the camera when [video]: asked at once, answered when the
                // user has decided (onRequestPermissionsResult).
                "permissions" -> {
                    val video = call.arguments == true
                    if (AutoAnswerService.permitted(applicationContext, video) || Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
                        result.success(true)
                    } else if (autoAnswerPermissions != null) {
                        result.success(false)
                    } else {
                        autoAnswerPermissions = result
                        val wanted = mutableListOf(android.Manifest.permission.RECORD_AUDIO)
                        if (video) wanted.add(android.Manifest.permission.CAMERA)
                        requestPermissions(wanted.toTypedArray(), AutoAnswerService.PERMISSION_REQUEST)
                    }
                }
                // An auto-answered call is answered only once this activity is on screen: when the
                // phone is locked or its screen is off, the incoming-call notification's
                // full-screen intent is what brings it up. Android 14+ lets the user (or the
                // store) withdraw that permission; the call then only rings.
                "fullScreenAllowed" -> {
                    val allowed = if (Build.VERSION.SDK_INT >= 34) {
                        (getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager).canUseFullScreenIntent()
                    } else {
                        true
                    }
                    result.success(allowed)
                }
                "fullScreenSettings" -> {
                    val pkg = android.net.Uri.parse("package:$packageName")
                    try {
                        if (Build.VERSION.SDK_INT >= 34) {
                            startActivity(Intent(android.provider.Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT).setData(pkg))
                        } else {
                            startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS).setData(pkg))
                        }
                    } catch (e: Exception) {
                        try {
                            startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS).setData(pkg))
                        } catch (_: Exception) {}
                    }
                    result.success(null)
                }
                // "Display over other apps": with it Android lets the app start its activity from
                // the background (Android 10+ refuses that otherwise), which is how an
                // auto-answer call comes to the front while the phone is in use.
                "overlayAllowed" -> result.success(overlayAllowed())
                "overlaySettings" -> {
                    val pkg = android.net.Uri.parse("package:$packageName")
                    // Since Android 11 this opens the list of every app (the package is ignored, and
                    // Settings refuses its per-app page to other apps): the page tells the user to
                    // tap the app in that list.
                    val opened = listOf(
                        Intent(android.provider.Settings.ACTION_MANAGE_OVERLAY_PERMISSION).setData(pkg),
                        Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS).setData(pkg),
                    ).any { i ->
                        try {
                            startActivity(i)
                            true
                        } catch (_: Exception) {
                            false
                        }
                    }
                    result.success(opened)
                }
                // Android 15+ greys out "display over other apps" for an app installed from a
                // file ("restricted setting") until the user allows restricted settings in the
                // app's info page. True when that block is on, or very likely on.
                "overlayRestricted" -> result.success(!overlayAllowed() && overlayRestricted())
                "appInfo" -> {
                    try {
                        startActivity(
                            Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                                .setData(android.net.Uri.parse("package:$packageName"))
                        )
                    } catch (_: Exception) {}
                    result.success(null)
                }
                // An auto-answer call rings while the app is hidden: the activity is brought to
                // the front (over the lock screen, screen on) so the call is answered on screen.
                // When the phone is in use Android turns the full-screen intent into a banner, and
                // a locked phone with full-screen notifications withdrawn shows only a notification:
                // this start does not depend on either. Only while our incoming-call notification
                // shows and with the tag of our payloads (the same checks as a tap on it), and
                // false when Android would refuse it, so the call then rings visibly as any call.
                "bringToFront" -> {
                    val payload = CallTag.payload(this, call.arguments as? String ?: "")
                    if (payload == null || !overlayAllowed() || !incomingCallNotificationShowing()) {
                        result.success(false)
                    } else {
                        try {
                            startActivity(
                                Intent(this, DialogActivity::class.java)
                                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_REORDER_TO_FRONT or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                                    .putExtra("payload", payload)
                            )
                            result.success(true)
                        } catch (e: Exception) {
                            Log.w("DialogActivity", "cannot bring the call to the front: $e")
                            result.success(false)
                        }
                    }
                }
                // During an auto-answered call the screen stays on, so whoever is near the phone
                // sees that a call is open and who is on it (nobody touches the phone to wake it).
                "keepScreenOn" -> {
                    if (call.arguments == true) {
                        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    } else {
                        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    }
                    result.success(null)
                }
                // The plain settings screen, not the direct request: the user turns the battery
                // restriction off there. Android 12+ has it in the app's own page (Battery →
                // Unrestricted); before that in the list of battery optimizations.
                "batterySettings" -> {
                    val action = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                        android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS
                    } else {
                        android.provider.Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS
                    }
                    val intent = Intent(action)
                    if (action == android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS) {
                        intent.data = android.net.Uri.parse("package:$packageName")
                    }
                    try {
                        startActivity(intent)
                    } catch (e: Exception) {
                        try {
                            startActivity(
                                Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                                    .setData(android.net.Uri.parse("package:$packageName"))
                            )
                        } catch (_: Exception) {}
                    }
                    result.success(null)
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
        // "Why am I not getting messages?" (DeliveryCheck.kt, mobile/lib/services/delivery_check.dart).
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/delivery").setMethodCallHandler(DeliveryCheck(this)::handle)
        // Mobile data or not, for "use less data for calls" (mobile/lib/services/network_type.dart);
        // asked at every call quality check, so a change of network counts within seconds.
        val network = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/network")
        networkWatch?.stop()
        val watch = NetworkWatch(applicationContext) { network.invokeMethod("available", it) }
        networkWatch = watch
        network.setMethodCallHandler { call, result ->
            when (call.method) {
                // The network going away and coming back (NetworkWatch.kt).
                "watch" -> {
                    watch.start()
                    result.success(null)
                }
                "isCellular" -> {
                    val cm = getSystemService(android.content.Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
                    val caps = cm.getNetworkCapabilities(cm.activeNetwork)
                    result.success(
                        caps != null &&
                            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_CELLULAR) &&
                            !caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) &&
                            !caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET)
                    )
                }
                // The type of the network in use, for the call's statistics: wifi, ethernet,
                // cellular, other or none (Wi-Fi or a cable wins when the phone has both).
                "kind" -> {
                    val cm = getSystemService(android.content.Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
                    val caps = cm.activeNetwork?.let { cm.getNetworkCapabilities(it) }
                    result.success(
                        when {
                            caps == null -> "none"
                            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
                            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
                            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
                            else -> "other"
                        }
                    )
                }
                // The phone's model and system for the call's statistics ("Pixel 8",
                // "Android 14"): nothing that names this phone or its owner.
                "device" -> result.success(mapOf("model" to Build.MODEL, "os" to "Android ${Build.VERSION.RELEASE}"))
                else -> result.notImplemented()
            }
        }
        // A phone short of memory (mobile/lib/services/device_class.dart): one Android itself
        // counts as such, or with 3 GB or less.
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dialog/device").setMethodCallHandler { call, result ->
            when (call.method) {
                "lowMemory" -> {
                    val manager = getSystemService(Context.ACTIVITY_SERVICE) as android.app.ActivityManager
                    val memory = android.app.ActivityManager.MemoryInfo().also(manager::getMemoryInfo)
                    result.success(manager.isLowRamDevice || memory.totalMem <= 3L * 1024 * 1024 * 1024)
                }
                // The names of languages in the language of the app (mobile/lib/services/languages.dart).
                "languageNames" -> {
                    val written = java.util.Locale.forLanguageTag(call.argument<String>("in") ?: "en")
                    result.success(call.argument<List<String>>("of").orEmpty().associateWith { code ->
                        val lang = java.util.Locale.forLanguageTag(code)
                        // The script only where it tells two of the app's languages apart.
                        if (code.startsWith("zh")) lang.getDisplayName(written) else lang.getDisplayLanguage(written)
                    })
                }
                // 2 GB or less: the camera of a video call starts smaller still.
                "veryLowMemory" -> {
                    val manager = getSystemService(Context.ACTIVITY_SERVICE) as android.app.ActivityManager
                    val memory = android.app.ActivityManager.MemoryInfo().also(manager::getMemoryInfo)
                    result.success(memory.totalMem <= 2L * 1024 * 1024 * 1024)
                }
                // Off the main thread: the first reading of the list of codecs takes a while.
                "hardwareVp9Encoder" -> Thread {
                    val has = hardwareVp9Encoder()
                    runOnUiThread { result.success(has) }
                }.start()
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
                    applyAccessibilityDataSensitive()
                    result.success(null)
                }
                "accessibilityServices" -> result.success(accessibilityServices())
                "openAccessibilitySettings" -> {
                    try {
                        startActivity(Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS))
                    } catch (_: Exception) {}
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
    /** Android 14+: with screen security on (the same setting as FLAG_SECURE), only accessibility
     *  services that declare themselves accessibility tools (screen readers, switch access and
     *  the like) may read the window's content or receive its events; any other app with
     *  accessibility access (an assistant, for one) gets nothing. Set on the decor view: the root
     *  node itself is then withheld from them, and every view under it inherits it, the Flutter
     *  view included; Flutter's semantics nodes are virtual nodes of that view and their events
     *  carry its flag. Off means AUTO, not NO, so Android's own rule (a view that
     *  filters obscured touches, see setOverlayProtection) still applies. Re-applied on resume:
     *  the Flutter view is added after onCreate by its fragment. */
    private fun applyAccessibilityDataSensitive() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return
        window.decorView.setAccessibilityDataSensitive(
            if (secureWindow) View.ACCESSIBILITY_DATA_SENSITIVE_YES else View.ACCESSIBILITY_DATA_SENSITIVE_AUTO
        )
    }

    override fun onPostResume() {
        super.onPostResume()
        applyAccessibilityDataSensitive()
        nearby?.onResume()
    }

    /** The enabled accessibility services of apps that are not part of the system image, for
     *  the notice that they can read the screen (mobile/lib/services/accessibility_apps.dart
     *  decides which of them it is about). "tool": the service declares itself an accessibility
     *  tool (Android 12+), which Android 14+ lets through applyAccessibilityDataSensitive. */
    private fun accessibilityServices(): Map<String, Any> {
        val list = mutableListOf<Map<String, Any>>()
        try {
            val am = getSystemService(Context.ACCESSIBILITY_SERVICE) as AccessibilityManager
            val seen = mutableSetOf<String>()
            for (info in am.getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK)) {
                val app = info.resolveInfo?.serviceInfo?.applicationInfo ?: continue
                val system = app.flags and (ApplicationInfo.FLAG_SYSTEM or ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) != 0
                if (system || app.packageName == packageName) continue
                val tool = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && info.isAccessibilityTool
                // One entry per app; an app with several services is a tool only if all are.
                val key = app.packageName
                if (!seen.add(key)) {
                    if (!tool) {
                        val i = list.indexOfFirst { it["package"] == key }
                        if (i >= 0) list[i] = list[i] + ("tool" to false)
                    }
                    continue
                }
                val label = try { app.loadLabel(packageManager).toString() } catch (_: Exception) { "" }
                list.add(mapOf("package" to key, "label" to label.ifBlank { key }, "tool" to tool))
            }
        } catch (_: Exception) {}
        return mapOf("sdk" to Build.VERSION.SDK_INT, "services" to list)
    }

    private fun setOverlayProtection(on: Boolean) {
        window.decorView.filterTouchesWhenObscured = on
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) window.setHideOverlayWindows(on)
    }

    override fun onDestroy() {
        // The engine (and any call) goes with the activity.
        if (isFinishing) {
            CallService.onHangUp = null
            CallService.stop(applicationContext)
            TelecomCalls.endAll()
            TelecomCalls.channel = null
            TelecomCalls.onRouteChanged = null
            audioRoutes?.stop()
            KeepAliveService.stop(applicationContext)
            AutoAnswerService.onHangUp = null
            AutoAnswerService.stop(applicationContext)
            transferFiles?.dispose()
        }
        callPip?.dispose()
        callPip = null
        noteRecorder?.dispose()
        noteRecorder = null
        nearby?.dispose()
        nearby = null
        networkWatch?.stop()
        networkWatch = null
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
