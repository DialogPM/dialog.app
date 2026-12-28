package pm.dialog.chat

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.util.Base64
import android.util.Log
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.FileInputStream
import java.io.FileOutputStream
import java.nio.ByteBuffer
import java.nio.channels.FileChannel
import java.util.UUID
import java.util.concurrent.Executors

/**
 * Disk side of direct file transfers (channel "dialog/transfers", Dart side:
 * mobile/lib/services/transfer_files.dart). The bytes travel over a WebRTC data channel in Dart.
 *
 * Files can be far larger than the app's storage, so nothing is copied: a file to send is read
 * in place through the system picker's grant, and a received file is written straight into the
 * folder the user chose (Storage Access Framework). A file being received is `<name>.part` and
 * gets its name when it is whole. Dart keeps which `.part` a transfer made (its document id), and
 * only that one is continued, cut or removed; one that is merely there is never opened, not even
 * for its length, which the sender would be told: the transfer takes another name.
 *
 * Dart never holds a file's bytes in the clear: what it gets to send and what it hands over to
 * be written are sealed records ([TransferCipher]), made and opened here with the transfer's
 * key, and each file's fingerprint is kept along the way.
 *
 * The grants of the system pickers are taken as lasting ones, so that a transfer can go on
 * after the app (or the phone) was restarted: Dart keeps the addresses in the core's encrypted
 * database and hands them back to `restoreSources` / `restoreFolder`. They are given up when
 * the transfer is over.
 */
class TransferFiles(private val activity: Activity) {
    companion object {
        private const val TAG = "TransferFiles"
        const val PICK_FILES = 7411
        const val PICK_FOLDER = 7412
        /** File bytes sealed by one read: 16 records, about 1 MiB. */
        private const val READ_BLOCK = 16 * TransferCipher.PLAIN
        private const val PART = ".part"

        /** A received name as a plain file name (the rules of transfers.rs). */
        fun cleanName(name: String): String {
            val base = name.substringAfterLast('/').substringAfterLast('\\')
            val cleaned = base.map { c -> if (c.isISOControl() || "/\\:*?\"<>|".indexOf(c) >= 0) '_' else c }
                .joinToString("").take(200).trim().trimEnd('.')
            return when {
                cleaned.isEmpty() || cleaned == "." || cleaned == ".." -> "file"
                cleaned.endsWith(PART) -> cleaned + "_"
                else -> cleaned
            }
        }

        /** `name`, or `name (1)`, `name (2)`... when taken. */
        fun freeName(name: String, taken: Set<String>): String {
            if (name !in taken) return name
            val dot = name.lastIndexOf('.')
            val (stem, ext) = if (dot > 0) name.substring(0, dot) to name.substring(dot) else name to ""
            for (n in 1 until 10_000) {
                val candidate = "$stem ($n)$ext"
                if (candidate !in taken) return candidate
            }
            return name
        }
    }

    private class Source(val uri: Uri, val size: Long) {
        var pfd: ParcelFileDescriptor? = null
        var channel: FileChannel? = null
        var cipher: TransferCipher? = null
    }

    private class Incoming(
        val tree: Uri, var uri: Uri, val name: String, val size: Long, val pfd: ParcelFileDescriptor, val channel: FileChannel, val cipher: TransferCipher,
        var written: Long,
    )

    private val io = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    private val sources = HashMap<String, Source>()
    private val folders = HashMap<String, Uri>()
    private val incoming = HashMap<String, Incoming>()
    private var pending: MethodChannel.Result? = null

