package pm.dialog.chat

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.util.Log
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.io.FileInputStream
import java.util.concurrent.Executors

/**
 * The folder local backups go to (channel "dialog/backups", Dart side:
 * mobile/lib/services/backup_folder.dart). The core writes each backup into the app's own
 * storage; this copies it, already encrypted, into the folder the user picked through the
 * system (Storage Access Framework), keeps the last ones there and deletes the older ones of the
 * same account (their names start the same; which ones: BackupRotation.kt). The grant of the
 * folder is kept across restarts.
 */
class BackupFolder(private val activity: Activity) {
    companion object {
        private const val TAG = "BackupFolder"
        const val PICK_FOLDER = 7421
        private const val EXTENSION = ".dlgbackup"
    }

    private val io = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    private var pending: MethodChannel.Result? = null

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "pickFolder" -> {
                if (pending != null) return result.error("busy", "a picker is already open", null)
                pending = result
                try {
                    activity.startActivityForResult(
                        Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
                        },
                        PICK_FOLDER,
                    )
                } catch (e: Exception) {
                    pending = null
                    result.error("io", e.message ?: e.toString(), null)
                }
            }
            "forgetFolder" -> background(result) {
                release(Uri.parse(call.argument<String>("uri") ?: ""))
                null
            }
            // Copies a backup file into the folder, then keeps the last `keep` of its account.
            "copyIn" -> background(result) {
                copyIn(
                    Uri.parse(call.argument<String>("uri") ?: ""),
                    call.argument<String>("path") ?: "",
                    call.argument<String>("name") ?: "",
                    call.argument<String>("prefix") ?: "",
                    (call.argument<Number>("keep") ?: 2).toInt(),
                )
            }
            // Every backup of one account, the copies cut short included (the emergency
            // password, mobile/lib/services/backup_purge.dart). Returns how many are left.
            "deleteAll" -> background(result) {
                deleteAll(Uri.parse(call.argument<String>("uri") ?: ""), call.argument<String>("prefix") ?: "")
            }
            else -> result.notImplemented()
        }
    }

    fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean {
        if (requestCode != PICK_FOLDER) return false
        val result = pending ?: return true
        pending = null
        val tree = data?.data
        if (resultCode != Activity.RESULT_OK || tree == null) {
            result.success(null)
            return true
        }
        try {
            activity.contentResolver.takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        } catch (e: Exception) {
            Log.w(TAG, "no lasting grant for the backup folder: $e")
        }
        background(result) { mapOf("uri" to tree.toString(), "name" to (displayName(folderDocument(tree)) ?: "")) }
        return true
    }

    private fun background(result: MethodChannel.Result, work: () -> Any?) {
        io.execute {
            try {
                val value = work()
                main.post { result.success(value) }
            } catch (e: Exception) {
                Log.w(TAG, "backup folder operation failed: $e")
                main.post { result.error("io", e.message ?: e.toString(), null) }
            }
        }
    }

    private fun release(tree: Uri) {
        try {
            activity.contentResolver.releasePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        } catch (_: Exception) {
        }
    }

    private fun folderDocument(tree: Uri): Uri = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))

    private fun displayName(document: Uri): String? {
        activity.contentResolver.query(document, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst() && !c.isNull(0)) return c.getString(0)
        }
        return null
    }

    /** The backups of one account in the folder (by name, oldest first); `parts`: also the copies not finished. */
    private fun backups(tree: Uri, prefix: String, parts: Boolean = false): List<Pair<BackupRotation.Kept, Uri>> {
        val out = ArrayList<Pair<BackupRotation.Kept, Uri>>()
        val list = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
        val columns = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_SIZE)
        activity.contentResolver.query(list, columns, null, null, null)?.use { c ->
            while (c.moveToNext()) {
                if (c.isNull(0) || c.isNull(1)) continue
                val name = c.getString(1)
                if (prefix.isNotEmpty() && name.startsWith(prefix) && (name.endsWith(EXTENSION) || (parts && name.endsWith("$EXTENSION.part")))) {
                    val size = if (c.isNull(2)) null else c.getLong(2)
                    out.add(BackupRotation.Kept(name, size) to DocumentsContract.buildDocumentUriUsingTree(tree, c.getString(0)))
                }
            }
        }
        return out.sortedBy { it.first.name }
    }

    private fun prune(tree: Uri, prefix: String, keep: Int) {
        val all = backups(tree, prefix)
        for (i in BackupRotation.outdated(all.map { it.first }, keep)) {
            val doc = all[i].second
            try {
                DocumentsContract.deleteDocument(activity.contentResolver, doc)
            } catch (e: Exception) {
                Log.w(TAG, "an old backup could not be deleted: $e")
            }
        }
    }

    private fun deleteAll(tree: Uri, prefix: String): Int {
        // Only ever this app's backups: "dialog-backup-<tag>-".
        if (!Regex("dialog-backup-[0-9a-f]{8}-").matches(prefix)) throw IllegalArgumentException("not a backup prefix")
        for ((_, doc) in backups(tree, prefix, parts = true)) {
            try {
                DocumentsContract.deleteDocument(activity.contentResolver, doc)
            } catch (e: Exception) {
                Log.w(TAG, "a backup could not be deleted: $e")
            }
        }
        return backups(tree, prefix, parts = true).size
    }

    private fun copyIn(tree: Uri, path: String, name: String, prefix: String, keep: Int): Boolean {
        val src = File(path)
        if (!src.isFile || name.contains('/') || !name.endsWith(EXTENSION)) throw IllegalArgumentException("not a backup file")
        val resolver = activity.contentResolver
        // Written under a temporary name: a copy cut short is never taken for a backup.
        val doc = DocumentsContract.createDocument(resolver, folderDocument(tree), "application/octet-stream", "$name.part")
            ?: throw IllegalStateException("cannot create the file")
        try {
            resolver.openOutputStream(doc, "w")?.use { out ->
                FileInputStream(src).use { it.copyTo(out, 1 shl 20) }
            } ?: throw IllegalStateException("cannot open the file")
            DocumentsContract.renameDocument(resolver, doc, name) ?: throw IllegalStateException("cannot rename the file")
        } catch (e: Exception) {
            try {
                DocumentsContract.deleteDocument(resolver, doc)
            } catch (_: Exception) {
            }
            throw e
        }
        prune(tree, prefix, keep.coerceAtLeast(1))
        return true
    }
}
