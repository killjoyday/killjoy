package day.killjoy.app.platform

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.util.LruCache
import androidx.core.graphics.drawable.toBitmap
import day.killjoy.app.core.Killjoy

data class InstalledApp(val app: String, val label: String)

/** Package lookups. Visibility comes from the `<queries>` in the manifest. */
object Apps {
    private val labels = HashMap<String, String>()
    private val icons = LruCache<String, Bitmap>(96)

    /** Apps someone can open from the launcher, apart from Killjoy. */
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

    /**
     * The app's name: its own label when it is installed here, otherwise the
     * name of its service by the catalogue and the account's mappings (an
     * app on another device, or one since uninstalled), and only then its
     * package name.
     */
    fun label(context: Context, app: String): String = synchronized(labels) {
        labels.getOrPut(app) {
            try {
                val pm = context.packageManager
                pm.getApplicationLabel(pm.getApplicationInfo(app, 0)).toString()
            } catch (_: PackageManager.NameNotFoundException) {
                Killjoy.device.appServiceName(app) ?: app
            }
        }
    }

    /** The app's launcher icon, or null if it is no longer installed. */
    fun icon(context: Context, app: String): Bitmap? {
        icons.get(app)?.let { return it }
        return try {
            context.packageManager.getApplicationIcon(app).toBitmap(ICON_PX, ICON_PX).also { icons.put(app, it) }
        } catch (_: PackageManager.NameNotFoundException) {
            null
        }
    }

    private const val ICON_PX = 96
}
