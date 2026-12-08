package day.killjoy.app.platform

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
import day.killjoy.app.BuildCapabilities

/** A permission or setting Killjoy needs, how to tell it is granted, and where to grant it. */
enum class Requirement(val title: String, val why: String) {
    Accessibility(
        "Accessibility service",
        "Detects the open app and blocks it or locks the screen when a rule is active.",
    ),
    UsageAccess(
        "Usage access",
        "Imports Android's usage history and fills gaps if the accessibility service stops.",
    ),
    NotificationAccess(
        "Notification access",
        "Counts notifications per app and tracks notification-triggered opens.",
    ),
    DeviceAdmin(
        "Device admin",
        "Prevents uninstalling Killjoy while rules are active and allows locking the screen.",
    ),
    Notifications(
        "Notifications",
        "Alerts you to new rules or proposals, and keeps Killjoy's background service running.",
    ),
    Battery(
        "Unrestricted battery",
        "Prevents Android from stopping Killjoy in the background.",
    );

    fun isGranted(context: Context): Boolean = when (this) {
        // What Settings shows. The secure setting can still list a service
        // Android has dropped, for example after Killjoy was force-stopped.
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
            BuildCapabilities.deviceAdmin &&
                context.getSystemService(DevicePolicyManager::class.java).isAdminActive(KilljoyDeviceAdmin.component(context))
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
                    ComponentName(context, KilljoyNotificationListener::class.java).flattenToString(),
                )
            } else {
                Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)
            }
            DeviceAdmin -> Intent(DevicePolicyManager.ACTION_ADD_DEVICE_ADMIN)
                .putExtra(DevicePolicyManager.EXTRA_DEVICE_ADMIN, KilljoyDeviceAdmin.component(context))
                .putExtra(DevicePolicyManager.EXTRA_ADD_EXPLANATION, why)
            Notifications -> Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
            Battery -> if (BuildCapabilities.directBatteryExemption) {
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, packageUri)
            } else {
                Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
            }
        }
    }

    companion object {
        val available: List<Requirement>
            get() = entries.filter { it != DeviceAdmin || BuildCapabilities.deviceAdmin }

        fun missing(context: Context): List<Requirement> = available.filterNot { it.isGranted(context) }
    }
}
