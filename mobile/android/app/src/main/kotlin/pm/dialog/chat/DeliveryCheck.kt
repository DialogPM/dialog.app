package pm.dialog.chat

import android.app.Activity
import android.app.ActivityManager
import android.app.NotificationManager
import android.app.usage.UsageStatsManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

/**
 * The phone's settings that can hold back messages and calls, for "Why am I not getting
 * messages?" (mobile/lib/services/delivery_check.dart, channel "dialog/delivery"). Reads only
 * what an app may know about itself without any permission, and opens the system pages where the
 * user changes it. An answer this phone cannot give is left out.
 */
class DeliveryCheck(private val activity: Activity) {
    companion object {
        private const val TAG = "DeliveryCheck"

        /** Notification channels of mobile/lib/services/notifications.dart. */
        private const val MESSAGES_CHANNEL = "messages"
        private const val CALLS_CHANNEL = "calls"

        /** The "do not disturb" page; not in the SDK, but there on most phones. */
        private const val ZEN_SETTINGS = "android.settings.ZEN_MODE_SETTINGS"

        /** Makers whose phones stop apps in the background by settings of their own, and the
         *  pages with those settings (they differ by version, the first that opens is used). A
         *  maker without a known page gets the app's page in the system settings. */
        private val XIAOMI = listOf("com.miui.securitycenter" to "com.miui.permcenter.autostart.AutoStartManagementActivity")
        private val HUAWEI = listOf(
            "com.huawei.systemmanager" to "com.huawei.systemmanager.startupmgr.ui.StartupNormalAppListActivity",
            "com.huawei.systemmanager" to "com.huawei.systemmanager.optimize.process.ProtectActivity",
        )
        private val HONOR = listOf(
            "com.hihonor.systemmanager" to "com.hihonor.systemmanager.startupmgr.ui.StartupNormalAppListActivity",
        ) + HUAWEI
        private val OPPO = listOf(
            "com.coloros.safecenter" to "com.coloros.safecenter.permission.startup.StartupAppListActivity",
            "com.coloros.safecenter" to "com.coloros.safecenter.startupapp.StartupAppListActivity",
            "com.oppo.safe" to "com.oppo.safe.permission.startup.StartupAppListActivity",
        )
        private val ONEPLUS = listOf(
            "com.oneplus.security" to "com.oneplus.security.chainlaunch.view.ChainLaunchAppListActivity",
        ) + OPPO
        private val VIVO = listOf(
            "com.vivo.permissionmanager" to "com.vivo.permissionmanager.activity.BgStartUpManagerActivity",
            "com.iqoo.secure" to "com.iqoo.secure.ui.phoneoptimize.BgStartUpManager",
        )
        private val SAMSUNG = listOf(
            "com.samsung.android.lool" to "com.samsung.android.sm.battery.ui.BatteryActivity",
            "com.samsung.android.lool" to "com.samsung.android.sm.ui.battery.BatteryActivity",
        )
        private val ASUS = listOf("com.asus.mobilemanager" to "com.asus.mobilemanager.autostart.AutoStartActivity")
        private val VENDORS: Map<String, List<Pair<String, String>>> = mapOf(
            "xiaomi" to XIAOMI,
            "redmi" to XIAOMI,
            "poco" to XIAOMI,
            "huawei" to HUAWEI,
            "honor" to HONOR,
            "oppo" to OPPO,
            "realme" to OPPO,
            "oneplus" to ONEPLUS,
            "vivo" to VIVO,
            "iqoo" to VIVO,
            "samsung" to SAMSUNG,
            "asus" to ASUS,
            "meizu" to emptyList(),
            "tecno" to emptyList(),
            "infinix" to emptyList(),
            "itel" to emptyList(),
        )
    }

