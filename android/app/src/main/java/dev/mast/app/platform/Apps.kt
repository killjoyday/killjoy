package dev.mast.app.platform

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager

data class InstalledApp(val app: String, val label: String)

/** Package lookups. Visibility comes from the `<queries>` in the manifest. */
object Apps {
    /** Apps someone can open from the launcher, apart from Mast. */
    fun launchable(context: Context): List<InstalledApp> {
        val pm = context.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        return pm.queryIntentActivities(intent, 0)
            .map { it.activityInfo.packageName }
            .distinct()
            .filter { it != context.packageName }
            .map { InstalledApp(it, label(context, it)) }
            .sortedBy { it.label.lowercase() }
    }

    /** Home screens: where enforcement sends people, so never enforced on. */
    fun homePackages(context: Context): Set<String> {
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
        return context.packageManager.queryIntentActivities(intent, PackageManager.MATCH_DEFAULT_ONLY)
            .map { it.activityInfo.packageName }
            .toSet()
    }

    fun label(context: Context, app: String): String = try {
        val pm = context.packageManager
        pm.getApplicationLabel(pm.getApplicationInfo(app, 0)).toString()
    } catch (_: PackageManager.NameNotFoundException) {
        app
    }
}
