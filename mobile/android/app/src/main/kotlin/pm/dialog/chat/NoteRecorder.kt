package pm.dialog.chat

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.display.DisplayManager
import android.media.MediaRecorder
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLExt
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.view.Display
import android.view.Surface
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import io.flutter.view.TextureRegistry
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.FloatBuffer
import kotlin.math.min

/** Native side of mobile/lib/services/note_recorder.dart: records a video message, the same as on
 *  iPhones (NoteRecorder in AppDelegate.swift). The camera's picture is cut to a square and turned
 *  upright here, on the graphics chip, then drawn twice: for the preview and for the encoder
 *  (H.264 / AAC in MP4), so the file needs no second pass and the camera can be changed while
 *  recording. It writes only the file it was given; the app deletes it. One at a time. */
class NoteRecorder(private val activity: Activity, private val textures: TextureRegistry, private val channel: MethodChannel) {
    companion object {
        const val PERMISSION_REQUEST = 4319
        private const val SIDE = 480
        private const val VIDEO_BITRATE = 1_000_000
        private const val AUDIO_BITRATE = 64_000

        /** The camera gave no picture for this long: given up. */
        private const val START_TIMEOUT_MS = 6_000L
    }

    private val main = Handler(Looper.getMainLooper())
    private var permission: MethodChannel.Result? = null
    private var take: Take? = null

    /** True when the call was one of ours. */
    fun handle(call: MethodCall, reply: MethodChannel.Result): Boolean {
        when (call.method) {
            "notePermission" -> askPermission(reply)
            "noteStart" -> {
                val path = call.argument<String>("path")
                take?.cancel()
                take = null
                if (path == null || !granted()) {
                    reply.success(null)
                } else {
                    take = Take(File(path), call.argument<Boolean>("front") ?: true, Once(reply)).also { it.start() }
                }
            }
            "notePause" -> take?.pause(true, Once(reply)) ?: reply.success(false)
            "noteResume" -> take?.pause(false, Once(reply)) ?: reply.success(false)
            "noteFlip" -> take?.flip(Once(reply)) ?: reply.success(null)
            "noteStop" -> {
                take?.stop(Once(reply)) ?: reply.success(false)
                take = null
            }
            "noteCancel" -> {
                take?.cancel()
                take = null
                reply.success(null)
            }
            else -> return false
        }
        return true
    }

    /** The activity goes away: nothing is left recording. */
    fun dispose() {
        take?.cancel()
        take = null
    }

    private fun granted() = listOf(Manifest.permission.CAMERA, Manifest.permission.RECORD_AUDIO)
        .all { activity.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }

    private fun askPermission(reply: MethodChannel.Result) {
        if (granted()) return reply.success(true)
        // Asked again while the question is on screen: the first one is answered.
        permission?.success(false)
        permission = reply
        activity.requestPermissions(arrayOf(Manifest.permission.CAMERA, Manifest.permission.RECORD_AUDIO), PERMISSION_REQUEST)
    }

    /** onRequestPermissionsResult of DialogActivity. */
    fun onPermissionResult() {
        permission?.success(granted())
        permission = null
    }

    /** An answer given once, on the main thread, from any thread. */
    private inner class Once(private val reply: MethodChannel.Result) {
        private var done = false

        fun success(value: Any?) {
            main.post {
                if (done) return@post
                done = true
                reply.success(value)
            }
        }
    }

