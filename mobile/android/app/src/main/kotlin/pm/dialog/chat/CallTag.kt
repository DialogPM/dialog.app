package pm.dialog.chat

import android.content.Context
import android.util.Log
import java.io.File
import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * The tag of our incoming-call notifications, "call:<call id>:<tag>": HMAC-SHA256 of the call id
 * under a secret made once per install, which other apps cannot read. Made and explained in
 * mobile/lib/services/call_action_tag.dart; here only what the activity needs to tell our own
 * payload from one another app sent. Without the secret nothing is ours.
 */
object CallTag {
    private const val PREFIX = "call:"
    private const val KEY_FILE = "call_action.key"
    private const val KEY_LENGTH = 32

    /** The payload of [callId] with its tag; null without a secret. */
    fun payload(context: Context, callId: String): String? {
        val tag = tag(context, callId) ?: return null
        return "$PREFIX$callId:$tag"
    }

    /** Whether [payload] is one this app made for an incoming call. */
    fun valid(context: Context, payload: String): Boolean {
        if (!payload.startsWith(PREFIX)) return false
        val rest = payload.substring(PREFIX.length)
        val at = rest.lastIndexOf(':')
        if (at <= 0) return false
        val expected = tag(context, rest.substring(0, at)) ?: return false
        // Compares in a time that does not depend on where they differ.
        return MessageDigest.isEqual(expected.toByteArray(Charsets.UTF_8), rest.substring(at + 1).toByteArray(Charsets.UTF_8))
    }

    private fun tag(context: Context, callId: String): String? {
        if (callId.isEmpty()) return null
        return try {
            // Where path_provider's getApplicationSupportDirectory points.
            val secret = File(context.filesDir, KEY_FILE).readBytes()
            if (secret.size != KEY_LENGTH) return null
            val mac = Mac.getInstance("HmacSHA256")
            mac.init(SecretKeySpec(secret, "HmacSHA256"))
            mac.doFinal(callId.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(java.util.Locale.ROOT, it) }
        } catch (e: Exception) {
            Log.w("CallTag", "no secret for call notifications: $e")
            null
        }
    }
}
