package pm.dialog.chat

import io.flutter.embedding.engine.FlutterJNI
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Test

/** An engine that is gone: neither bridge here was ever attached to one. */
class LateFrameJniTest {
    @Test
    fun `a late frame is dropped`() {
        val jni = LateFrameJni()
        assertFalse(jni.isAttached)
        jni.scheduleFrame()
    }

    @Test
    fun `a texture released late is dropped`() {
        LateFrameJni().unregisterTexture(1)
    }

    /** What the class is there for; Flutter's own bridge throws. */
    @Test
    fun `flutter's own bridge throws`() {
        assertThrows(RuntimeException::class.java) { FlutterJNI().scheduleFrame() }
        assertThrows(RuntimeException::class.java) { FlutterJNI().unregisterTexture(1) }
    }
}
