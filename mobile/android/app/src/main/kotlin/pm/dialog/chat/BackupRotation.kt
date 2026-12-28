package pm.dialog.chat

import java.text.ParsePosition
import java.text.SimpleDateFormat
import java.util.Locale
import java.util.TimeZone

/**
 * Which backups leave the folder the user picked. The same rule as the core's (`outdated` in
 * crates/chat-core/src/engine/backup.rs, where it is explained), with the size of the files in
 * place of the number of messages, which only the core can read: after a reinstall or a loss of
 * data, the small backups that follow do not push out the ones that hold the history. Never more
 * than 2 * keep + 1 files stay.
 */
object BackupRotation {
    /** Folders where every backup is smaller than this rotate as they always did. */
    private const val HISTORY_MIN = 256L * 1024
    private const val SHRUNKEN = 4
    private const val ACCEPT_MS = 30L * 86_400_000

    /** [size]: null when the folder does not say. */
    data class Kept(val name: String, val size: Long?)

    /** The places in [files] (oldest first) of the ones to delete so that [keep] stay. */
    fun outdated(files: List<Kept>, keep: Int): List<Int> {
        val n = keep.coerceAtLeast(1)
        val every = files.indices.toList()
        if (files.any { it.size == null }) return every.dropLast(2 * n + 1)
        var most = 0L
        val shrunken = files.map { f ->
            val size = f.size ?: 0
            val lost = most >= HISTORY_MIN && size < most / SHRUNKEN
            most = maxOf(most, size)
            lost
        }
        val last = shrunken.lastIndexOf(false)
        val since = every.drop(last + 1)
        if (since.isNotEmpty()) {
            val from = madeAt(files[since.first()].name)
            val to = madeAt(files[since.last()].name)
            if (from != null && to != null && to - from >= ACCEPT_MS) return every.dropLast(n)
        }
        val (small, full) = every.take(last + 1).partition { shrunken[it] }
        return (small + full).dropLast(n) + since.dropLast(n).drop(1)
    }

    /** The time in "dialog-backup-TAG-yyyyMMdd-HHmmss.dlgbackup" (UTC). */
    private fun madeAt(name: String): Long? {
        val stamp = name.substringBeforeLast('.').split('-').takeLast(2).joinToString("-")
        val format = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).apply { timeZone = TimeZone.getTimeZone("UTC") }
        return format.parse(stamp, ParsePosition(0))?.time
    }
}
