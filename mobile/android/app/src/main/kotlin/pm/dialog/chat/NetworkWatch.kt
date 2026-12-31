package pm.dialog.chat

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.Handler
import android.os.Looper

/**
 * Tells when the phone loses its networks, when one is back and when another one takes over
 * (channel "dialog/network", mobile/lib/state/network.dart; iOS: NetworkType in
 * AppDelegate.swift). [onChange] is called on the main thread: whether there is a network.
 */
class NetworkWatch(context: Context, private val onChange: (Boolean) -> Unit) {
    private val connectivity = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    private val main = Handler(Looper.getMainLooper())

    /** Main thread only. */
    private var running = false

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = tell(true)

        // Of the default network: called when no other one takes its place.
        override fun onLost(network: Network) = tell(false)
    }

    private fun tell(available: Boolean) {
        main.post { if (running) onChange(available) }
    }

    /** Main thread. Reports how things are now, too. */
    fun start() {
        stop()
        try {
            // Without a network nothing is reported until there is one.
            val none = connectivity.activeNetwork == null
            connectivity.registerDefaultNetworkCallback(callback)
            running = true
            if (none) onChange(false)
        } catch (_: RuntimeException) {
            // Too many callbacks, or refused: the core notices by itself, only later.
        }
    }

    fun stop() {
        if (!running) return
        running = false
        try {
            connectivity.unregisterNetworkCallback(callback)
        } catch (_: RuntimeException) {}
    }
}
