package pm.dialog.chat

import android.app.Activity
import android.content.ClipData
import android.content.Intent
import android.net.Uri
import android.os.Bundle

/** "Share to Dialog": what the system's share sheet opens (ACTION_SEND / ACTION_SEND_MULTIPLE).
 *  Shows nothing and reads nothing: it hands the text and the addresses of the shared items to
 *  the app's own activity, in the app's own task (a share started in the other app's task would
 *  give a second copy of the app). The right to read the items goes along with the addresses.
 *  Disabled while a disguised icon is in use, whose point is that nothing says "Dialog"
 *  (DialogActivity.setLauncherIcon). */
class ShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val from = intent
        // Not when reopened from the list of recent apps: that share was handled.
        val again = from.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        if (savedInstanceState == null && !again) {
            try {
                forward(from)
            } catch (_: Exception) {
                // Nothing usable in it, or no right to read it.
            }
        }
        finish()
    }

    private fun forward(from: Intent) {
        val uris = ShareIn.urisOf(from).filter { ShareIn.foreign(this, it) }.take(ShareIn.MAX_ITEMS)
        val text = ShareIn.textOf(from)
        if (uris.isEmpty() && text == null) return
        // Like a tap on the app's icon, so the running app comes to the front if there is one.
        val to = packageManager.getLaunchIntentForPackage(packageName) ?: return
        to.action = ShareIn.ACTION
        to.putExtra(Intent.EXTRA_TEXT, text)
        if (uris.isNotEmpty()) {
            val clip = ClipData.newRawUri(null, uris.first())
            for (u: Uri in uris.drop(1)) clip.addItem(ClipData.Item(u))
            to.clipData = clip
            to.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        startActivity(to)
    }
}
