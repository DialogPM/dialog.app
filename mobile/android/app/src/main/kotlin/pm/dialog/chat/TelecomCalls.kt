package pm.dialog.chat

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.OutcomeReceiver
import android.telecom.CallAudioState
import android.telecom.CallEndpoint
import android.telecom.CallEndpointException
import android.telecom.Connection
import android.telecom.ConnectionRequest
import android.telecom.ConnectionService
import android.telecom.DisconnectCause
import android.telecom.PhoneAccount
import android.telecom.PhoneAccountHandle
import android.telecom.TelecomManager
import android.telecom.VideoProfile
import android.util.Log
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

/**
 * Calls registered with the system's telephony framework (Telecom) as a self-managed calling app,
 * Android 8+ (mobile/lib/services/telecom.dart, channel "dialog/telecom"). The system then knows
 * a call of ours is in progress:
 *
 * - a car's or a headset's Bluetooth buttons answer and hang up our calls;
 * - an incoming phone (GSM) call puts ours on hold when it is answered (we mute; the user
 *   unmutes to take ours back), and an emergency call ends ours;
 * - when the system cannot take another call (an emergency call is in progress), an incoming
 *   call of ours is refused and the caller hears that we are busy;
 * - while a connection is up, the audio output of the call (AudioRoutes.kt) is switched through
 *   the connection, so the system's routing and ours never fight.
 *
 * Everything is a fallback-safe extra: when the system refuses the account or a call, the call
 * goes on as before (its foreground service, CallService.kt, and AudioRoutes routing directly).
 * The call logic stays in Dart (state/call_telecom.dart); this side only mirrors it.
 *
 * "Calls in the phone's call history" (mobile/lib/state/call_identity.dart), Android 10+: the
 * account is registered with EXTRA_LOG_SELF_MANAGED_CALLS and a one-to-one call gets the address
 * sip:<the peer's account number or id>@<server host> (the system logs only sip: and tel:
 * addresses; tel: is never used, the phone would dial it as a phone number). Our own call id
 * then travels in the request's extras. A call the system places from that log arrives in
 * onCreateOutgoingConnection without our id: it is handed to Dart ("takeCallBack"), which
 * starts the real call, and the system's request itself is cancelled. Off: the address is
 * dialog:<call id> and nothing is logged, as before. The two settings in effect are kept here
 * (SharedPreferences), written by Dart whenever they change.
 */
object TelecomCalls {
    private const val TAG = "TelecomCalls"
    private const val ACCOUNT_ID = "dialog"
    private const val SCHEME = "dialog"
    /** The only scheme besides tel: whose calls the system logs (tel: would be dialed by the phone). */
    private const val SCHEME_LOGGED = PhoneAccount.SCHEME_SIP
    /** Our call id in a request's extras (the address names the peer when calls are logged). */
    private const val EXTRA_CALL_ID = "pm.dialog.chat.CALL_ID"
    private const val PREFS = "dialog_calls"
    private const val PREF_SHOW_CALLER = "show_caller"
    private const val PREF_HISTORY = "system_history"

    private val handler = Handler(Looper.getMainLooper())

    /** Set by DialogActivity while the Flutter engine runs. */
    @Volatile
    var channel: MethodChannel? = null

    /** The connection's audio output changed (AudioRoutes reports it to Dart). */
    @Volatile
    var onRouteChanged: (() -> Unit)? = null

    private val connections = HashMap<String, DialogConnection>()
    /** Display names of calls handed to Telecom and not created yet. */
    private val pendingNames = HashMap<String, String>()
    /** Address -> call id of calls handed to Telecom and not created yet (in case the extras are lost). */
    private val pendingIds = HashMap<String, String>()
    private var registered = false
    private var label: String? = null
    /** A call placed from the phone's call log, until Dart takes it: the peer's reference and video. */
    private var callBack: Pair<String, Boolean>? = null

