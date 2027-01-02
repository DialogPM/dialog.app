package pm.dialog.chat

import android.content.Context
import android.media.MediaMetadataRetriever
import android.net.Uri
import androidx.annotation.OptIn
import androidx.media3.common.Effect
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.Metadata
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.Presentation
import androidx.media3.muxer.Muxer
import androidx.media3.transformer.Composition
import androidx.media3.transformer.DefaultEncoderFactory
import androidx.media3.transformer.DefaultMuxer
import androidx.media3.transformer.EditedMediaItem
import androidx.media3.transformer.EditedMediaItemSequence
import androidx.media3.transformer.Effects
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.ExportResult
import androidx.media3.transformer.ProgressHolder
import androidx.media3.transformer.Transformer
import androidx.media3.transformer.VideoEncoderSettings
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.File
import kotlin.concurrent.thread
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** Native side of mobile/lib/services/video_shrink.dart: a video sent in standard quality is
 *  re-encoded at 720p (H.264 / AAC in MP4) by the phone's own encoder, without the location and
 *  other metadata of the original; the same as on iPhones (AppDelegate.swift). Anything that
 *  fails, or would not make it smaller, answers false and the original is sent. The video of a
 *  story ("always") is re-encoded even when it is light already, and only the piece from "startMs"
 *  to "endMs" when they are given. One at a time. */
@OptIn(UnstableApi::class)
class VideoShrink(private val context: Context) {
    private companion object {
        /** 1280 x 720 at this rate; smaller pictures get their share of it. */
        const val BITRATE_720P = 4_500_000
        const val MIN_BITRATE = 800_000
    }

    private class Source(val width: Int, val height: Int, val bitrate: Int, val audio: Boolean)

    private class Piece(val startMs: Long?, val endMs: Long?, val always: Boolean)

    private var transformer: Transformer? = null
    private var output: File? = null
    private var result: MethodChannel.Result? = null
    private var turn = 0

    fun handle(call: MethodCall, reply: MethodChannel.Result) {
        when (call.method) {
            "shrink" -> {
                val input = call.argument<String>("input")
                val out = call.argument<String>("output")
                if (input == null || out == null || result != null) {
                    reply.success(false)
                    return
                }
                // A small number comes as an Int, a large one as a Long.
                val piece = Piece(
                    call.argument<Number>("startMs")?.toLong(),
                    call.argument<Number>("endMs")?.toLong(),
                    call.argument<Boolean>("always") == true,
                )
                result = reply
                output = File(out)
                val mine = ++turn
                // Reading the header of a long video takes a moment: not on the main thread.
                val main = android.os.Handler(android.os.Looper.getMainLooper())
                thread(name = "video-shrink") {
                    val source = inspect(input)
                    main.post {
                        if (mine != turn || result == null) return@post
                        try {
                            if (source == null) finish(false) else start(input, out, source, piece)
                        } catch (_: Exception) {
                            finish(false)
                        }
                    }
                }
            }
            "progress" -> {
                val holder = ProgressHolder()
                val state = transformer?.getProgress(holder)
                reply.success(if (state == Transformer.PROGRESS_STATE_AVAILABLE) holder.progress / 100.0 else 0.0)
            }
            "cancel" -> {
                try {
                    transformer?.cancel()
                } catch (_: Exception) {
                }
                finish(false)
                reply.success(null)
            }
            // A still frame for the video's tile (VideoFrame.kt).
            "frame" -> VideoFrame.handle(call, reply)
            else -> reply.notImplemented()
        }
    }

    private fun finish(ok: Boolean) {
        val reply = result ?: return
        result = null
        transformer = null
        if (!ok) output?.delete()
        output = null
        reply.success(ok)
    }

