package pm.dialog.chat

import android.graphics.Bitmap
import android.media.MediaDataSource
import android.media.MediaMetadataRetriever
import android.os.Build
import android.os.Handler
import android.os.Looper
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.ByteArrayOutputStream
import java.util.concurrent.Executors
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** Native side of mobile/lib/services/video_frame.dart: a still frame of a video, from a file or
 *  from bytes in memory (a decrypted video is never written to disk for this), handed back as a
 *  JPEG in memory. Anything that fails answers null. */
object VideoFrame {
    private const val MAX_SIDE = 320
    private const val JPEG_QUALITY = 80

    // Two: a file the decoder is stuck on does not hold up the next one.
    private val worker = Executors.newFixedThreadPool(2) { Thread(it, "video-frame") }

    fun handle(call: MethodCall, reply: MethodChannel.Result) {
        val path = call.argument<String>("path")
        val bytes = call.argument<ByteArray>("bytes")
        val main = Handler(Looper.getMainLooper())
        worker.execute {
            val frame = try {
                take(path, bytes)
            } catch (_: Exception) {
                null
            } catch (_: OutOfMemoryError) {
                null
            }
            main.post { reply.success(frame) }
        }
    }

    private fun take(path: String?, bytes: ByteArray?): Map<String, Any?>? {
        val r = MediaMetadataRetriever()
        try {
            when {
                path != null -> r.setDataSource(path)
                bytes != null -> r.setDataSource(MemorySource(bytes))
                else -> return null
            }
            fun number(key: Int) = r.extractMetadata(key)?.toLongOrNull() ?: 0L
            val w = number(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH).toInt()
            val h = number(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT).toInt()
            if (w <= 0 || h <= 0) return null
            val turned = number(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION) % 180 != 0L
            val durationMs = number(MediaMetadataRetriever.METADATA_KEY_DURATION)
            // Past a fade-in, but inside a very short clip.
            val atUs = min(1_000_000L, durationMs * 1000 / 2)
            // The exact frame first; some decoders only manage key frames.
            val picture = grab(r, atUs, MediaMetadataRetriever.OPTION_CLOSEST, max(w, h))
                ?: grab(r, atUs, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, max(w, h))
                ?: return null
            val out = ByteArrayOutputStream()
            if (!fitted(picture).compress(Bitmap.CompressFormat.JPEG, JPEG_QUALITY, out)) return null
            return mapOf(
                "jpeg" to out.toByteArray(),
                "width" to if (turned) h else w,
                "height" to if (turned) w else h,
                "durationMs" to durationMs,
            )
        } finally {
            r.release()
        }
    }

    /** The frame, already turned the way the video is displayed. */
    private fun grab(r: MediaMetadataRetriever, atUs: Long, option: Int, longest: Int): Bitmap? = try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            // Fits the frame inside this square, keeping its shape; it would also enlarge.
            val side = min(MAX_SIDE, longest)
            r.getScaledFrameAtTime(atUs, option, side, side)
        } else {
            r.getFrameAtTime(atUs, option)
        }
    } catch (_: RuntimeException) {
        null
    }

    private fun fitted(b: Bitmap): Bitmap {
        val scale = MAX_SIDE.toDouble() / max(b.width, b.height)
        if (scale >= 1) return b
        return Bitmap.createScaledBitmap(b, max(1, (b.width * scale).roundToInt()), max(1, (b.height * scale).roundToInt()), true)
    }

    private class MemorySource(private val data: ByteArray) : MediaDataSource() {
        override fun getSize(): Long = data.size.toLong()

        override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
            if (position < 0 || position >= data.size) return -1
            val n = min(size, data.size - position.toInt())
            System.arraycopy(data, position.toInt(), buffer, offset, n)
            return n
        }

        override fun close() {}
    }
}