    private val notifications = activity.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "read" -> result.success(read())
            "open" -> result.success(open(call.arguments as? String ?: ""))
            else -> result.notImplemented()
        }
    }

    private fun read(): Map<String, Any> {
        val out = HashMap<String, Any>()
        // One answer that fails (a phone maker's own Android) does not take the others with it.
        fun put(key: String, value: () -> Any?) {
            try {
                value()?.let { out[key] = it }
            } catch (e: Exception) {
                Log.w(TAG, "$key: $e")
            }
        }
        put("notifications") { notifications.areNotificationsEnabled() }
        put("messagesChannel") { channelState(MESSAGES_CHANNEL, NotificationManager.IMPORTANCE_DEFAULT) }
        // Below "high" a call does not come up on the screen.
        put("callsChannel") { channelState(CALLS_CHANNEL, NotificationManager.IMPORTANCE_HIGH) }
        put("batteryExempt") {
            (activity.getSystemService(Context.POWER_SERVICE) as PowerManager).isIgnoringBatteryOptimizations(activity.packageName)
        }
        put("backgroundRestricted") { backgroundRestricted() }
        put("dataSaver") {
            (activity.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager).restrictBackgroundStatus ==
                ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED
        }
        put("fullScreen") { if (Build.VERSION.SDK_INT >= 34) notifications.canUseFullScreenIntent() else null }
        put("doNotDisturb") {
            when (notifications.currentInterruptionFilter) {
                NotificationManager.INTERRUPTION_FILTER_UNKNOWN -> null
                NotificationManager.INTERRUPTION_FILTER_ALL -> false
                else -> true
            }
        }
        put("vendor") { if (vendorPages() != null) Build.MANUFACTURER.replaceFirstChar { it.uppercase() } else null }
        return out
    }

    /** "ok", "silent" (below [wanted], or without a sound) or "off"; null before Android 8 and
     *  while the channel does not exist. */
    private fun channelState(id: String, wanted: Int): String? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return null
        val channel = notifications.getNotificationChannel(id) ?: return null
        return when {
            channel.importance == NotificationManager.IMPORTANCE_NONE -> "off"
            channel.importance < wanted || channel.sound == null -> "silent"
            else -> "ok"
        }
    }

    /** The user restricted the app's background use, or Android put it in the "restricted"
     *  standby bucket. (Using the app takes it out of the milder buckets, so those would never
     *  show here.) */
    private fun backgroundRestricted(): Boolean? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return null
        if ((activity.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager).isBackgroundRestricted) return true
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return false
        val usage = activity.getSystemService(Context.USAGE_STATS_SERVICE) as UsageStatsManager
        return usage.appStandbyBucket >= UsageStatsManager.STANDBY_BUCKET_RESTRICTED
    }

    private fun vendorPages(): List<Pair<String, String>>? = VENDORS[Build.MANUFACTURER.lowercase()]

    /** Opens the page [target] (DeliveryPageTarget in Dart), else the app's own page in the
     *  system settings. False when neither opened. */
    private fun open(target: String): Boolean {
        val app = Uri.parse("package:${activity.packageName}")
        val pages: List<Intent> = when (target) {
            "notifications" -> listOfNotNull(notificationPage())
            "messagesChannel" -> listOfNotNull(channelPage(MESSAGES_CHANNEL), notificationPage())
            "callsChannel" -> listOfNotNull(channelPage(CALLS_CHANNEL), notificationPage())
            "dataSaver" -> listOf(Intent(Settings.ACTION_IGNORE_BACKGROUND_DATA_RESTRICTIONS_SETTINGS).setData(app))
            "fullScreen" ->
                if (Build.VERSION.SDK_INT >= 34) {
                    listOf(Intent(Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT).setData(app))
                } else {
                    emptyList()
                }
            "doNotDisturb" -> listOf(Intent(ZEN_SETTINGS), Intent(Settings.ACTION_SOUND_SETTINGS))
            "vendor" -> vendorPages().orEmpty().map { (pkg, cls) -> Intent().setComponent(ComponentName(pkg, cls)) }
            else -> emptyList()
        }
        return (pages + Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).setData(app)).any(::start)
    }

    private fun notificationPage(): Intent? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, activity.packageName)
        } else {
            null
        }

    private fun channelPage(id: String): Intent? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, activity.packageName)
                .putExtra(Settings.EXTRA_CHANNEL_ID, id)
        } else {
            null
        }

    /** Missing on this phone, or not open to other apps (SecurityException): the next one. */
    private fun start(intent: Intent): Boolean =
        try {
            activity.startActivity(intent)
            true
        } catch (e: Exception) {
            Log.w(TAG, "cannot open ${intent.action ?: intent.component}: $e")
            false
        }
}
