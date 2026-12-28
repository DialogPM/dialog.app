package pm.dialog.chat

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.BluetoothLeAdvertiser
import android.bluetooth.le.BluetoothLeScanner
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import android.os.SystemClock
import android.util.Log
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.ByteArrayOutputStream
import java.util.UUID

/**
 * Bytes between two phones over Bluetooth Low Energy, for messages without internet (channels
 * "dialog/nearby" and "dialog/nearby/events"). This is only a pipe: what goes through it is
 * already encrypted by the Rust core, and nothing here knows what it means. The iOS app speaks
 * the same contract, so the ids, the two characteristics, the order of the steps and the reasons
 * of "closed" are not free to change on one side.
 *
 * Every phone is a peripheral (advertises the service, runs a GATT server) and a central (scans,
 * connects) at once. A link is one central-peripheral connection, open once the central has
 * subscribed to indications. Each side cuts what it is given into chunks and waits for the other
 * phone to confirm one before the next, so the bytes arrive complete and in order.
 *
 * All state lives on the main thread. Bluetooth answers on binder threads: every callback only
 * copies its arguments and posts, which also keeps their order.
 *
 * Logs carry status codes only, never an address or anything else about the other phone.
 */
// The runtime permissions are checked in power(), before any radio call; a call that still meets
// a missing one (taken back a moment ago) is caught in quietly().
@SuppressLint("MissingPermission")
class NearbyLink(private val activity: Activity) : EventChannel.StreamHandler {
    companion object {
        private const val TAG = "NearbyLink"

        /** onRequestPermissionsResult / onActivityResult of DialogActivity. */
        const val PERMISSION_REQUEST = 4320
        const val ENABLE_REQUEST = 4321

        private val SERVICE: UUID = UUID.fromString("B318961B-0DCE-49F8-8880-48928EB3D2A7")
        private val TO_PERIPHERAL: UUID = UUID.fromString("B318961C-0DCE-49F8-8880-48928EB3D2A7")
        private val TO_CENTRAL: UUID = UUID.fromString("B318961D-0DCE-49F8-8880-48928EB3D2A7")

        /** The standard "client characteristic configuration" descriptor. */
        private val CCCD: UUID = UUID.fromString("00002902-0000-1000-8000-00805F9B34FB")

        // Reasons of "closed", the same words as on iOS.
        private const val DISCONNECTED = "disconnected"
        private const val CONNECT_FAILED = "connect_failed"
        private const val TIMEOUT = "timeout"
        private const val NO_SERVICE = "no_service"
        private const val SUBSCRIBE_FAILED = "subscribe_failed"
        private const val WRITE_FAILED = "write_failed"
        private const val BLUETOOTH_OFF = "bluetooth_off"
        private const val STOPPED = "stopped"
        private const val UNKNOWN_PEER = "unknown_peer"
        private const val LOCAL = "local"

        private const val MAX_MTU = 517
        private const val DEFAULT_MTU = 23

        /** An attribute value is never longer than this, whatever the MTU: with the largest one
         *  a chunk is 512 bytes and not 514, which both systems refuse. */
        private const val MAX_VALUE = 512

        /** A peer is reported at most this often. */
        private const val FOUND_EVERY_MS = 10_000L

        /** Peers remembered. A phone changes its Bluetooth address every quarter of an hour or
         *  so and is then a new peer here, so the list would grow without an end. */
        private const val MAX_PEERS = 256

        /** From connect to an open link, the second attempt included. */
        private const val OPEN_TIMEOUT_MS = 20_000L

        /** A chunk nobody confirms. The Bluetooth stack gives up after 30 s by itself; this is
         *  for phones where that answer gets lost. */
        private const val CHUNK_TIMEOUT_MS = 35_000L

        /** How long a closing link may take to say goodbye (Central.leave). */
        private const val GOODBYE_MS = 2_000L

        /** "GATT error", Android's catch-all: very often gone at the second attempt. */
        private const val STATUS_133 = 133
        private const val RETRY_CONNECT_MS = 600L

        private const val BUSY_RETRY_MS = 60L
        private const val BUSY_RETRIES = 10

        private const val RADIO_RETRY_MS = 10_000L

        /** Android silently ignores an app that starts more than five scans in 30 s. */
        private const val SCAN_WINDOW_MS = 30_000L
        private const val SCANS_PER_WINDOW = 4

        /** Android turns a scan that runs too long (10 minutes on recent versions) into one that
         *  finds nothing by itself; a fresh one starts before that. */
        private const val SCAN_RENEW_MS = 8 * 60_000L
    }

    private class Peer(val id: String, var device: BluetoothDevice) {
        var reportedAt = 0L
    }

    private class Outgoing(val data: ByteArray, val result: MethodChannel.Result) {
        var sent = 0
    }