    @Suppress("DEPRECATION")
    fun available(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return false
        val pm = context.packageManager
        // Phones without telephony (some tablets) may lack the framework.
        return pm.hasSystemFeature(PackageManager.FEATURE_CONNECTION_SERVICE) ||
            pm.hasSystemFeature(PackageManager.FEATURE_TELECOM)
    }

    private fun handle(context: Context) = PhoneAccountHandle(ComponentName(context, DialogConnectionService::class.java), ACCOUNT_ID)

    private fun telecom(context: Context) = context.getSystemService(Context.TELECOM_SERVICE) as TelecomManager

    private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    /** The system can log our calls (Android 10+). */
    fun historySupported(context: Context) = available(context) && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q

    /** "Calls in the phone's call history" is on and can work here. */
    private fun historyOn(context: Context) = historySupported(context) && prefs(context).getBoolean(PREF_HISTORY, true)

    /** Registers our phone account once per launch (also refreshes its label and whether the system logs our calls). */
    private fun register(context: Context, label: String): Boolean {
        if (registered) return true
        this.label = label
        return try {
            val builder = PhoneAccount.builder(handle(context), label)
                .setCapabilities(PhoneAccount.CAPABILITY_SELF_MANAGED or PhoneAccount.CAPABILITY_SUPPORTS_VIDEO_CALLING or PhoneAccount.CAPABILITY_VIDEO_CALLING)
                .setSupportedUriSchemes(listOf(SCHEME, SCHEME_LOGGED))
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                builder.setExtras(Bundle().apply { putBoolean(PhoneAccount.EXTRA_LOG_SELF_MANAGED_CALLS, historyOn(context)) })
            }
            telecom(context).registerPhoneAccount(builder.build())
            registered = true
            true
        } catch (e: Exception) {
            Log.w(TAG, "registerPhoneAccount: $e")
            false
        }
    }

    /** The address of a call: the peer's reference when calls are logged, else our call id. */
    private fun addressOf(context: Context, id: String, ref: String?, host: String?): Uri {
        val okRef = ref != null && Regex("^[0-9A-Za-z-]{1,64}$").matches(ref)
        val okHost = host != null && Regex("^[0-9A-Za-z.-]{1,253}$").matches(host)
        return if (okRef && okHost && historyOn(context)) Uri.parse("$SCHEME_LOGGED:$ref@$host") else Uri.fromParts(SCHEME, id, null)
    }

    /** Settings and call-backs, answered whether or not the telephony framework is there. */
    private fun handleSettings(context: Context, call: MethodCall, result: MethodChannel.Result): Boolean {
        when (call.method) {
            "setSystemPrefs" -> {
                val history = call.argument<Boolean>("history") ?: true
                val p = prefs(context)
                val changed = p.getBoolean(PREF_HISTORY, true) != history
                p.edit()
                    .putBoolean(PREF_SHOW_CALLER, call.argument<Boolean>("show_caller") ?: true)
                    .putBoolean(PREF_HISTORY, history)
                    .apply()
                // The system learns at once whether to log our calls (the account is registered again).
                // (During a call: at the next one.)
                if (changed && registered) {
                    registered = false
                    if (connections.isEmpty()) register(context, label ?: "Dialog")
                }
                result.success(null)
            }
            "historySupported" -> result.success(historySupported(context))
            "takeCallBack" -> {
                val c = callBack
                callBack = null
                result.success(c?.let { mapOf("handle" to it.first, "video" to it.second) })
            }
            else -> return false
        }
        return true
    }

    fun handle(context: Context, call: MethodCall, result: MethodChannel.Result) {
        if (handleSettings(context, call, result)) return
        if (!available(context)) {
            result.success(false)
            return
        }
        val id = call.argument<String>("call_id") ?: ""
        try {
            when (call.method) {
                "startCall", "reportIncoming" -> {
                    if (id.isEmpty() || connections.containsKey(id) || !register(context, call.argument<String>("label") ?: "Dialog")) {
                        result.success(false)
                        return
                    }
                    val video = call.argument<Boolean>("video") ?: false
                    pendingNames[id] = call.argument<String>("name") ?: ""
                    val tm = telecom(context)
                    val address = addressOf(context, id, call.argument<String>("handle"), call.argument<String>("host"))
                    pendingIds[address.toString()] = id
                    val videoState = if (video) VideoProfile.STATE_BIDIRECTIONAL else VideoProfile.STATE_AUDIO_ONLY
                    if (call.method == "startCall") {
                        if (!tm.isOutgoingCallPermitted(handle(context))) {
                            forgetPending(id)
                            result.success(false)
                            return
                        }
                        val extras = Bundle().apply {
                            putParcelable(TelecomManager.EXTRA_PHONE_ACCOUNT_HANDLE, handle(context))
                            putInt(TelecomManager.EXTRA_START_CALL_WITH_VIDEO_STATE, videoState)
                            // What reaches onCreateOutgoingConnection as the request's extras.
                            putBundle(TelecomManager.EXTRA_OUTGOING_CALL_EXTRAS, Bundle().apply { putString(EXTRA_CALL_ID, id) })
                        }
                        tm.placeCall(address, extras)
                    } else {
                        if (!tm.isIncomingCallPermitted(handle(context))) {
                            forgetPending(id)
                            // An emergency call (or more calls than the phone can hold): busy.
                            result.success("busy")
                            return
                        }
                        val extras = Bundle().apply {
                            putParcelable(TelecomManager.EXTRA_INCOMING_CALL_ADDRESS, address)
                            putInt(TelecomManager.EXTRA_INCOMING_VIDEO_STATE, videoState)
                            // Handed to onCreateIncomingConnection as the request's extras.
                            putString(EXTRA_CALL_ID, id)
                        }
                        tm.addNewIncomingCall(handle(context), extras)
                    }
                    result.success(true)
                }
                "active" -> {
                    connections[id]?.let { if (it.state != Connection.STATE_ACTIVE) it.setActive() }
                    result.success(null)
                }
                "setMuted" -> {
                    val c = connections[id]
                    // Unmuted in the app while held (a phone call took over): ours is back.
                    if (c != null && c.state == Connection.STATE_HOLDING && call.argument<Boolean>("muted") == false) c.setActive()
                    result.success(null)
                }
                "update" -> {
                    connections[id]?.let { c ->
                        c.setCallerDisplayName(call.argument<String>("name") ?: "", TelecomManager.PRESENTATION_ALLOWED)
                        c.setVideoState(if (call.argument<Boolean>("video") == true) VideoProfile.STATE_BIDIRECTIONAL else VideoProfile.STATE_AUDIO_ONLY)
                    }
                    result.success(null)
                }
                "end" -> {
                    forgetPending(id)
                    val c = connections.remove(id)
                    if (c != null) {
                        val cause = when (call.argument<String>("reason")) {
                            "remote" -> DisconnectCause.REMOTE
                            "missed" -> DisconnectCause.MISSED
                            "rejected" -> DisconnectCause.REJECTED
                            "busy" -> DisconnectCause.BUSY
                            "failed" -> DisconnectCause.ERROR
                            else -> DisconnectCause.LOCAL
                        }
                        c.setDisconnected(DisconnectCause(cause))
                        c.destroy()
                    }
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        } catch (e: Exception) {
            // SecurityException (account disabled by the user), IllegalArgumentException...:
            // the call goes on without the system knowing.
            Log.w(TAG, "${call.method}: $e")
            forgetPending(id)
            result.success(false)
        }
    }

    /** The connection that carries the call's audio now, if any. */
    fun current(): DialogConnection? =
        connections.values.firstOrNull { it.state == Connection.STATE_ACTIVE || it.state == Connection.STATE_DIALING }

    /** Every connection is dropped (the app's process is going away). */
    fun endAll() {
        for (c in connections.values) {
            c.setDisconnected(DisconnectCause(DisconnectCause.LOCAL))
            c.destroy()
        }
        connections.clear()
        pendingNames.clear()
        pendingIds.clear()
    }

    private fun forgetPending(id: String) {
        pendingNames.remove(id)
        pendingIds.values.removeAll { it == id }
    }

    /** Our call id of a request: from its extras, else from the address it was handed with. */
    private fun idOf(request: ConnectionRequest?): String? {
        val address = request?.address ?: return null
        val fromExtras = request.extras?.getString(EXTRA_CALL_ID)
            ?: request.extras?.getBundle(TelecomManager.EXTRA_OUTGOING_CALL_EXTRAS)?.getString(EXTRA_CALL_ID)
            ?: request.extras?.getBundle(TelecomManager.EXTRA_INCOMING_CALL_EXTRAS)?.getString(EXTRA_CALL_ID)
        val id = fromExtras ?: pendingIds[address.toString()]
            ?: address.schemeSpecificPart?.takeIf { address.scheme == SCHEME && pendingNames.containsKey(it) }
        if (id != null) pendingIds.remove(address.toString())
        return id
    }

    internal fun create(context: Context, req: ConnectionRequest?, incoming: Boolean): Connection? {
        val request = req ?: return null
        val id = idOf(request)
        if (id == null) {
            // Not one of ours: a call placed by the system from its call log (a call-back).
            if (!incoming) return callBackFromLog(context, request)
            return null
        }
        val c = DialogConnection(id, context.applicationContext)
        c.setAddress(request.address, TelecomManager.PRESENTATION_ALLOWED)
        c.setCallerDisplayName(pendingNames.remove(id) ?: "", TelecomManager.PRESENTATION_ALLOWED)
        c.setVideoState(request.videoState)
        if (incoming) c.setRinging() else c.setDialing()
        connections[id] = c
        return c
    }

    internal fun failed(request: ConnectionRequest?, incoming: Boolean) {
        val id = idOf(request) ?: return
        pendingNames.remove(id)
        send("failed", mapOf("call_id" to id, "incoming" to incoming))
    }

    /**
     * A call the system placed from its call log on our account: the peer's reference (the user
     * part of sip:<reference>@<host>) waits for Dart, which opens the chat and starts the real
     * call; the app is brought up for it. The system's own request is cancelled (the real call
     * is registered again by Dart, under its own id).
     */
    private fun callBackFromLog(context: Context, request: ConnectionRequest?): Connection {
        val ref = request?.address?.takeIf { it.scheme == SCHEME_LOGGED }?.schemeSpecificPart?.substringBefore('@')?.trim()
        if (!ref.isNullOrEmpty()) {
            callBack = Pair(ref, VideoProfile.isVideo(request?.videoState ?: VideoProfile.STATE_AUDIO_ONLY))
            send("callBackPending", emptyMap())
            try {
                context.startActivity(
                    Intent(context, DialogActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
                )
            } catch (e: Exception) {
                // Refused in the background on some versions: the request waits for the next start.
                Log.w(TAG, "call back: $e")
            }
        }
        return Connection.createCanceledConnection()
    }

    internal fun gone(c: DialogConnection) {
        if (connections[c.callId] === c) connections.remove(c.callId)
    }

    internal fun send(method: String, args: Map<String, Any?>) {
        handler.post { channel?.invokeMethod(method, args) }
    }
}

/** One call of ours as the system sees it. */
class DialogConnection(val callId: String, private val context: Context) : Connection() {
    /** Android 14+: where the call's audio may go, and where it goes. */
    private var endpoints: List<Any> = emptyList()

    init {
        connectionProperties = PROPERTY_SELF_MANAGED
        connectionCapabilities = CAPABILITY_HOLD or CAPABILITY_SUPPORT_HOLD or CAPABILITY_MUTE
        audioModeIsVoip = true
    }

    private fun event(method: String, extra: Map<String, Any?> = emptyMap()) =
        TelecomCalls.send(method, mapOf("call_id" to callId) + extra)

    private fun endedBySystem() {
        TelecomCalls.gone(this)
        setDisconnected(DisconnectCause(DisconnectCause.LOCAL))
        destroy()
        event("end")
    }

    // A car kit or headset answered, or the system's own screens did.
    override fun onAnswer() = event("answer")

    override fun onAnswer(videoState: Int) = event("answer")

    override fun onReject() = endedBySystem()

    override fun onDisconnect() = endedBySystem()

    override fun onAbort() = endedBySystem()

    override fun onHold() {
        setOnHold()
        event("hold", mapOf("held" to true))
    }

    override fun onUnhold() {
        setActive()
        event("hold", mapOf("held" to false))
    }

    // The app rings by itself (its own notification and ringtone).
    override fun onShowIncomingCallUi() {}

    @Deprecated("Deprecated in Java")
    override fun onCallAudioStateChanged(state: CallAudioState?) {
        TelecomCalls.onRouteChanged?.invoke()
    }

    override fun onCallEndpointChanged(callEndpoint: CallEndpoint) {
        TelecomCalls.onRouteChanged?.invoke()
    }

    override fun onAvailableCallEndpointsChanged(availableEndpoints: List<CallEndpoint>) {
        endpoints = availableEndpoints
        TelecomCalls.onRouteChanged?.invoke()
    }

    /**
     * Sends the call's audio to [kind] ("earpiece", "speaker", "bluetooth", "wired"); [id] is the
     * AudioDeviceInfo id AudioRoutes listed (picks one of several Bluetooth headsets by its name).
     * False when the connection cannot do it (AudioRoutes then switches directly).
     */
    @Suppress("DEPRECATION")
    fun route(kind: String, id: String): Boolean {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
        val name = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
            .firstOrNull { it.id.toString() == id }?.productName?.toString()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val type = when (kind) {
                "earpiece" -> CallEndpoint.TYPE_EARPIECE
                "speaker" -> CallEndpoint.TYPE_SPEAKER
                "bluetooth" -> CallEndpoint.TYPE_BLUETOOTH
                "wired" -> CallEndpoint.TYPE_WIRED_HEADSET
                else -> return false
            }
            val list = endpoints.filterIsInstance<CallEndpoint>().filter { it.endpointType == type }
            val target = list.firstOrNull { name != null && it.endpointName.toString() == name } ?: list.firstOrNull() ?: return false
            requestCallEndpointChange(target, context.mainExecutor, object : OutcomeReceiver<Void, CallEndpointException> {
                override fun onResult(result: Void?) {
                    TelecomCalls.onRouteChanged?.invoke()
                }

                override fun onError(error: CallEndpointException) {
                    Log.w("TelecomCalls", "requestCallEndpointChange($kind): $error")
                }
            })
            return true
        }
        val route = when (kind) {
            "earpiece" -> CallAudioState.ROUTE_EARPIECE
            "speaker" -> CallAudioState.ROUTE_SPEAKER
            "bluetooth" -> CallAudioState.ROUTE_BLUETOOTH
            "wired" -> CallAudioState.ROUTE_WIRED_HEADSET
            else -> return false
        }
        val state = callAudioState ?: return false
        if (state.supportedRouteMask and route == 0) return false
        if (route == CallAudioState.ROUTE_BLUETOOTH && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && name != null) {
            val device = try {
                state.supportedBluetoothDevices.firstOrNull { it.name == name }
            } catch (e: SecurityException) {
                // Reading a headset's name needs BLUETOOTH_CONNECT.
                null
            }
            if (device != null) {
                requestBluetoothAudio(device)
                return true
            }
        }
        setAudioRoute(route)
        return true
    }
}

/** Telecom's entry point for our calls (manifest: BIND_TELECOM_CONNECTION_SERVICE). */
class DialogConnectionService : ConnectionService() {
    override fun onCreateOutgoingConnection(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest?): Connection? =
        TelecomCalls.create(this, request, incoming = false)

    override fun onCreateIncomingConnection(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest?): Connection? =
        TelecomCalls.create(this, request, incoming = true)

    override fun onCreateOutgoingConnectionFailed(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest?) =
        TelecomCalls.failed(request, incoming = false)

    override fun onCreateIncomingConnectionFailed(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest?) =
        TelecomCalls.failed(request, incoming = true)
}
