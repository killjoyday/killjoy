package dev.mast.app.platform

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.AppOpsManager
import android.app.admin.DevicePolicyManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.os.Process
import android.provider.Settings
import android.view.accessibility.AccessibilityManager
import androidx.core.app.NotificationManagerCompat

/** A permission or setting Mast needs, how to tell it is granted, and where to grant it. */
enum class Requirement(val title: String, val why: String) {
    Accessibility(
        "Accessibility service",
        "Sees which app is in front, and sends you home or locks the screen when a rule says to.",
    ),
    UsageAccess(
        "Usage access",
        "Fills in your usage from Android's own records for times the accessibility service wasn't running.",
    ),
    NotificationAccess(
        "Notification access",
        "Counts notifications per app and notices when tapping one opens an app.",
    ),
    DeviceAdmin(
        "Device admin",
        "Stops Mast being uninstalled while your rules are in force, and locks the screen if nothing else can.",
    ),
    Notifications(
        "Notifications",
        "Tells you when someone makes a rule about you or an app or agent suggests a change, and shows the quiet notification that keeps Mast running.",
    ),
    Battery(
        "Unrestricted battery use",
        "Keeps Android from stopping Mast in the background.",
    );

    fun isGranted(context: Context): Boolean = when (this) {
        // What Settings shows. The secure setting can still list a service
        // Android has dropped, for example after Mast was force-stopped.
        Accessibility ->
            context.getSystemService(AccessibilityManager::class.java)
                .getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK)
                .any { it.resolveInfo.serviceInfo.packageName == context.packageName }
        UsageAccess -> {
            val appOps = context.getSystemService(AppOpsManager::class.java)
            // Both are deprecated at API 36, and the replacement needs API 36.
            @Suppress("DEPRECATION")
            val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                appOps.unsafeCheckOpNoThrow(AppOpsManager.OPSTR_GET_USAGE_STATS, Process.myUid(), context.packageName)
            } else {
                appOps.checkOpNoThrow(AppOpsManager.OPSTR_GET_USAGE_STATS, Process.myUid(), context.packageName)
            }
            mode == AppOpsManager.MODE_ALLOWED
        }
        NotificationAccess ->
            context.packageName in NotificationManagerCompat.getEnabledListenerPackages(context)
        DeviceAdmin ->
            context.getSystemService(DevicePolicyManager::class.java).isAdminActive(MastDeviceAdmin.component(context))
        Notifications ->
            NotificationManagerCompat.from(context).areNotificationsEnabled()
        Battery ->
            context.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(context.packageName)
    }

    /** The system screen where the person grants this. */
    fun settingsIntent(context: Context): Intent {
        val packageUri = Uri.fromParts("package", context.packageName, null)
        return when (this) {
            Accessibility -> Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
            UsageAccess -> Intent(Settings.ACTION_USAGE_ACCESS_SETTINGS, packageUri)
            NotificationAccess -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Intent(Settings.ACTION_NOTIFICATION_LISTENER_DETAIL_SETTINGS).putExtra(
                    Settings.EXTRA_NOTIFICATION_LISTENER_COMPONENT_NAME,
                    ComponentName(context, MastNotificationListener::class.java).flattenToString(),
                )
            } else {
                Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)
            }
            DeviceAdmin -> Intent(DevicePolicyManager.ACTION_ADD_DEVICE_ADMIN)
                .putExtra(DevicePolicyManager.EXTRA_DEVICE_ADMIN, MastDeviceAdmin.component(context))
                .putExtra(DevicePolicyManager.EXTRA_ADD_EXPLANATION, why)
            Notifications -> Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
            Battery -> Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, packageUri)
        }
    }

    companion object {
        fun missing(context: Context): List<Requirement> = entries.filterNot { it.isGranted(context) }
    }
}
