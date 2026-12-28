package pm.dialog.chat

import io.flutter.FlutterInjector
import io.flutter.embedding.engine.FlutterJNI

/**
 * Flutter's bridge to its engine, which drops what a video texture still asks for after the
 * engine is gone.
 *
 * A frame of a call, a video or the camera reaches the engine through a message on the main
 * thread. One already waiting there when the activity (and the engine with it) is destroyed
 * asks a detached engine to draw, and Flutter 3.47 throws: "Cannot execute operation because
 * FlutterJNI is not attached to native" (FlutterRenderer.scheduleEngineFrame). Releasing a
 * texture late does the same (NoteRecorder lets go of its own from its recording thread).
 * There is nothing left to draw on or to release then.
 *
 * Flutter 3.50 checks for the frame by itself (flutter/flutter#191204); with it only the
 * release is left for this class.
 */
class LateFrameJni : FlutterJNI() {
    override fun scheduleFrame() {
        if (isAttached) super.scheduleFrame()
    }

    override fun unregisterTexture(textureId: Long) {
        if (isAttached) super.unregisterTexture(textureId)
    }

    companion object {
        /** For every engine of the process: called before the first one is made. */
        fun install() {
            try {
                FlutterInjector.setInstance(
                    FlutterInjector.Builder()
                        .setFlutterJNIFactory(object : FlutterJNI.Factory() {
                            override fun provideFlutterJNI(): FlutterJNI = LateFrameJni()
                        })
                        .build(),
                )
            } catch (_: IllegalStateException) {
                // Something already asked for Flutter's own: the app works as without this.
            }
        }
    }
}