    private val context: Context = activity.applicationContext
    private val handler = Handler(Looper.getMainLooper())
    private val manager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
    private val adapter: BluetoothAdapter? = manager?.adapter

    private var events: EventChannel.EventSink? = null
    private var lastPower: String? = null
    private var receiver: BroadcastReceiver? = null
    private var disposed = false

    private var permissionResult: MethodChannel.Result? = null
    private var enableResult: MethodChannel.Result? = null

    // What Dart asked for; kept while Bluetooth is off, so both come back with it.
    private var started = false
    private var wantAdvertise = false
    private var wantScan = false

    private var advertiser: BluetoothLeAdvertiser? = null
    private var advertising: AdvertiseCallback? = null
    private var scanner: BluetoothLeScanner? = null
    private var scanning: ScanCallback? = null
    private val scanStarts = ArrayDeque<Long>()
    private var server: Server? = null

    private var lastId = 0

    /** By address, least recently seen first. The addresses never leave this class. */
    private val peers = LinkedHashMap<String, Peer>(16, 0.75f, true)

    /** Links being opened and open ones, by linkId. */
    private val links = LinkedHashMap<String, Link>()

    /** Links already closed for Dart whose connection is still being taken down. */
    private val leaving = mutableSetOf<Central>()

    private val applyLater = Runnable { applyWanted() }
    private val renewScan = Runnable {
        stopScan()
        applyWanted()
    }