    private fun id() = UUID.randomUUID().toString().replace("-", "")

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "pickSources" -> pick(result, PICK_FILES, Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
            })
            "pickFolder" -> pick(result, PICK_FOLDER, Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
            })
            "forget" -> background(result) {
                for (sourceId in call.argument<List<String>>("ids") ?: emptyList()) {
                    sources.remove(sourceId)?.let {
                        close(it.channel, it.pfd)
                        if (sources.values.none { other -> other.uri == it.uri }) release(it.uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                }
                null
            }
            "forgetFolder" -> background(result) {
                folders.remove(call.argument<String>("folder") ?: "")?.let { tree ->
                    if (folders.values.none { it == tree } && incoming.values.none { it.tree == tree }) {
                        release(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                    }
                }
                null
            }
            "restoreSources" -> background(result) { restoreSources(call.argument<List<Map<String, Any?>>>("sources") ?: emptyList()) }
            "restoreFolder" -> background(result) { restoreFolder(call.argument<String>("uri") ?: "") }
            "sealBegin" -> background(result) {
                sealBegin(
                    call.argument<String>("id") ?: "", key(call), call.argument<String>("transfer") ?: "",
                    (call.argument<Number>("index") ?: 0).toInt(), (call.argument<Number>("offset") ?: 0).toLong(),
                )
            }
            "sealNext" -> background(result) { sealNext(call.argument<String>("id") ?: "") }
            "sealEnd" -> background(result) { sealEnd(call.argument<String>("id") ?: "") }
            "begin" -> background(result) {
                begin(
                    call.argument<String>("folder") ?: "", call.argument<String>("name") ?: "", (call.argument<Number>("size") ?: 0).toLong(),
                    call.argument<String>("made"), key(call), call.argument<String>("transfer") ?: "", (call.argument<Number>("index") ?: 0).toInt(),
                )
            }
            "write" -> background(result) { write(call.argument<String>("file") ?: "", call.argument<ByteArray>("bytes") ?: ByteArray(0)) }
            "restart" -> background(result) {
                restart(call.argument<String>("file") ?: "")
                null
            }
            "finish" -> background(result) { finish(call.argument<String>("file") ?: "", call.argument<String>("hash") ?: "") }
            "close" -> background(result) {
                closeIncoming(call.argument<String>("file") ?: "", call.argument<Boolean>("discard") ?: false)
                null
            }
            "startService" -> {
                TransferService.start(activity.applicationContext, call.argument<String>("title") ?: "", call.argument<String>("channelName") ?: "Transfers")
                result.success(null)
            }
            "stopService" -> {
                TransferService.stop(activity.applicationContext)
                result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    /** The transfer's key (base64 of 32 bytes), as the core gave it to Dart. */
    private fun key(call: MethodCall): ByteArray {
        val key = try {
            Base64.decode(call.argument<String>("key") ?: "", Base64.DEFAULT)
        } catch (_: Exception) {
            ByteArray(0)
        }
        require(key.size == 32) { "no key for this transfer" }
        return key
    }

    /** Keeps a picker's grant across restarts of the app and of the phone. */
    private fun keep(uri: Uri, flags: Int) {
        try {
            activity.contentResolver.takePersistableUriPermission(uri, flags)
        } catch (e: Exception) {
            // Some providers give no lasting grants: the transfer then works until the app closes.
            Log.w(TAG, "no lasting grant for a picked item: $e")
        }
    }

    private fun release(uri: Uri, flags: Int) {
        try {
            activity.contentResolver.releasePersistableUriPermission(uri, flags)
        } catch (_: Exception) {
        }
    }

    /** The files of an offer made before a restart, as sources again; null if one of them changed. */
    private fun restoreSources(list: List<Map<String, Any?>>): List<Map<String, Any>>? {
        val found = list.map { item ->
            val uri = Uri.parse(item["uri"] as? String ?: return null)
            val size = (item["size"] as? Number)?.toLong() ?: return null
            val now = try {
                nameAndSize(uri).second
            } catch (_: Exception) {
                null
            }
            if (now != size) return null
            Triple(uri, item["name"] as? String ?: "file", size)
        }
        return found.map { (uri, name, size) ->
            val sourceId = id()
            sources[sourceId] = Source(uri, size)
            mapOf("id" to sourceId, "name" to name, "size" to size, "uri" to uri.toString())
        }
    }

    /** The folder chosen before a restart, as a token again; null if it is gone or no longer ours. */
    private fun restoreFolder(address: String): String? {
        val tree = Uri.parse(address)
        try {
            displayName(folderDocument(tree)) ?: return null
        } catch (_: Exception) {
            return null
        }
        val token = "transfer-folder:${id()}"
        folders[token] = tree
        return token
    }

    /** Everything on disk happens off the main thread, one thing at a time. */
    private fun background(result: MethodChannel.Result, work: () -> Any?) {
        io.execute {
            try {
                val value = work()
                main.post { result.success(value) }
            } catch (e: Exception) {
                Log.w(TAG, "transfer file operation failed: $e")
                main.post { result.error("io", e.message ?: e.toString(), null) }
            }
        }
    }

    private fun pick(result: MethodChannel.Result, code: Int, intent: Intent) {
        if (pending != null) return result.error("busy", "a picker is already open", null)
        pending = result
        try {
            activity.startActivityForResult(intent, code)
        } catch (e: Exception) {
            pending = null
            result.error("io", e.message ?: e.toString(), null)
        }
    }

    /** The answer of one of our pickers; false for any other request code. */
    fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean {
        if (requestCode != PICK_FILES && requestCode != PICK_FOLDER) return false
        val result = pending ?: return true
        pending = null
        if (resultCode != Activity.RESULT_OK || data == null) {
            result.success(if (requestCode == PICK_FILES) emptyList<Any>() else null)
            return true
        }
        if (requestCode == PICK_FOLDER) {
            val tree = data.data
            if (tree == null) {
                result.success(null)
            } else {
                val token = "transfer-folder:${id()}"
                folders[token] = tree
                keep(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                background(result) { mapOf("token" to token, "name" to (displayName(folderDocument(tree)) ?: ""), "uri" to tree.toString()) }
            }
            return true
        }
        val uris = ArrayList<Uri>()
        data.clipData?.let { clip -> for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let(uris::add) }
        if (uris.isEmpty()) data.data?.let(uris::add)
        background(result) {
            uris.mapNotNull { uri ->
                val (name, size) = nameAndSize(uri)
                // Without a known size (some cloud documents) the file cannot be offered.
                if (size == null || size < 0) return@mapNotNull null
                val sourceId = id()
                sources[sourceId] = Source(uri, size)
                keep(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                mapOf("id" to sourceId, "name" to (name ?: "file"), "size" to size, "uri" to uri.toString())
            }
        }
        return true
    }

    private fun nameAndSize(uri: Uri): Pair<String?, Long?> {
        activity.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val name = if (c.isNull(0)) null else c.getString(0)
                val size = if (c.isNull(1)) null else c.getLong(1)
                return name to size
            }
        }
        return null to null
    }

    private fun displayName(document: Uri): String? {
        activity.contentResolver.query(document, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst() && !c.isNull(0)) return c.getString(0)
        }
        return null
    }

    private fun folderDocument(tree: Uri): Uri = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))

    /** Names in the chosen folder, with the document and size behind each. */
    private fun children(tree: Uri): Map<String, Pair<Uri, Long>> {
        val out = HashMap<String, Pair<Uri, Long>>()
        val list = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
        val columns = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_SIZE,
        )
        activity.contentResolver.query(list, columns, null, null, null)?.use { c ->
            while (c.moveToNext()) {
                if (c.isNull(0) || c.isNull(1)) continue
                out[c.getString(1)] = DocumentsContract.buildDocumentUriUsingTree(tree, c.getString(0)) to (if (c.isNull(2)) 0L else c.getLong(2))
            }
        }
        return out
    }

    private fun close(channel: FileChannel?, pfd: ParcelFileDescriptor?) {
        try {
            channel?.close()
        } catch (_: Exception) {
        }
        try {
            pfd?.close()
        } catch (_: Exception) {
        }
    }

    /** Reads `length` bytes of `channel` from `from` into the cipher's fingerprint. */
    private fun absorb(channel: FileChannel, cipher: TransferCipher, from: Long, length: Long) {
        val buffer = ByteBuffer.allocate(1 shl 20)
        var position = from
        val end = from + length
        while (position < end) {
            buffer.clear()
            buffer.limit(minOf(buffer.capacity().toLong(), end - position).toInt())
            val n = channel.read(buffer, position)
            if (n <= 0) throw IllegalStateException("the file is shorter than it was")
            cipher.absorb(buffer.array(), 0, n)
            position += n
        }
    }

    /**
     * Gets a source ready to be sent from `offset`: the fingerprint of what comes before (the
     * receiver names its own; they must be the same for the transfer to continue there).
     */
    private fun sealBegin(sourceId: String, key: ByteArray, transfer: String, index: Int, offset: Long): Map<String, Any> {
        val source = sources[sourceId] ?: throw IllegalArgumentException("no such source")
        val channel = source.channel ?: run {
            val pfd = activity.contentResolver.openFileDescriptor(source.uri, "r") ?: throw IllegalStateException("cannot open the file")
            source.pfd = pfd
            FileInputStream(pfd.fileDescriptor).channel.also { source.channel = it }
        }
        val cipher = TransferCipher(key, transfer, index)
        absorb(channel, cipher, 0, offset)
        source.cipher = cipher
        return mapOf("hash" to cipher.fingerprint())
    }

    /** The next sealed records of a source: whole records, the file's last one short; empty at its end. */
    private fun sealNext(sourceId: String): ByteArray {
        val source = sources[sourceId] ?: throw IllegalArgumentException("no such source")
        val channel = source.channel ?: throw IllegalStateException("source not begun")
        val cipher = source.cipher ?: throw IllegalStateException("source not begun")
        val buffer = ByteBuffer.allocate(READ_BLOCK)
        var position = cipher.position
        while (buffer.hasRemaining()) {
            val n = channel.read(buffer, position)
            if (n <= 0) break
            position += n
        }
        return cipher.seal(buffer.array(), buffer.position())
    }

    /** The source was read to its end: its fingerprint, for the receiver to compare. */
    private fun sealEnd(sourceId: String): Map<String, Any> {
        val source = sources[sourceId] ?: throw IllegalArgumentException("no such source")
        val cipher = source.cipher ?: throw IllegalStateException("source not begun")
        source.cipher = null
        return mapOf("hash" to cipher.fingerprint(), "size" to cipher.position)
    }

    /** Makes a new `.part` under the first free name. */
    private fun newPart(tree: Uri, name: String, there: Set<String>): Uri {
        val taken = there.filter { it.endsWith(PART) }.map { it.removeSuffix(PART) }.toSet()
        // A name taken meanwhile is no danger: the provider then picks another by itself.
        return DocumentsContract.createDocument(
            activity.contentResolver, folderDocument(tree), "application/octet-stream", freeName(name, taken) + PART,
        ) ?: throw IllegalStateException("cannot create the file")
    }

    /**
     * Opens the `.part` to receive a file into: `made`, the one this transfer made for it earlier
     * (its document id), if it is still in the folder, else a new one.
     */
    private fun begin(folder: String, rawName: String, size: Long, made: String?, key: ByteArray, transfer: String, index: Int): Map<String, Any> {
        val tree = folders[folder] ?: throw IllegalArgumentException("the folder must come from the folder picker")
        val name = cleanName(rawName)
        val resolver = activity.contentResolver
        val there = children(tree)
        val existing = if (made == null) null else there.values.firstOrNull { DocumentsContract.getDocumentId(it.first) == made }
        val uri = existing?.first ?: newPart(tree, name, there.keys)
        val pfd = resolver.openFileDescriptor(uri, "rw") ?: throw IllegalStateException("cannot open the file")
        val channel = FileOutputStream(pfd.fileDescriptor).channel
        var have = try {
            channel.size()
        } catch (_: Exception) {
            existing?.second ?: 0L
        }
        // More than the whole file: start over.
        if (have > size) {
            channel.truncate(0)
            have = 0
        }
        // What is there is read once, for its fingerprint; writing goes on right after it.
        val cipher = TransferCipher(key, transfer, index)
        try {
            if (have > 0) absorb(FileInputStream(pfd.fileDescriptor).channel, cipher, 0, have)
        } catch (e: Exception) {
            // It cannot be read back: the file starts over rather than continue on trust.
            Log.w(TAG, "the partial file cannot be read, starting over: $e")
            cipher.reset()
            channel.truncate(0)
            have = 0
        }
        channel.position(have)
        val fileId = id()
        incoming[fileId] = Incoming(tree, uri, name, size, pfd, channel, cipher, have)
        return mapOf("file" to fileId, "offset" to have, "hash" to cipher.fingerprint(), "part" to DocumentsContract.getDocumentId(uri))
    }

    /** Opens sealed records and appends them; returns the bytes of the file written so far. */
    private fun write(fileId: String, sealed: ByteArray): Long {
        val inc = incoming[fileId] ?: throw IllegalArgumentException("no such file")
        val bytes = inc.cipher.open(sealed) ?: throw IllegalArgumentException("not the next record of this file")
        if (inc.written + bytes.size > inc.size) throw IllegalArgumentException("more bytes than announced")
        val buffer = ByteBuffer.wrap(bytes)
        while (buffer.hasRemaining()) inc.channel.write(buffer)
        inc.written += bytes.size
        return inc.written
    }

    /** What is on disk is not the beginning of the sender's file: the file starts over. */
    private fun restart(fileId: String) {
        val inc = incoming[fileId] ?: throw IllegalArgumentException("no such file")
        inc.channel.truncate(0)
        inc.channel.position(0)
        inc.cipher.reset()
        inc.written = 0
    }

    /** The file is whole and its fingerprint is the sender's: it gets its name. */
    private fun finish(fileId: String, hash: String): String {
        val inc = incoming.remove(fileId) ?: throw IllegalArgumentException("no such file")
        if (inc.written != inc.size) {
            close(inc.channel, inc.pfd)
            throw IllegalStateException("the file is not whole")
        }
        if (!inc.cipher.fingerprint().equals(hash, ignoreCase = true)) {
            close(inc.channel, inc.pfd)
            try {
                DocumentsContract.deleteDocument(activity.contentResolver, inc.uri)
            } catch (_: Exception) {
            }
            throw IllegalStateException("fingerprint: the file is not the one that was sent")
        }
        try {
            inc.channel.force(true)
        } catch (_: Exception) {
        }
        close(inc.channel, inc.pfd)
        val name = freeName(inc.name, children(inc.tree).keys)
        DocumentsContract.renameDocument(activity.contentResolver, inc.uri, name) ?: throw IllegalStateException("cannot name the file")
        return name
    }

    private fun closeIncoming(fileId: String, discard: Boolean) {
        val inc = incoming.remove(fileId) ?: return
        close(inc.channel, inc.pfd)
        if (discard) {
            try {
                DocumentsContract.deleteDocument(activity.contentResolver, inc.uri)
            } catch (e: Exception) {
                Log.w(TAG, "cannot remove the partial file: $e")
            }
        }
    }

    /** The activity is going away for good: nothing stays open. */
    fun dispose() {
        io.execute {
            sources.values.forEach { close(it.channel, it.pfd) }
            sources.clear()
            incoming.values.forEach { close(it.channel, it.pfd) }
            incoming.clear()
        }
        TransferService.stop(activity.applicationContext)
    }
}
