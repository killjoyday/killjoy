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

    /**
     * The home screen in use: where enforcement sends people, so never
     * enforced on. Only the default one counts; Settings also declares a
     * fallback home activity, and that mustn't make Settings exempt.
     */
    fun homePackages(context: Context): Set<String> {
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
        val home = context.packageManager.resolveActivity(intent, PackageManager.MATCH_DEFAULT_ONLY)
            ?.activityInfo?.packageName
        // With no default chosen, the resolver ("android") answers instead.
        return setOfNotNull(home?.takeIf { it != "android" })
    }

    fun label(context: Context, app: String): String = try {
        val pm = context.packageManager
        pm.getApplicationLabel(pm.getApplicationInfo(app, 0)).toString()
    } catch (_: PackageManager.NameNotFoundException) {
        app
    }
}
