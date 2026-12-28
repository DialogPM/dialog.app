package pm.dialog.chat

import android.Manifest
import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

/**
 * Where the sound of a call goes: earpiece, loudspeaker, Bluetooth headset or wired headset
 * (mobile/lib/state/audio_route.dart, channel "dialog/audio_route"). Dart decides which route
 * to use; this side lists the routes, switches to the one asked for and reports every change.
 *
 * From "start" to "stop" (the first call's media until no call is left) it also holds the
 * call's audio mode (MODE_IN_COMMUNICATION) and audio focus. flutter_webrtc would otherwise do
 * that through its own router, which also switches the output by itself whenever a headset
 * comes or goes; that router is turned off (DialogActivity.configureFlutterEngine), so only one
 * side ever routes.
 *
 * Android 12+ routes with setCommunicationDevice; older versions with the loudspeaker flag and
 * Bluetooth SCO. Reading the name of a Bluetooth headset on Android 12+ may need
 * BLUETOOTH_CONNECT: it is asked once per launch, during a call, when a headset is there. Without
 * it the headset is still listed (as "Bluetooth").
 *
 * While the call is registered with the system (TelecomCalls.kt, Android 8+), a switch goes
 * through the call's connection instead; the state is still read from AudioManager, which the
 * system keeps in step.
 */
class AudioRoutes(private val activity: Activity, private val channel: MethodChannel) {
    companion object {
        const val PERMISSION_REQUEST = 4317
    }

    private val context: Context = activity.applicationContext
    private val am = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val handler = Handler(Looper.getMainLooper())

    private var active = false
    /** AudioFocusRequest on Android 8+. */
    private var focusRequest: Any? = null
    private val focusListener = AudioManager.OnAudioFocusChangeListener { }
    /** AudioManager.OnCommunicationDeviceChangedListener on Android 12+. */
    private var deviceListener: Any? = null
    private var askedBluetooth = false
    private var lastSent: Map<String, Any?>? = null

    // Android 11 and older: Bluetooth SCO, which connects a moment after it is asked for.
    private var scoWanted = false
    private var scoConnected = false
    private var scoReceiver: BroadcastReceiver? = null

