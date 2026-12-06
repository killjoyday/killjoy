package dev.mast.app.platform

import android.accessibilityservice.AccessibilityService
import android.content.ComponentName
import android.content.pm.PackageManager
import android.os.Handler
import android.os.Looper
import android.view.accessibility.AccessibilityEvent
import android.view.inputmethod.InputMethodManager
import dev.mast.app.MastApp
import dev.mast.app.core.Decision
import dev.mast.app.core.SessionCause
import dev.mast.app.core.SessionKind
import dev.mast.app.ui.BlockActivity

/**
 * Tracks the foreground app from window state changes and enforces what the
 * core decides. It never reads window content.
 */
class MastAccessibilityService : AccessibilityService() {
    private val handler = Handler(Looper.getMainLooper())
    private var current: String? = null
    private var keyboards: Set<String> = emptySet()

    /** Limits run out while an app is open, so the app in front is checked again regularly. */
    private val recheck = object : Runnable {
        override fun run() {
            current?.let(::enforceIfRestricted)
            handler.postDelayed(this, RECHECK_MS)
        }
    }

    override fun onServiceConnected() {
        instance = this
        ServiceState.accessibilityConnected = true
        keyboards = getSystemService(InputMethodManager::class.java)
            .enabledInputMethodList.map { it.packageName }.toSet()
        MastService.start(this)
        handler.postDelayed(recheck, RECHECK_MS)
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent) {
        if (event.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) return
        val app = event.packageName?.toString() ?: return
        val className = event.className?.toString() ?: return
        if (isIgnored(app, className) || app == current) return

        val now = System.currentTimeMillis()
        val previous = current
        current = app
        ServiceState.foreground = app
        ServiceState.foregroundSince = now
        val core = MastApp.core
        core.foregroundChanged(app, now)
        core.sessionStarted(SessionKind.Open, app, causeOfOpen(app, previous, now), now)
        enforceIfRestricted(app)
    }

    override fun onInterrupt() {}

    override fun onDestroy() {
        handler.removeCallbacks(recheck)
        instance = null
        ServiceState.accessibilityConnected = false
        super.onDestroy()
    }

    private fun enforceIfRestricted(app: String) {
        val platform = MastApp.platform
        if (app in Apps.homePackages(this)) platform.homeShown()
        if (platform.isExempt(app)) return
        val decision = MastApp.core.decide(app, System.currentTimeMillis())
        if (decision is Decision.Restricted) platform.enforce(app, decision)
    }

    /**
     * Keyboards, the system UI and Mast's own block screen don't change which
     * app is in front, and neither do windows that aren't activities, such as
     * popups and the notification shade.
     */
    private fun isIgnored(app: String, className: String): Boolean {
        if (app in keyboards || app == "com.android.systemui") return true
        if (app == packageName && className == BlockActivity::class.java.name) return true
        return try {
            packageManager.getActivityInfo(ComponentName(app, className), 0)
            false
        } catch (_: PackageManager.NameNotFoundException) {
            true
        }
    }

    private fun causeOfOpen(app: String, previous: String?, now: Long): SessionCause = when {
        NotificationTaps.openedFrom(app, now) -> SessionCause.Notification
        previous != null && previous in Apps.homePackages(this) -> SessionCause.Launcher
        else -> SessionCause.Unknown
    }

    companion object {
        private const val RECHECK_MS = 15_000L

        /** The running service, or null when the person has turned it off. */
        @Volatile
        var instance: MastAccessibilityService? = null
            private set
    }
}