    // --- channels -------------------------------------------------------------------------------

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        watchPower()
        when (call.method) {
            "state" -> {
                val power = power()
                result.success(mapOf("supported" to (power != "unsupported"), "power" to power))
            }
            "requestPermission" -> requestPermission(result)
            "requestEnable" -> requestEnable(result)
            "start" -> {
                started = true
                wantAdvertise = call.argument<Boolean>("advertise") ?: false
                wantScan = call.argument<Boolean>("scan") ?: false
                applyWanted()
                result.success(null)
            }
            "stop" -> {
                stop()
                result.success(null)
            }
            "connect" -> {
                val peerId = call.argument<String>("peerId")
                if (peerId == null) {
                    result.error("bad_args", "peerId is missing", null)
                } else {
                    result.success(null)
                    connect(peerId)
                }
            }
            "send" -> {
                val linkId = call.argument<String>("linkId")
                val data = call.argument<ByteArray>("data")
                val link = links[linkId]
                when {
                    linkId == null || data == null -> result.error("bad_args", "linkId or data is missing", null)
                    link == null || !link.open -> result.error("closed", "the link is not open", null)
                    else -> link.send(data, result)
                }
            }
            "close" -> {
                val linkId = call.argument<String>("linkId")
                if (linkId == null) {
                    result.error("bad_args", "linkId is missing", null)
                } else {
                    links[linkId]?.close()
                    result.success(null)
                }
            }
            else -> result.notImplemented()
        }
    }

    override fun onListen(arguments: Any?, sink: EventChannel.EventSink?) {
        events = sink
        watchPower()
    }

    override fun onCancel(arguments: Any?) {
        events = null
    }

    private fun emit(type: String, vararg fields: Pair<String, Any?>) {
        events?.success(mapOf("type" to type, *fields))
    }

    // --- permissions and power ------------------------------------------------------------------

    /** Android 12+ has permissions of its own for nearby devices; before that a scan needs the
     *  location permission (and location switched on in the phone's settings). */
    private fun wantedPermissions(): Array<String> =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            arrayOf(
                Manifest.permission.BLUETOOTH_SCAN,
                Manifest.permission.BLUETOOTH_ADVERTISE,
                Manifest.permission.BLUETOOTH_CONNECT,
            )
        } else {
            arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
        }

    private fun permitted(): Boolean =
        wantedPermissions().all { context.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }

    private fun power(): String = when {
        adapter == null || !context.packageManager.hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE) -> "unsupported"
        !permitted() -> "unauthorized"
        adapter.isEnabled -> "on"
        else -> "off"
    }

    private fun requestPermission(result: MethodChannel.Result) {
        if (permitted()) {
            result.success(true)
        } else if (permissionResult != null) {
            result.success(false)
        } else {
            permissionResult = result
            activity.requestPermissions(wantedPermissions(), PERMISSION_REQUEST)
        }
    }

    /** onRequestPermissionsResult of DialogActivity. */
    fun onPermissionResult() {
        permissionResult?.success(permitted())
        permissionResult = null
        powerChanged()
    }

    /** The system's own question; an app cannot turn Bluetooth on by itself. */
    @Suppress("DEPRECATION")
    private fun requestEnable(result: MethodChannel.Result) {
        when (power()) {
            "on" -> result.success(true)
            "off" -> {
                if (enableResult != null) {
                    result.success(false)
                    return
                }
                enableResult = result
                try {
                    activity.startActivityForResult(Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE), ENABLE_REQUEST)
                } catch (e: Exception) {
                    Log.w(TAG, "the Bluetooth question cannot be shown: ${e.javaClass.simpleName}")
                    enableResult = null
                    result.success(false)
                }
            }
            else -> result.success(false)
        }
    }

    fun onActivityResult(requestCode: Int, resultCode: Int): Boolean {
        if (requestCode != ENABLE_REQUEST) return false
        enableResult?.success(resultCode == Activity.RESULT_OK)
        enableResult = null
        return true
    }

    /** onPostResume of DialogActivity: a permission given in the system settings is told to
     *  nobody, so it is looked at when the user comes back. */
    fun onResume() {
        if (receiver != null) powerChanged()
    }

    /** From the first use on, so that a user who never opens this feature has no receiver. */
    private fun watchPower() {
        if (receiver != null || disposed) return
        lastPower = power()
        val r = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                powerChanged(intent?.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR))
            }
        }
        val filter = IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED)
        // Exported: the broadcast comes from the Bluetooth app, not from the system's own uid,
        // and would not reach a receiver that is not. No other app is allowed to send it.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(r, filter, Context.RECEIVER_EXPORTED)
        } else {
            context.registerReceiver(r, filter)
        }
        receiver = r
    }

    /** [state] is the one of the broadcast, which counts more than the current one: after a quick
     *  off and on everything from before is dead, although Bluetooth is on again by now. */
    private fun powerChanged(state: Int? = null) {
        var now = power()
        if (now == "on" && state != null && state != BluetoothAdapter.STATE_ON) now = "off"
        if (now != "on") takeDown(BLUETOOTH_OFF)
        if (now != lastPower) {
            lastPower = now
            emit("power", "power" to now)
        }
        if (now == "on") applyWanted()
    }

    // --- start and stop -------------------------------------------------------------------------

    /** Brings advertising and scanning to what Dart asked for. Links stay as they are. */
    private fun applyWanted() {
        handler.removeCallbacks(applyLater)
        if (disposed || power() != "on") return
        if (wantAdvertise) startAdvertising() else stopAdvertising()
        if (wantScan) startScan() else stopScan()
    }

    private fun retryLater(delay: Long = RADIO_RETRY_MS) {
        handler.removeCallbacks(applyLater)
        handler.postDelayed(applyLater, delay)
    }

    private fun stop() {
        started = false
        wantAdvertise = false
        wantScan = false
        takeDown(STOPPED)
    }

    private fun takeDown(reason: String) {
        handler.removeCallbacks(applyLater)
        stopAdvertising()
        stopScan()
        for (link in links.values.toList()) link.drop(reason)
        for (link in leaving.toList()) link.finish()
        server?.shut()
        server = null
    }

    /** onDestroy of DialogActivity: the engine goes with the activity, and so does all this. */
    fun dispose() {
        events = null
        disposed = true
        stop()
        receiver?.let { r -> quietly("unregister") { context.unregisterReceiver(r) } }
        receiver = null
        permissionResult = null
        enableResult = null
        handler.removeCallbacksAndMessages(null)
    }

    /** Bluetooth calls throw when the permission or the radio went away a moment before, and a
     *  few phones throw from inside the system's code: that is a failed call, never a crash. */
    private fun <T> quietly(what: String, block: () -> T): T? = try {
        block()
    } catch (e: Exception) {
        Log.w(TAG, "$what: ${e.javaClass.simpleName}")
        null
    }

    // --- advertising ----------------------------------------------------------------------------

    /** The server first: a phone that connects must find the service there. */
    private fun startAdvertising() {
        val current = server
        if (current == null) {
            val fresh = Server()
            if (fresh.start()) server = fresh else retryLater()
            return // Server.onServiceAdded comes back here.
        }
        if (!current.ready || advertising != null) return
        val a = quietly("advertiser") { adapter?.bluetoothLeAdvertiser }
        if (a == null) {
            // Some older phones can only scan: they still find and connect to the others.
            Log.w(TAG, "this phone cannot advertise")
            return
        }
        val callback = object : AdvertiseCallback() {
            override fun onStartFailure(errorCode: Int) {
                if (advertising !== this) return
                Log.w(TAG, "advertising failed: $errorCode")
                advertising = null
                if (errorCode != ADVERTISE_FAILED_FEATURE_UNSUPPORTED) retryLater()
            }
        }
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_BALANCED)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_HIGH)
            .setConnectable(true)
            .setTimeout(0)
            .build()
        // The service and nothing else: no name of the phone, no data that could tell it apart.
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .setIncludeTxPowerLevel(false)
            .addServiceUuid(ParcelUuid(SERVICE))
            .build()
        advertiser = a
        advertising = callback
        if (quietly("advertise") { a.startAdvertising(settings, data, callback) } == null) {
            advertising = null
            retryLater()
        }
    }

    private fun stopAdvertising() {
        val callback = advertising ?: return
        advertising = null
        quietly("stop advertising") { advertiser?.stopAdvertising(callback) }
        advertiser = null
    }

    // --- scanning -------------------------------------------------------------------------------

    private fun startScan() {
        if (scanning != null) return
        val now = SystemClock.elapsedRealtime()
        while (scanStarts.isNotEmpty() && now - scanStarts.first() > SCAN_WINDOW_MS) scanStarts.removeFirst()
        if (scanStarts.size >= SCANS_PER_WINDOW) {
            retryLater(SCAN_WINDOW_MS - (now - scanStarts.first()) + 100)
            return
        }
        val s = quietly("scanner") { adapter?.bluetoothLeScanner }
        if (s == null) {
            retryLater()
            return
        }
        val callback = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                if (scanning === this) found(result)
            }

            override fun onScanFailed(errorCode: Int) {
                if (scanning !== this) return
                Log.w(TAG, "scan failed: $errorCode")
                stopScan()
                retryLater()
            }
        }
        val filter = ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE)).build()
        // Balanced listens a quarter of the time: a phone nearby shows up within seconds, and the
        // radio has time left for the links that are open.
        val settings = ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_BALANCED).build()
        scanStarts.addLast(now)
        scanner = s
        scanning = callback
        if (quietly("scan") { s.startScan(listOf(filter), settings, callback) } == null) {
            scanning = null
            retryLater()
            return
        }
        handler.postDelayed(renewScan, SCAN_RENEW_MS)
    }

    private fun stopScan() {
        handler.removeCallbacks(renewScan)
        val callback = scanning ?: return
        scanning = null
        quietly("stop scan") { scanner?.stopScan(callback) }
        scanner = null
    }

    private fun found(result: ScanResult) {
        val address = result.device.address
        val peer = peers[address] ?: Peer("p${++lastId}", result.device).also {
            peers[address] = it
            if (peers.size > MAX_PEERS) peers.remove(peers.keys.first())
        }
        // The scanned device knows what kind of address it has; one made from the address alone
        // does not, and connecting to it fails on many phones.
        peer.device = result.device
        val now = SystemClock.elapsedRealtime()
        if (peer.reportedAt != 0L && now - peer.reportedAt < FOUND_EVERY_MS) return
        peer.reportedAt = now
        emit("found", "peerId" to peer.id, "rssi" to result.rssi)
    }

    /** Everything that can go wrong is told as a "closed" event, also what fails at once. */
    private fun connect(peerId: String) {
        val peer = peers.values.firstOrNull { it.id == peerId }
        when {
            !started -> emitClosed("l${++lastId}", STOPPED, peerId)
            power() != "on" -> emitClosed("l${++lastId}", BLUETOOTH_OFF, peerId)
            peer == null -> emitClosed("l${++lastId}", UNKNOWN_PEER, peerId)
            // One attempt or link of ours per peer.
            links.values.any { it is Central && it.peer === peer } -> {}
            else -> {
                // A goodbye still under way would unsubscribe the new link as well.
                leaving.filter { it.peer === peer }.forEach { it.finish() }
                val link = Central(peer)
                links[link.id] = link
                link.begin()
            }
        }
    }

    private fun emitClosed(linkId: String, reason: String, peerId: String?) =
        emit("closed", "linkId" to linkId, "reason" to reason, "peerId" to peerId)

    // --- links ----------------------------------------------------------------------------------

    /** What both ends of a link share: the queue of what is to be sent, one chunk at a time. */
    private abstract inner class Link(val role: String, val peerId: String?) {
        val id = "l${++lastId}"
        var mtu = DEFAULT_MTU
        var open = false
            private set
        private var ended = false

        /** A chunk is on its way and not confirmed yet. */
        protected var busy = false
            private set
        private var chunk = 0
        private var refused = 0
        private val queue = ArrayDeque<Outgoing>()
        private val again = Runnable { pump() }
        private val stalled = Runnable { drop(WRITE_FAILED) }

        /** Hands one chunk to Bluetooth; false when it was not taken. */
        protected abstract fun transmit(value: ByteArray): Boolean

        /** Takes the connection down. [polite]: the other phone should be told, if possible. */
        protected abstract fun leave(polite: Boolean)

        protected fun opened() {
            open = true
            emit("link", "linkId" to id, "role" to role, "peerId" to peerId, "mtu" to mtu)
        }

        fun received(value: ByteArray) {
            if (value.isNotEmpty()) emit("data", "linkId" to id, "data" to value)
        }

        fun send(data: ByteArray, result: MethodChannel.Result) {
            queue.addLast(Outgoing(data, result))
            pump()
        }

        private fun pump() {
            handler.removeCallbacks(again)
            if (!open || busy) return
            while (queue.isNotEmpty() && queue.first().let { it.sent == it.data.size }) {
                queue.removeFirst().result.success(null)
            }
            val next = queue.firstOrNull() ?: return
            val size = minOf(mtu - 3, MAX_VALUE, next.data.size - next.sent)
            busy = true
            chunk = size
            if (transmit(next.data.copyOfRange(next.sent, next.sent + size))) {
                refused = 0
                handler.postDelayed(stalled, CHUNK_TIMEOUT_MS)
                return
            }
            busy = false
            // Not taken, so not sent: the stack was busy with something of its own.
            if (++refused > BUSY_RETRIES) drop(WRITE_FAILED) else handler.postDelayed(again, BUSY_RETRY_MS)
        }

        /** The other phone confirmed the chunk, or it failed. After a failure nobody knows
         *  whether it arrived, and a stream with a hole is worth nothing: the link ends. It is
         *  also how an iPhone that closed the link says so, since it cannot hang up itself. */
        fun confirmed(status: Int) {
            if (!busy) return
            busy = false
            handler.removeCallbacks(stalled)
            if (!open) return
            if (status != BluetoothGatt.GATT_SUCCESS) {
                Log.w(TAG, "chunk failed: $status")
                drop(WRITE_FAILED)
                return
            }
            queue.firstOrNull()?.let { it.sent += chunk }
            pump()
        }

        /** Asked for by Dart: the other phone is told. */
        fun close() = end(LOCAL, polite = true)

        /** The connection is gone or useless. */
        fun drop(reason: String) = end(reason, polite = false)

        private fun end(reason: String, polite: Boolean) {
            if (ended) return
            ended = true
            open = false
            handler.removeCallbacks(again)
            handler.removeCallbacks(stalled)
            links.remove(id)
            leave(polite)
            val unsent = queue.toList()
            queue.clear()
            for (o in unsent) o.result.error("closed", reason, null)
            emitClosed(id, reason, peerId)
        }
    }

    private enum class Stage { CONNECTING, MTU, DISCOVERING, SUBSCRIBING, OPEN, LEAVING, DONE }

    /** A link this phone started. The steps to open it go strictly one after the other, since
     *  Android drops a GATT request made while another one is unanswered. */
    private inner class Central(val peer: Peer) : Link("central", peer.id) {
        private var stage = Stage.CONNECTING
        private var gatt: BluetoothGatt? = null
        private var toPeripheral: BluetoothGattCharacteristic? = null
        private var retried = false
        private var unsubscribing = false

        /** Bytes that came before the answer to our subscription. */
        private val early = mutableListOf<ByteArray>()

        private val tooLong = Runnable { drop(TIMEOUT) }
        private val reconnect = Runnable { dial() }
        private val leaveNow = Runnable { finish() }

        fun begin() {
            handler.postDelayed(tooLong, OPEN_TIMEOUT_MS)
            dial()
        }

        private fun dial() {
            gatt = quietly("connect") {
                peer.device.connectGatt(context, false, callback, BluetoothDevice.TRANSPORT_LE)
            }
            if (gatt == null) drop(CONNECT_FAILED)
        }

        /** Runs [block] on the main thread, unless the answer is for a connection given up. */
        private fun on(g: BluetoothGatt, block: () -> Unit) {
            handler.post { if (g === gatt && stage != Stage.DONE) block() }
        }

        private val callback = object : BluetoothGattCallback() {
            override fun onConnectionStateChange(g: BluetoothGatt, status: Int, newState: Int) = on(g) {
                if (newState == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
                    if (stage == Stage.CONNECTING) {
                        stage = Stage.MTU
                        // Without a larger MTU the link is slow, not broken.
                        if (quietly("mtu") { g.requestMtu(MAX_MTU) } != true) discover(g)
                    }
                } else {
                    disconnected(status)
                }
            }

            override fun onMtuChanged(g: BluetoothGatt, value: Int, status: Int) = on(g) {
                if (status == BluetoothGatt.GATT_SUCCESS) mtu = value
                // It also comes unasked, when the other phone changes the MTU of a connection
                // that both use.
                if (stage == Stage.MTU) discover(g)
            }

            override fun onServicesDiscovered(g: BluetoothGatt, status: Int) = on(g) {
                if (stage == Stage.DISCOVERING) {
                    if (status == BluetoothGatt.GATT_SUCCESS) subscribe(g) else drop(NO_SERVICE)
                }
            }

            override fun onDescriptorWrite(g: BluetoothGatt, d: BluetoothGattDescriptor, status: Int) = on(g) {
                if (stage == Stage.SUBSCRIBING) {
                    if (status == BluetoothGatt.GATT_SUCCESS) ready(g) else drop(SUBSCRIBE_FAILED)
                } else if (stage == Stage.LEAVING) {
                    finish()
                }
            }

            override fun onCharacteristicWrite(g: BluetoothGatt, c: BluetoothGattCharacteristic, status: Int) = on(g) {
                confirmed(status)
                if (stage == Stage.LEAVING) unsubscribe()
            }

            // Android 13+ calls this one, older versions the one below; never both.
            override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic, value: ByteArray) =
                arrived(g, c, value)

            @Deprecated("Deprecated in Java")
            @Suppress("DEPRECATION")
            override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic) {
                // Taken here and not on the main thread: the next indication overwrites it.
                arrived(g, c, c.value?.copyOf() ?: return)
            }

            // Android 12+: the other phone's services are not what they were (an iPhone that
            // stopped, for one, which cannot hang up by itself). Looking again would lose what
            // arrives meanwhile, so the link ends and the layer above may connect again.
            override fun onServiceChanged(g: BluetoothGatt) = on(g) {
                if (stage == Stage.OPEN) drop(DISCONNECTED)
            }
        }

        private fun arrived(g: BluetoothGatt, c: BluetoothGattCharacteristic, value: ByteArray) {
            if (c.uuid != TO_CENTRAL) return
            on(g) {
                if (stage == Stage.OPEN) received(value) else if (stage == Stage.SUBSCRIBING) early.add(value)
            }
        }

        private fun disconnected(status: Int) {
            if (status != BluetoothGatt.GATT_SUCCESS) Log.w(TAG, "disconnected: $status")
            when {
                stage == Stage.LEAVING -> finish()
                stage == Stage.CONNECTING && status == STATUS_133 && !retried -> {
                    retried = true
                    quietly("close") { gatt?.close() }
                    gatt = null
                    handler.postDelayed(reconnect, RETRY_CONNECT_MS)
                }
                stage == Stage.OPEN -> drop(DISCONNECTED)
                else -> drop(CONNECT_FAILED)
            }
        }

        private fun discover(g: BluetoothGatt) {
            stage = Stage.DISCOVERING
            if (quietly("discover") { g.discoverServices() } != true) drop(NO_SERVICE)
        }

        private fun subscribe(g: BluetoothGatt) {
            val service = g.getService(SERVICE)
            val incoming = service?.getCharacteristic(TO_CENTRAL)
            val cccd = incoming?.getDescriptor(CCCD)
            toPeripheral = service?.getCharacteristic(TO_PERIPHERAL)
            if (cccd == null || toPeripheral == null) {
                drop(NO_SERVICE)
                return
            }
            stage = Stage.SUBSCRIBING
            val done = quietly("subscribe") {
                g.setCharacteristicNotification(incoming, true) &&
                    write(g, cccd, BluetoothGattDescriptor.ENABLE_INDICATION_VALUE)
            }
            if (done != true) drop(SUBSCRIBE_FAILED)
        }

        private fun ready(g: BluetoothGatt) {
            handler.removeCallbacks(tooLong)
            stage = Stage.OPEN
            // Every chunk waits for its answer, so the time between two radio meetings decides
            // the speed; the link is only up while the app is on screen.
            quietly("priority") { g.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_HIGH) }
            opened()
            early.forEach { received(it) }
            early.clear()
        }

        @Suppress("DEPRECATION")
        private fun write(g: BluetoothGatt, d: BluetoothGattDescriptor, value: ByteArray): Boolean =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                g.writeDescriptor(d, value) == BluetoothStatusCodes.SUCCESS
            } else {
                d.value = value
                g.writeDescriptor(d)
            }

        @Suppress("DEPRECATION")
        override fun transmit(value: ByteArray): Boolean {
            val g = gatt ?: return false
            val c = toPeripheral ?: return false
            val type = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
            return quietly("write") {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    g.writeCharacteristic(c, value, type) == BluetoothStatusCodes.SUCCESS
                } else {
                    c.writeType = type
                    c.value = value
                    g.writeCharacteristic(c)
                }
            } == true
        }

        /** Unsubscribes before hanging up. When the two phones also have a link the other way
         *  round, both share one connection, which then stays up: the subscription is the only
         *  thing that tells the other phone that this link is over. */
        override fun leave(polite: Boolean) {
            handler.removeCallbacks(tooLong)
            handler.removeCallbacks(reconnect)
            if (!polite || stage != Stage.OPEN) {
                finish()
                return
            }
            stage = Stage.LEAVING
            leaving.add(this)
            handler.postDelayed(leaveNow, GOODBYE_MS)
            // With a chunk still unanswered its answer comes first (onCharacteristicWrite).
            if (!busy) unsubscribe()
        }

        private fun unsubscribe() {
            if (unsubscribing) return
            unsubscribing = true
            val g = gatt
            val cccd = g?.getService(SERVICE)?.getCharacteristic(TO_CENTRAL)?.getDescriptor(CCCD)
            val done = g != null && cccd != null &&
                quietly("unsubscribe") { write(g, cccd, BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE) } == true
            if (!done) finish()
        }

        /** The end of the connection itself; close() also frees one of the few client slots the
         *  phone has for all its apps. */
        fun finish() {
            if (stage == Stage.DONE) return
            stage = Stage.DONE
            handler.removeCallbacks(leaveNow)
            leaving.remove(this)
            val g = gatt ?: return
            gatt = null
            quietly("disconnect") { g.disconnect() }
            quietly("close") { g.close() }
        }
    }

    /** A link the other phone started, by subscribing at our server. */
    private inner class Peripheral(
        private val host: Server,
        private val device: BluetoothDevice,
    ) : Link("peripheral", null) {
        private var hangUp = true

        fun begin() {
            // Without a claim of its own the server cannot hang up later: cancelConnection does
            // nothing for a connection the other phone made.
            quietly("claim") { host.gatt?.connect(device, false) }
            opened()
        }

        override fun transmit(value: ByteArray): Boolean = host.indicate(device, value)

        /** Nothing to say goodbye with from this side: when the connection stays up (a link the
         *  other way round), the other phone's next write is refused and it learns it then. */
        override fun leave(polite: Boolean) {
            if (hangUp) host.left(device)
        }

        /** The same phone subscribed again: this link ends, its connection goes on. */
        fun replaced() {
            hangUp = false
            drop(DISCONNECTED)
        }
    }

    /** The GATT server behind the advertising. A phone counts as connected here for any reason
     *  (our own link to it included), so only a subscription makes a link. */
    private inner class Server {
        var gatt: BluetoothGattServer? = null
            private set
        var ready = false
            private set
        private var shut = false

        // By address, for the present connection only.
        private val mtus = HashMap<String, Int>()
        private val open = HashMap<String, Peripheral>()
        private val prepared = HashMap<String, ByteArrayOutputStream>()

        private val toCentral = BluetoothGattCharacteristic(
            TO_CENTRAL,
            BluetoothGattCharacteristic.PROPERTY_INDICATE,
            0,
        ).apply {
            addDescriptor(
                BluetoothGattDescriptor(
                    CCCD,
                    BluetoothGattDescriptor.PERMISSION_READ or BluetoothGattDescriptor.PERMISSION_WRITE,
                ),
            )
        }

        fun start(): Boolean {
            val g = quietly("server") { manager?.openGattServer(context, callback) } ?: return false
            gatt = g
            val service = BluetoothGattService(SERVICE, BluetoothGattService.SERVICE_TYPE_PRIMARY)
            service.addCharacteristic(
                BluetoothGattCharacteristic(
                    TO_PERIPHERAL,
                    BluetoothGattCharacteristic.PROPERTY_WRITE,
                    BluetoothGattCharacteristic.PERMISSION_WRITE,
                ),
            )
            service.addCharacteristic(toCentral)
            if (quietly("service") { g.addService(service) } == true) return true
            shut()
            return false
        }

        fun shut() {
            shut = true
            val g = gatt ?: return
            gatt = null
            quietly("server close") { g.close() }
        }

        /** The link of [device] ended here. */
        fun left(device: BluetoothDevice) {
            open.remove(device.address)
            prepared.remove(device.address)
            quietly("hang up") { gatt?.cancelConnection(device) }
        }

        @Suppress("DEPRECATION")
        fun indicate(device: BluetoothDevice, value: ByteArray): Boolean {
            val g = gatt ?: return false
            return quietly("indicate") {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    g.notifyCharacteristicChanged(device, toCentral, true, value) == BluetoothStatusCodes.SUCCESS
                } else {
                    toCentral.value = value
                    g.notifyCharacteristicChanged(device, toCentral, true)
                }
            } == true
        }

        private fun on(block: () -> Unit) {
            handler.post { if (!shut) block() }
        }

        private fun answer(device: BluetoothDevice, requestId: Int, status: Int, offset: Int, value: ByteArray?) {
            quietly("answer") { gatt?.sendResponse(device, requestId, status, offset, value) }
        }

        private val callback = object : BluetoothGattServerCallback() {
            override fun onServiceAdded(status: Int, service: BluetoothGattService) = on {
                if (status == BluetoothGatt.GATT_SUCCESS) {
                    ready = true
                    applyWanted()
                } else {
                    Log.w(TAG, "the service was not added: $status")
                    shut()
                    if (server === this@Server) server = null
                    retryLater()
                }
            }

            override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) = on {
                if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                    mtus.remove(device.address)
                    prepared.remove(device.address)
                    open[device.address]?.drop(DISCONNECTED)
                }
            }

            override fun onMtuChanged(device: BluetoothDevice, mtu: Int) = on {
                mtus[device.address] = mtu
                open[device.address]?.mtu = mtu
            }

            override fun onDescriptorReadRequest(
                device: BluetoothDevice,
                requestId: Int,
                offset: Int,
                descriptor: BluetoothGattDescriptor,
            ) = on {
                val value = if (open.containsKey(device.address)) {
                    BluetoothGattDescriptor.ENABLE_INDICATION_VALUE
                } else {
                    BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE
                }
                if (offset in 0..value.size) {
                    answer(device, requestId, BluetoothGatt.GATT_SUCCESS, offset, value.copyOfRange(offset, value.size))
                } else {
                    answer(device, requestId, BluetoothGatt.GATT_INVALID_OFFSET, offset, null)
                }
            }

            override fun onDescriptorWriteRequest(
                device: BluetoothDevice,
                requestId: Int,
                descriptor: BluetoothGattDescriptor,
                preparedWrite: Boolean,
                responseNeeded: Boolean,
                offset: Int,
                value: ByteArray?,
            ) = on {
                val fits = descriptor.uuid == CCCD && !preparedWrite && offset == 0 && value?.size == 2
                if (responseNeeded) {
                    val status = if (fits) BluetoothGatt.GATT_SUCCESS else BluetoothGatt.GATT_REQUEST_NOT_SUPPORTED
                    answer(device, requestId, status, offset, value)
                }
                // Bit 1 asks for indications.
                if (fits && value != null) subscription(device, value[0].toInt() and 2 != 0)
            }

            override fun onCharacteristicWriteRequest(
                device: BluetoothDevice,
                requestId: Int,
                characteristic: BluetoothGattCharacteristic,
                preparedWrite: Boolean,
                responseNeeded: Boolean,
                offset: Int,
                value: ByteArray?,
            ) = on {
                val link = open[device.address]
                val bytes = value ?: ByteArray(0)
                val status = when {
                    // Also a link closed on this side whose connection is still up.
                    link == null || characteristic.uuid != TO_PERIPHERAL -> BluetoothGatt.GATT_WRITE_NOT_PERMITTED
                    preparedWrite -> prepare(device.address, offset, bytes)
                    offset != 0 -> BluetoothGatt.GATT_INVALID_OFFSET
                    else -> BluetoothGatt.GATT_SUCCESS
                }
                // Up first, then the answer that lets the other phone send the next chunk.
                if (status == BluetoothGatt.GATT_SUCCESS && !preparedWrite) link?.received(bytes)
                // The answer to a prepared write repeats what came, for the sender to compare.
                if (responseNeeded) answer(device, requestId, status, offset, bytes)
            }

            override fun onExecuteWrite(device: BluetoothDevice, requestId: Int, execute: Boolean) = on {
                val whole = prepared.remove(device.address)
                val link = open[device.address]
                val lost = execute && link == null
                if (execute && whole != null) link?.received(whole.toByteArray())
                val status = if (lost) BluetoothGatt.GATT_WRITE_NOT_PERMITTED else BluetoothGatt.GATT_SUCCESS
                answer(device, requestId, status, 0, null)
            }

            /** For an indication this comes once the other phone has confirmed it. */
            override fun onNotificationSent(device: BluetoothDevice, status: Int) = on {
                open[device.address]?.confirmed(status)
            }
        }

        /** A write longer than the MTU arrives in parts and counts once it is executed. Neither
         *  app sends one on purpose, but the system of the other phone makes one by itself out of
         *  a chunk that turns out too long for the MTU. */
        private fun prepare(address: String, offset: Int, part: ByteArray): Int {
            val whole = prepared.getOrPut(address) { ByteArrayOutputStream() }
            if (offset != whole.size()) return BluetoothGatt.GATT_INVALID_OFFSET
            if (whole.size() + part.size > MAX_VALUE) return BluetoothGatt.GATT_INVALID_ATTRIBUTE_LENGTH
            whole.write(part, 0, part.size)
            return BluetoothGatt.GATT_SUCCESS
        }

        private fun subscription(device: BluetoothDevice, wanted: Boolean) {
            val address = device.address
            val current = open[address]
            if (!wanted) {
                // The central's goodbye; the connection itself may stay up.
                current?.drop(DISCONNECTED)
                return
            }
            // Subscribed again on a connection that never went down: the other app started over,
            // and what was half sent belongs to the old link. Only the link ends, since hanging
            // up would take the new one with it.
            if (current != null) {
                open.remove(address)
                prepared.remove(address)
                current.replaced()
            }
            val link = Peripheral(this, device)
            link.mtu = mtus[address] ?: DEFAULT_MTU
            links[link.id] = link
            open[address] = link
            link.begin()
        }
    }
}
