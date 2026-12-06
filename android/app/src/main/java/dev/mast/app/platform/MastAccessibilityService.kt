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
        Thread { Mast.refreshCapabilities() }.start()
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent) {
        if (event.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) return
        val app = event.packageName?.toString() ?: return
        val className = event.className?.toString() ?: return
        if (isIgnored(app, className) || app == current) return

        val now = System.currentTimeMillis()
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
        /** The running service, or null when the person has turned it off. */
        @Volatile
        var instance: MastAccessibilityService? = null
            private set
    }
}
