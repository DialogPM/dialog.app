package pm.dialog.chat

import android.app.Application
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioManager
import android.os.Build

/** The app's process. It exists only so that what must hold for the whole process is set
 *  before anything plays, however the process was started: by the activity, by a push, by the
 *  call or auto-answer services or by a call from the system (TelecomCalls). */
class DialogApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        LateFrameJni.install()
        blockAudioCapture(this)
    }
}

/** Neither other apps nor the system may capture the sound this app plays: the other side of
 *  a call, voice messages, videos (Android 10+; on older versions apps cannot capture another
 *  app's playback at all). The manifest's allowAudioPlaybackCapture="false" already keeps other
 *  apps out from the start of the process; this also keeps the system out. The cost: the
 *  system's live captions cannot transcribe what Dialog plays. Calling it again is harmless. */
fun blockAudioCapture(context: Context) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
    try {
        val audio = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
        audio.allowedCapturePolicy = AudioAttributes.ALLOW_CAPTURE_BY_NONE
    } catch (_: Exception) {
        // Never worth failing the start of the app over.
    }
}
