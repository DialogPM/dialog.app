package pm.dialog.chat

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.File
import kotlin.concurrent.thread

/** Native side of mobile/lib/services/share_in.dart. Something shared from another app waits
 *  here, in memory, as text and addresses only. Its files are read when Dart asks for them (the
 *  app unlocked, on its main screen) and written into the private temporary folder Dart names. */
class ShareIn(private val context: Context, private val channel: MethodChannel) {
    companion object {
        /** What ShareActivity starts DialogActivity with. */
        const val ACTION = "pm.dialog.chat.SHARED"
        const val MAX_ITEMS = 30
        private const val MAX_TEXT = 20_000

        @Suppress("DEPRECATION")
        fun urisOf(intent: Intent): List<Uri> {
            val out = LinkedHashSet<Uri>()
            if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
                intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.filterNotNull()?.let(out::addAll)
            } else if (intent.action == Intent.ACTION_SEND) {
                (intent.getParcelableExtra<android.os.Parcelable>(Intent.EXTRA_STREAM) as? Uri)?.let(out::add)
            }
            if (out.isEmpty()) {
                val clip = intent.clipData ?: return emptyList()
                for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let(out::add)
            }
            return out.toList()
        }

        /** The shared text; a link shared alone gets its title in front, when there is one. */
        fun textOf(intent: Intent): String? {
            val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()?.trim().orEmpty()
            if (text.isEmpty()) return null
            val title = intent.getCharSequenceExtra(Intent.EXTRA_SUBJECT)?.toString()?.trim().orEmpty()
            val link = Regex("^https?://\\S+$").matches(text)
            return (if (link && title.isNotEmpty()) "$title\n$text" else text).take(MAX_TEXT)
        }

        /** Only addresses served by other apps: a file path, or one of our own providers, could
         *  make the app send its own private files. */
        fun foreign(context: Context, uri: Uri): Boolean {
            if (uri.scheme != ContentResolver.SCHEME_CONTENT) return false
            // "10@authority": an item of another user profile (work profile).
            val authority = uri.authority?.substringAfterLast('@') ?: return false
            val provider = context.packageManager.resolveContentProvider(authority, 0)
            return if (provider != null) provider.packageName != context.packageName else !authority.startsWith(context.packageName)
        }
    }

    private class Shared(val text: String?, val uris: List<Uri>)

    private var pending: Shared? = null
    private val main = Handler(Looper.getMainLooper())

    @Volatile
    private var reading = 0

    /** Takes what [intent] brings, if it is a share; [tell] Dart when it is already running. */
    fun take(intent: Intent?, tell: Boolean) {
        if (intent?.action != ACTION) return
        if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
        // The activity is exported, so any app could send this directly: checked again.
        val uris = urisOf(intent).filter { foreign(context, it) }.take(MAX_ITEMS)
        val text = textOf(intent)
        if (uris.isEmpty() && text == null) return
        pending = Shared(text, uris)
        if (tell) channel.invokeMethod("shared", null)
    }

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            // What waits, without reading any file.
            "pending" -> result.success(pending?.let { mapOf("text" to it.text, "files" to it.uris.size) })
            "discard" -> {
                pending = null
                reading++ // stops a copy in progress
                result.success(null)
            }
            // Copies the files into [dir]; a file above [max] bytes (0: no limit) is not kept.
            "read" -> {
                val dir = call.argument<String>("dir")
                val max = call.argument<Number>("max")?.toLong() ?: 0L
                val shared = pending
                pending = null
                if (dir == null || shared == null) {
                    result.success(emptyList<Any>())
                    return
                }
                val turn = ++reading
                thread(name = "share-in") {
                    val out = shared.uris.mapIndexed { i, uri -> copy(uri, File(dir), i, max, turn) }
                    main.post { result.success(out) }
                }
            }
            else -> result.notImplemented()
        }
    }

    private fun copy(uri: Uri, dir: File, index: Int, max: Long, turn: Int): Map<String, Any?> {
        val resolver = context.contentResolver
        val mime = try { resolver.getType(uri) } catch (_: Exception) { null }
        var name = displayName(uri) ?: "file"
        if (!name.contains('.')) {
            MimeTypeMap.getSingleton().getExtensionFromMimeType(mime)?.let { name = "$name.$it" }
        }
        name = name.replace(Regex("[/\\\\:*?\"<>|\\p{Cntrl}]"), "_").trimStart('.').takeLast(120).ifEmpty { "file" }
        val target = File(dir, "${System.nanoTime()}-$index-$name")
        try {
            var total = 0L
            val input = resolver.openInputStream(uri) ?: return mapOf("name" to name)
            input.use { from ->
                target.outputStream().use { to ->
                    val buffer = ByteArray(256 * 1024)
                    while (true) {
                        if (turn != reading) throw InterruptedException()
                        val n = from.read(buffer)
                        if (n < 0) break
                        total += n
                        if (max in 1 until total) {
                            to.close()
                            target.delete()
                            return mapOf("name" to name, "tooBig" to true)
                        }
                        to.write(buffer, 0, n)
                    }
                }
            }
            return mapOf("name" to name, "path" to target.path, "mime" to mime)
        } catch (_: Exception) {
            target.delete()
            return mapOf("name" to name)
        }
    }

    private fun displayName(uri: Uri): String? = try {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        }
    } catch (_: Exception) {
        null
    }
}