    private fun inspect(path: String): Source? {
        val r = MediaMetadataRetriever()
        return try {
            r.setDataSource(path)
            fun number(key: Int) = r.extractMetadata(key)?.toIntOrNull() ?: 0
            val w = number(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH)
            val h = number(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT)
            val turned = number(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION) % 180 != 0
            val audio = r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_HAS_AUDIO) == "yes"
            val bitrate = number(MediaMetadataRetriever.METADATA_KEY_BITRATE)
            if (w <= 0 || h <= 0) null else Source(if (turned) h else w, if (turned) w else h, bitrate, audio)
        } catch (_: Exception) {
            null
        } finally {
            r.release()
        }
    }

    private fun start(input: String, out: String, source: Source, piece: Piece) {
        // Inside 1280 x 720 (or 720 x 1280), never enlarged; encoders want even sizes.
        val scale = min(1.0, min(1280.0 / max(source.width, source.height), 720.0 / min(source.width, source.height)))
        fun even(side: Int) = max(2, (side * scale / 2).roundToInt() * 2)
        val width = even(source.width)
        val height = even(source.height)
        val bitrate = max(MIN_BITRATE, (BITRATE_720P * (width.toDouble() * height / (1280 * 720))).toInt())
        // Already that light: nothing to gain.
        if (!piece.always && source.bitrate in 1..(bitrate + bitrate / 5)) return finish(false)

        val effects = listOf<Effect>(Presentation.createForWidthAndHeight(width, height, Presentation.LAYOUT_SCALE_TO_FIT))
        val clip = MediaItem.ClippingConfiguration.Builder()
        piece.startMs?.let { clip.setStartPositionMs(it) }
        piece.endMs?.let { clip.setEndPositionMs(it) }
        val media = MediaItem.Builder().setUri(Uri.fromFile(File(input))).setClippingConfiguration(clip.build()).build()
        val item = EditedMediaItem.Builder(media)
            .setEffects(Effects(emptyList(), effects))
            .build()
        val sequence = if (source.audio) {
            EditedMediaItemSequence.withAudioAndVideoFrom(listOf(item))
        } else {
            EditedMediaItemSequence.withVideoFrom(listOf(item))
        }
        val composition = Composition.Builder(sequence)
            // H.264 is not HDR: brought to the ordinary range (Android 10+; fails before it).
            .setHdrMode(Composition.HDR_MODE_TONE_MAP_HDR_TO_SDR_USING_OPEN_GL)
            .build()
        val encoders = DefaultEncoderFactory.Builder(context)
            .setRequestedVideoEncoderSettings(VideoEncoderSettings.Builder().setBitrate(bitrate).build())
            .build()
        val t = Transformer.Builder(context)
            .setVideoMimeType(MimeTypes.VIDEO_H264)
            .setAudioMimeType(MimeTypes.AUDIO_AAC)
            .setEncoderFactory(encoders)
            .setMuxerFactory(PlainMuxerFactory())
            .addListener(object : Transformer.Listener {
                override fun onCompleted(composition: Composition, exportResult: ExportResult) = finish(true)

                override fun onError(composition: Composition, exportResult: ExportResult, exportException: ExportException) = finish(false)
            })
            .build()
        transformer = t
        t.start(composition, out)
    }

    /** Writes the tracks only: the original's metadata (where it was filmed, the phone's model)
     *  is otherwise copied into the new file. */
    private class PlainMuxerFactory(private val inner: DefaultMuxer.Factory = DefaultMuxer.Factory()) : Muxer.Factory by inner {
        override fun create(path: String): Muxer = PlainMuxer(inner.create(path))

        // A default method of the interface: `by` does not pass it on.
        override fun supportsWritingNegativeTimestampsInEditList(): Boolean = inner.supportsWritingNegativeTimestampsInEditList()
    }

    private class PlainMuxer(private val inner: Muxer) : Muxer by inner {
        override fun addTrack(format: Format): Int = inner.addTrack(format.buildUpon().setMetadata(null).build())

        override fun addMetadataEntry(metadataEntry: Metadata.Entry) {}
    }
}
