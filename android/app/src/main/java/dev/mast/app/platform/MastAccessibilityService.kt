package dev.mast.app.platform

import android.accessibilityservice.AccessibilityService
import android.content.ComponentName
import android.content.pm.PackageManager
import android.view.accessibility.AccessibilityEvent
import android.view.inputmethod.InputMethodManager
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.ui.BlockActivity

/**
 * Tracks the foreground app from window state changes and hands each change
 * to the core and the enforcer. It never reads window content.
 */
class MastAccessibilityService : AccessibilityService() {
    private var current: String? = null
    private var keyboards: Set<String> = emptySet()

    override fun onServiceConnected() {
        instance = this
        ServiceState.accessibilityConnected = true
        keyboards = getSystemService(InputMethodManager::class.java)
            .enabledInputMethodList.map { it.packageName }.toSet()
        MastService.start(this)
        Thread {
            Mast.refreshCapabilities()
            findWhatIsInFront()
        }.start()
    }

    /**
     * Window changes say what comes to the front from now on. Mast can start
     * with an app already there, after an update or when Android restarts it,
     * and until something else came to the front that app would be neither
     * counted nor stopped. Android's own usage record says which app it is,
     * if Mast has been given leave to read it.
     */
    private fun findWhatIsInFront() {
        if (!Requirement.UsageAccess.isGranted(this)) return
        val now = System.currentTimeMillis()
        val app = UsageStatsSource(this).foregroundChanges(now - LOOK_BACK_MS, now).lastOrNull()?.first ?: return
        mainExecutor.execute { if (current == null) cameToFront(app, now) }
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent) {
        if (event.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) return
        val app = event.packageName?.toString() ?: return
        val className = event.className?.toString() ?: return
        if (isIgnored(app, className)) return
        val now = System.currentTimeMillis()
        ScreenReceiver.appInFront(this, now)
        if (app == current) return
        cameToFront(app, now)
    }

    private fun cameToFront(app: String, now: Long) {
        current = app
        ServiceState.foreground = app
        ServiceState.foregroundSince = now
        // Notify the enforcer first (so home runs any pending block screen and held locks enforce),
        // then feed the node, which evaluates and sends app directives through AndroidPlatform.
        MastApp.enforcer.foregroundChanged(app, now)
        // The home screen isn't use of anything.
        Mast.device.foreground(app.takeUnless { it in Apps.homePackages(this) }, now)
    }

    /**
     * The enforcer has sent the app in front home. The home screen doesn't
     * always announce itself as a window change, and without one the core
     * would go on believing the app was in front. It acts on an app when the
     * app comes to the front, so it would not act when the app was opened
     * again, or when a way through the rule ran out with the app still open.
     */
    fun sentHome(now: Long) {
        current = null
        ServiceState.foreground = null
        ServiceState.foregroundSince = now
        Mast.device.foreground(null, now)
    }

    override fun onInterrupt() {}

    override fun onDestroy() {
        instance = null
        ServiceState.accessibilityConnected = false
        Thread { Mast.refreshCapabilities() }.start()
        super.onDestroy()
    }

    /**
     * Keyboards, the system UI and Mast's own block screen don't change which
     * app is in front. Nor do windows that aren't activities, such as the
     * notification shade and system dialogs, unless they belong to an app
     * someone can open: a dialog of such an app means that app is in front,
     * and missing it would let a blocked app through.
     */
    private fun isIgnored(app: String, className: String): Boolean {
        if (app in keyboards || app == "com.android.systemui") return true
        if (app == packageName && className == BlockActivity::class.java.name) return true
        return try {
            packageManager.getActivityInfo(ComponentName(app, className), 0)
            false
        } catch (_: PackageManager.NameNotFoundException) {
            app == packageName || packageManager.getLaunchIntentForPackage(app) == null
        }
    }

    companion object {
        /** How far back to look for the app that was in front when Mast started. */
        private const val LOOK_BACK_MS = 6 * 3_600_000L

        /** The running service, or null when the person has turned it off. */
        @Volatile
        var instance: MastAccessibilityService? = null
            private set
    }
}