    private val deviceCallback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
            askBluetoothIfNeeded()
            report()
        }

        override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) = report()
    }

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        try {
            when (call.method) {
                "start" -> {
                    start()
                    result.success(sent(state()))
                }
                "stop" -> {
                    stop()
                    result.success(null)
                }
                "state" -> result.success(state())
                "select" -> {
                    select(call.argument<String>("kind") ?: "", call.argument<String>("id") ?: "")
                    result.success(sent(state()))
                }
                else -> result.notImplemented()
            }
        } catch (e: Throwable) {
            result.error("audio_route", e.message, null)
        }
    }

    /** BLUETOOTH_CONNECT was answered: the headset's name may be readable now. */
    fun onPermissionResult() = report()

    /** The system moved the call's audio (a connection of TelecomCalls.kt). */
    fun refresh() = report()

    private fun start() {
        if (active) return
        active = true
        lastSent = null
        requestFocus()
        am.mode = AudioManager.MODE_IN_COMMUNICATION
        am.registerAudioDeviceCallback(deviceCallback, handler)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val listener = AudioManager.OnCommunicationDeviceChangedListener { report() }
            am.addOnCommunicationDeviceChangedListener(context.mainExecutor, listener)
            deviceListener = listener
        } else {
            registerScoReceiver()
        }
        askBluetoothIfNeeded()
    }

    @Suppress("DEPRECATION")
    fun stop() {
        if (!active) return
        active = false
        am.unregisterAudioDeviceCallback(deviceCallback)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (deviceListener as? AudioManager.OnCommunicationDeviceChangedListener)?.let {
                am.removeOnCommunicationDeviceChangedListener(it)
            }
            deviceListener = null
            am.clearCommunicationDevice()
        } else {
            unregisterScoReceiver()
            stopSco()
            am.isSpeakerphoneOn = false
        }
        am.mode = AudioManager.MODE_NORMAL
        abandonFocus()
    }

    // --- routes ----------------------------------------------------------------------------

    private fun kindOf(type: Int): String? = when (type) {
        AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> "earpiece"
        AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> "speaker"
        AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
        AudioDeviceInfo.TYPE_BLE_HEADSET,
        AudioDeviceInfo.TYPE_BLE_SPEAKER,
        AudioDeviceInfo.TYPE_HEARING_AID -> "bluetooth"
        AudioDeviceInfo.TYPE_WIRED_HEADSET,
        AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
        AudioDeviceInfo.TYPE_USB_HEADSET -> "wired"
        else -> null
    }

    private fun route(kind: String, d: AudioDeviceInfo): Map<String, String> = mapOf(
        "kind" to kind,
        "id" to d.id.toString(),
        // Only a headset's name is shown; the built-in ones carry the phone's model.
        "name" to if (kind == "bluetooth") (d.productName?.toString() ?: "") else "",
    )

    private fun state(): Map<String, Any?> {
        val routes = ArrayList<Map<String, String>>()
        var current: Map<String, String>? = null
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            for (d in am.availableCommunicationDevices) {
                val kind = kindOf(d.type) ?: continue
                routes.add(route(kind, d))
            }
            val c = am.communicationDevice
            val kind = if (c != null) kindOf(c.type) else null
            if (c != null && kind != null) current = route(kind, c)
        } else {
            var earpiece: AudioDeviceInfo? = null
            var speaker: AudioDeviceInfo? = null
            var bluetooth: AudioDeviceInfo? = null
            var wired: AudioDeviceInfo? = null
            for (d in am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)) {
                when (d.type) {
                    AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> if (earpiece == null) earpiece = d
                    AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> if (speaker == null) speaker = d
                    AudioDeviceInfo.TYPE_BLUETOOTH_SCO -> if (bluetooth == null) bluetooth = d
                    AudioDeviceInfo.TYPE_WIRED_HEADSET,
                    AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                    AudioDeviceInfo.TYPE_USB_HEADSET -> if (wired == null) wired = d
                }
            }
            // With a headset plugged in, a call cannot be sent to the earpiece on these
            // versions (without the loudspeaker or Bluetooth, the sound goes to the headset).
            if (wired != null) earpiece = null
            earpiece?.let { routes.add(route("earpiece", it)) }
            speaker?.let { routes.add(route("speaker", it)) }
            wired?.let { routes.add(route("wired", it)) }
            bluetooth?.let { routes.add(route("bluetooth", it)) }
            @Suppress("DEPRECATION")
            val speakerOn = am.isSpeakerphoneOn
            @Suppress("DEPRECATION")
            val scoOn = scoConnected || am.isBluetoothScoOn
            val b = bluetooth
            val w = wired
            val e = earpiece
            val s = speaker
            current = when {
                speakerOn && s != null -> route("speaker", s)
                scoOn && b != null -> route("bluetooth", b)
                w != null -> route("wired", w)
                e != null -> route("earpiece", e)
                else -> null
            }
        }
        return mapOf("routes" to routes, "current" to current)
    }

    @Suppress("DEPRECATION")
    private fun select(kind: String, id: String) {
        if (!active) return
        // A call the system knows (TelecomCalls.kt) is routed through its connection: the
        // system routes that call and would undo a switch made behind its back.
        if (TelecomCalls.current()?.route(kind, id) == true) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val devices = am.availableCommunicationDevices
            val target = devices.firstOrNull { it.id.toString() == id && kindOf(it.type) == kind }
                ?: devices.firstOrNull { kindOf(it.type) == kind }
                ?: return
            if (!am.setCommunicationDevice(target)) Log.w("AudioRoutes", "setCommunicationDevice($kind) refused")
            return
        }
        when (kind) {
            "speaker" -> {
                stopSco()
                am.isSpeakerphoneOn = true
            }
            "bluetooth" -> {
                am.isSpeakerphoneOn = false
                startSco()
            }
            else -> {
                stopSco()
                am.isSpeakerphoneOn = false
            }
        }
    }

    /** Sends the state to Dart (once per change). */
    private fun report() {
        handler.post {
            if (!active) return@post
            val s = state()
            if (s == lastSent) return@post
            lastSent = s
            channel.invokeMethod("changed", s)
        }
    }

    /** What Dart got in a reply, so the same state is not reported again right after. */
    private fun sent(s: Map<String, Any?>): Map<String, Any?> {
        lastSent = s
        return s
    }

    // --- Bluetooth -------------------------------------------------------------------------

    private fun askBluetoothIfNeeded() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S || askedBluetooth || !active) return
        if (activity.checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED) return
        if (am.availableCommunicationDevices.none { kindOf(it.type) == "bluetooth" }) return
        askedBluetooth = true
        activity.requestPermissions(arrayOf(Manifest.permission.BLUETOOTH_CONNECT), PERMISSION_REQUEST)
    }

    @Suppress("DEPRECATION")
    private fun startSco() {
        scoWanted = true
        am.startBluetoothSco()
        am.isBluetoothScoOn = true
    }

    @Suppress("DEPRECATION")
    private fun stopSco() {
        if (scoWanted || am.isBluetoothScoOn) {
            am.stopBluetoothSco()
            am.isBluetoothScoOn = false
        }
        scoWanted = false
        scoConnected = false
    }

    private fun registerScoReceiver() {
        if (scoReceiver != null) return
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                val state = intent?.getIntExtra(AudioManager.EXTRA_SCO_AUDIO_STATE, AudioManager.SCO_AUDIO_STATE_ERROR)
                when (state) {
                    AudioManager.SCO_AUDIO_STATE_CONNECTED -> scoConnected = true
                    AudioManager.SCO_AUDIO_STATE_DISCONNECTED -> scoConnected = false
                    else -> return
                }
                report()
            }
        }
        val filter = IntentFilter(AudioManager.ACTION_SCO_AUDIO_STATE_UPDATED)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(receiver, filter, Context.RECEIVER_EXPORTED)
        } else {
            context.registerReceiver(receiver, filter)
        }
        scoReceiver = receiver
    }

    private fun unregisterScoReceiver() {
        scoReceiver?.let {
            try {
                context.unregisterReceiver(it)
            } catch (e: IllegalArgumentException) {
                // Already gone.
            }
        }
        scoReceiver = null
    }

    // --- audio focus -----------------------------------------------------------------------

    private fun requestFocus() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build()
                )
                .setOnAudioFocusChangeListener(focusListener, handler)
                .build()
            am.requestAudioFocus(request)
            focusRequest = request
        } else {
            @Suppress("DEPRECATION")
            am.requestAudioFocus(focusListener, AudioManager.STREAM_VOICE_CALL, AudioManager.AUDIOFOCUS_GAIN)
        }
    }

    private fun abandonFocus() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            (focusRequest as? AudioFocusRequest)?.let { am.abandonAudioFocusRequest(it) }
            focusRequest = null
        } else {
            @Suppress("DEPRECATION")
            am.abandonAudioFocus(focusListener)
        }
    }
}
