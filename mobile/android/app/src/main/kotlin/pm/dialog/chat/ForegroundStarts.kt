package pm.dialog.chat

import android.content.Context
import android.content.Intent
import android.os.Build
import android.util.Log

/**
 * The starts of one foreground service that Android has accepted but not yet delivered to
 * onStartCommand, and a stop asked for meanwhile.
 *
 * After startForegroundService() the service must reach startForeground(). A service that is
 * stopped before that ends the whole process: ForegroundServiceDidNotStartInTimeException, from
 * the system, with none of our code in the trace. It happens when what the service was started
 * for is over at once (a call that fails, a transfer refused, the app closed right after it was
 * opened): stopService() goes straight to the system, the start still waits for the main
 * thread. A stop that comes while a start is on its way therefore waits here, and the service
 * ends by itself once that start has put it in the foreground.
 *
 * Starts are numbered, not counted: one that never arrives is forgotten with the next that does.
 */
class ForegroundStarts {
    private var asked = 0
    private var arrived = 0
    private var stopWanted = false

    /** A start is about to be asked for; its number goes with the intent. */
    @Synchronized
    fun next(): Int {
        stopWanted = false
        return ++asked
    }

    /** Android did not take the start [number]: it never arrives. */
    @Synchronized
    fun refused(number: Int) {
        if (number > arrived) arrived = number
    }

    /** The start [number] reached onStartCommand. True when the service must end now (after
     *  startForeground): a stop came meanwhile and no later start is on its way. */
    @Synchronized
    fun arrived(number: Int): Boolean {
        if (number > arrived) arrived = number
        if (arrived < asked || !stopWanted) return false
        stopWanted = false
        return true
    }

    /** A stop is wanted. True when the service can be stopped right away; false when a start is
     *  still on its way, whose [arrived] then says so. */
    @Synchronized
    fun stop(): Boolean {
        if (arrived >= asked) return true
        stopWanted = true
        return false
    }

    /** startForegroundService() with the start's number in [intent]. False when refused. */
    fun start(context: Context, intent: Intent, tag: String): Boolean {
        val number = next()
        intent.putExtra(EXTRA, number)
        return try {
            val taken = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) context.startForegroundService(intent) else context.startService(intent)
            if (taken == null) refused(number)
            taken != null
        } catch (e: Exception) {
            // Not allowed from the background (Android 12+).
            refused(number)
            Log.w(tag, "cannot start the service: $e")
            false
        }
    }

    /** stopService(), at once or as soon as the start on its way has arrived. */
    fun stop(context: Context, service: Class<*>, tag: String) {
        if (!stop()) return
        try {
            context.stopService(Intent(context, service))
        } catch (e: Exception) {
            Log.w(tag, "cannot stop the service: $e")
        }
    }

    /** [arrived] for the start that came with [intent]. */
    fun arrived(intent: Intent): Boolean = arrived(intent.getIntExtra(EXTRA, 0))

    private companion object {
        const val EXTRA = "startNumber"
    }
}