    /** One recording. Everything but the constructor runs on its own thread. */
    private inner class Take(private val file: File, private var front: Boolean, private var starting: Once?) {
        private val producer = textures.createSurfaceProducer().also { it.setSize(SIDE, SIDE) }
        private val previewSurface = producer.surface
        private val thread = HandlerThread("video-note").also { it.start() }
        private val handler = Handler(thread.looper)
        private val manager = activity.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        private val display = (activity.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager).getDisplay(Display.DEFAULT_DISPLAY)

        private var camera: CameraDevice? = null
        private var session: CameraCaptureSession? = null
        // Grows with every camera opened: what an earlier one still reports is ignored.
        private var opened = 0
        private var recorder: MediaRecorder? = null
        private var recording = false
        private var paused = false
        private var closed = false
        private var flipping: Once? = null
        private var painter: Painter? = null
        private var input: SurfaceTexture? = null
        private var inputSurface: Surface? = null
        private var swapped = false
        private var bufferWidth = SIDE
        private var bufferHeight = SIDE

        private fun answer() = mapOf("texture" to producer.id(), "width" to SIDE, "height" to SIDE, "front" to front)

        /** Runs [block] on the recording's thread; a failure ends the recording. */
        private fun run(block: () -> Unit) {
            handler.post { guarded(block) }
        }

        private fun guarded(block: () -> Unit) {
            if (closed) return
            try {
                block()
            } catch (_: Exception) {
                fail()
            }
        }

        fun start() {
            run {
                @Suppress("DEPRECATION")
                val r = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) MediaRecorder(activity) else MediaRecorder()
                recorder = r
                r.setAudioSource(MediaRecorder.AudioSource.CAMCORDER)
                r.setVideoSource(MediaRecorder.VideoSource.SURFACE)
                r.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4)
                r.setVideoEncoder(MediaRecorder.VideoEncoder.H264)
                r.setVideoSize(SIDE, SIDE)
                r.setVideoFrameRate(30)
                r.setVideoEncodingBitRate(VIDEO_BITRATE)
                r.setAudioEncoder(MediaRecorder.AudioEncoder.AAC)
                r.setAudioChannels(1)
                r.setAudioSamplingRate(44_100)
                r.setAudioEncodingBitRate(AUDIO_BITRATE)
                r.setOutputFile(file.path)
                r.setOnErrorListener { _, _, _ -> run { fail() } }
                r.prepare()
                val p = Painter(previewSurface, r.surface)
                painter = p
                val texture = SurfaceTexture(p.texture)
                input = texture
                inputSurface = Surface(texture)
                texture.setOnFrameAvailableListener({ guarded { onFrame() } }, handler)
                open()
            }
            handler.postDelayed({ if (!closed && starting != null) fail() }, START_TIMEOUT_MS)
        }

        // Asked for before any recording starts (granted()).
        @SuppressLint("MissingPermission")
        private fun open() {
            val wanted = if (front) CameraCharacteristics.LENS_FACING_FRONT else CameraCharacteristics.LENS_FACING_BACK
            val ids = manager.cameraIdList
            fun facing(id: String) = manager.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING)
            // A device with one camera only records with that one.
            val id = ids.firstOrNull { facing(it) == wanted } ?: ids.first()
            front = facing(id) == CameraCharacteristics.LENS_FACING_FRONT
            val about = manager.getCameraCharacteristics(id)
            val sizes = about.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)!!.getOutputSizes(SurfaceTexture::class.java)
            // The smallest picture that fills the square.
            val size = sizes.filter { min(it.width, it.height) >= SIDE }.minByOrNull { it.width.toLong() * it.height }
                ?: sizes.maxByOrNull { it.width.toLong() * it.height }!!
            bufferWidth = size.width
            bufferHeight = size.height
            swapped = (about.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0) % 180 != 0
            input!!.setDefaultBufferSize(size.width, size.height)
            val rate = about.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
                // 30 a second at most, dropping as low as it can in the dark.
                ?.filter { it.upper <= 30 }?.maxWithOrNull(compareBy({ it.upper }, { -it.lower }))
            val mine = ++opened
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                override fun onOpened(device: CameraDevice) {
                    if (closed || mine != opened) return device.close()
                    camera = device
                    guarded { stream(device, mine, rate) }
                }

                override fun onDisconnected(device: CameraDevice) {
                    device.close()
                    if (mine == opened) guarded { fail() }
                }

                override fun onError(device: CameraDevice, error: Int) {
                    device.close()
                    if (mine == opened) guarded { fail() }
                }
            }, handler)
        }

        private fun stream(device: CameraDevice, mine: Int, rate: android.util.Range<Int>?) {
            val request = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
            request.addTarget(inputSurface!!)
            request.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
            if (rate != null) request.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, rate)
            @Suppress("DEPRECATION")
            device.createCaptureSession(listOf(inputSurface!!), object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(s: CameraCaptureSession) {
                    if (closed || mine != opened) return
                    session = s
                    guarded { s.setRepeatingRequest(request.build(), null, handler) }
                }

                override fun onConfigureFailed(s: CameraCaptureSession) {
                    if (mine == opened) guarded { fail() }
                }
            }, handler)
        }

        private fun onFrame() {
            val p = painter ?: return
            val texture = input ?: return
            p.read(texture)
            // The camera is being changed: what is left of the old one is not shown.
            if (camera == null) return
            @Suppress("DEPRECATION")
            val turned = display?.rotation ?: Surface.ROTATION_0
            p.aim(swapped, bufferWidth, bufferHeight, turned, front)
            p.drawPreview()
            val r = recorder ?: return
            if (!recording) {
                // From the first picture on: no black start.
                r.start()
                recording = true
                starting?.success(answer())
                starting = null
            }
            flipping?.success(answer())
            flipping = null
            if (!paused) p.drawRecording(System.nanoTime())
        }

        fun pause(on: Boolean, reply: Once) {
            run {
                if (recording && paused != on) {
                    if (on) recorder?.pause() else recorder?.resume()
                    paused = on
                }
                reply.success(recording)
            }
        }

        /** The other camera; answers once its picture is there. */
        fun flip(reply: Once) {
            run {
                if (!recording || flipping != null) {
                    reply.success(null)
                    return@run
                }
                flipping = reply
                closeCamera()
                front = !front
                open()
            }
        }

        fun stop(reply: Once) {
            handler.post {
                // Failed meanwhile: there is nothing to send.
                if (closed) return@post reply.success(false)
                val ok = recording && finish()
                release()
                if (!ok) file.delete()
                reply.success(ok)
            }
        }

        fun cancel() {
            handler.post {
                if (closed) return@post
                if (recording) finish()
                release()
                file.delete()
            }
        }

        private fun finish(): Boolean = try {
            closeCamera()
            recorder?.stop()
            true
        } catch (_: RuntimeException) {
            // Stopped before anything was written.
            false
        }

        /** The camera or the encoder gave up: nothing is kept. */
        private fun fail() {
            if (closed) return
            val told = starting == null
            if (recording) finish()
            release()
            file.delete()
            if (told) main.post { channel.invokeMethod("noteFailed", file.path) }
        }

        private fun closeCamera() {
            opened++
            try {
                session?.close()
            } catch (_: Exception) {
            }
            session = null
            camera?.close()
            camera = null
        }

        private fun release() {
            closed = true
            starting?.success(null)
            starting = null
            flipping?.success(null)
            flipping = null
            closeCamera()
            input?.setOnFrameAvailableListener(null)
            painter?.release()
            painter = null
            inputSurface?.release()
            input?.release()
            recorder?.release()
            recorder = null
            main.post { producer.release() }
            thread.quitSafely()
        }
    }

    /** Draws the camera's picture, square and upright, on the preview and into the encoder. */
    private class Painter(preview: Surface, recording: Surface) {
        private val display: EGLDisplay = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        private val context: EGLContext
        private val previewTarget: EGLSurface
        private val recordingTarget: EGLSurface
        private val program: Int
        val texture: Int

        private val matrix = FloatArray(16)
        private val positions = floats(-1f, -1f, 1f, -1f, -1f, 1f, 1f, 1f)
        private val coordinates: FloatBuffer = floats(0f, 0f, 1f, 0f, 0f, 1f, 1f, 1f)

        init {
            val version = IntArray(2)
            check(EGL14.eglInitialize(display, version, 0, version, 1))
            val attributes = intArrayOf(
                EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8, EGL14.EGL_ALPHA_SIZE, 8,
                EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
                EGLExt.EGL_RECORDABLE_ANDROID, 1,
                EGL14.EGL_NONE,
            )
            val configs = arrayOfNulls<EGLConfig>(1)
            val count = IntArray(1)
            check(EGL14.eglChooseConfig(display, attributes, 0, configs, 0, 1, count, 0) && count[0] > 0)
            context = EGL14.eglCreateContext(display, configs[0], EGL14.EGL_NO_CONTEXT, intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE), 0)
            val none = intArrayOf(EGL14.EGL_NONE)
            previewTarget = EGL14.eglCreateWindowSurface(display, configs[0], preview, none, 0)
            recordingTarget = EGL14.eglCreateWindowSurface(display, configs[0], recording, none, 0)
            use(previewTarget)
            // The preview never holds the recording up.
            EGL14.eglSwapInterval(display, 0)

            program = GLES20.glCreateProgram()
            for ((type, source) in listOf(
                GLES20.GL_VERTEX_SHADER to
                    "attribute vec2 position; attribute vec2 coordinate; uniform mat4 matrix; varying vec2 at;" +
                    "void main() { gl_Position = vec4(position, 0.0, 1.0); at = (matrix * vec4(coordinate, 0.0, 1.0)).xy; }",
                GLES20.GL_FRAGMENT_SHADER to
                    "#extension GL_OES_EGL_image_external : require\n" +
                    "precision mediump float; varying vec2 at; uniform samplerExternalOES picture;" +
                    "void main() { gl_FragColor = texture2D(picture, at); }",
            )) {
                val shader = GLES20.glCreateShader(type)
                GLES20.glShaderSource(shader, source)
                GLES20.glCompileShader(shader)
                GLES20.glAttachShader(program, shader)
            }
            GLES20.glLinkProgram(program)
            val linked = IntArray(1)
            GLES20.glGetProgramiv(program, GLES20.GL_LINK_STATUS, linked, 0)
            check(linked[0] != 0)

            val names = IntArray(1)
            GLES20.glGenTextures(1, names, 0)
            texture = names[0]
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, texture)
            for ((name, value) in listOf(
                GLES20.GL_TEXTURE_MIN_FILTER to GLES20.GL_LINEAR,
                GLES20.GL_TEXTURE_MAG_FILTER to GLES20.GL_LINEAR,
                GLES20.GL_TEXTURE_WRAP_S to GLES20.GL_CLAMP_TO_EDGE,
                GLES20.GL_TEXTURE_WRAP_T to GLES20.GL_CLAMP_TO_EDGE,
            )) GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, name, value)
        }

        private fun floats(vararg values: Float): FloatBuffer =
            ByteBuffer.allocateDirect(values.size * 4).order(ByteOrder.nativeOrder()).asFloatBuffer().put(values).also { it.position(0) }

        private fun use(target: EGLSurface) = check(EGL14.eglMakeCurrent(display, target, target, context))

        /** Takes the camera's latest picture. */
        fun read(from: SurfaceTexture) {
            use(previewTarget)
            from.updateTexImage()
            from.getTransformMatrix(matrix)
        }

        /** Which part of the picture each corner of the square shows. The system's matrix makes
         *  the picture upright for the phone held upright, and a mirror image for the front
         *  camera; the phone may be [turned], and others see the person as they are, so the
         *  mirroring is undone (the preview is mirrored again by the app). */
        fun aim(swapped: Boolean, bufferWidth: Int, bufferHeight: Int, turned: Int, mirrored: Boolean) {
            val width = (if (swapped) bufferHeight else bufferWidth).toFloat()
            val height = (if (swapped) bufferWidth else bufferHeight).toFloat()
            val side = min(width, height)
            coordinates.position(0)
            for ((right, up) in listOf(-.5f to -.5f, .5f to -.5f, -.5f to .5f, .5f to .5f)) {
                val u = if (mirrored) -right else right
                val (x, y) = when (turned) {
                    Surface.ROTATION_90 -> up to -u
                    Surface.ROTATION_180 -> -u to -up
                    Surface.ROTATION_270 -> -up to u
                    else -> u to up
                }
                coordinates.put(.5f + x * side / width).put(.5f + y * side / height)
            }
            coordinates.position(0)
        }

        fun drawPreview() {
            use(previewTarget)
            draw()
            // Nowhere to show it for a moment (the app is being left): the recording goes on.
            EGL14.eglSwapBuffers(display, previewTarget)
        }

        fun drawRecording(atNanos: Long) {
            use(recordingTarget)
            draw()
            EGLExt.eglPresentationTimeANDROID(display, recordingTarget, atNanos)
            check(EGL14.eglSwapBuffers(display, recordingTarget))
        }

        private fun draw() {
            GLES20.glViewport(0, 0, SIDE, SIDE)
            GLES20.glUseProgram(program)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, texture)
            GLES20.glUniformMatrix4fv(GLES20.glGetUniformLocation(program, "matrix"), 1, false, matrix, 0)
            for ((name, values) in listOf("position" to positions, "coordinate" to coordinates)) {
                val at = GLES20.glGetAttribLocation(program, name)
                GLES20.glEnableVertexAttribArray(at)
                GLES20.glVertexAttribPointer(at, 2, GLES20.GL_FLOAT, false, 0, values)
            }
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
        }

        fun release() {
            EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
            EGL14.eglDestroySurface(display, previewTarget)
            EGL14.eglDestroySurface(display, recordingTarget)
            // The display is shared with the rest of the app: never terminated here.
            EGL14.eglDestroyContext(display, context)
            EGL14.eglReleaseThread()
        }
    }
}
