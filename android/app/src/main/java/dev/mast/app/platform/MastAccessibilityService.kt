package dev.mast.app.platform

import android.accessibilityservice.AccessibilityService
import android.content.ComponentName
import android.content.pm.PackageManager
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import android.view.inputmethod.InputMethodManager
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.ui.BlockActivity
import uniffi.mast_ffi.ReceiptOutcome

/**
 * Tracks the foreground app from window state changes and hands each change
 * to the core and the enforcer, and closes the mini viewer of an app a rule
 * blocks. The one thing it reads of any window is which app a mini viewer
 * belongs to.
 */
class MastAccessibilityService : AccessibilityService() {
    private var current: String? = null
    private var keyboards: Set<String> = emptySet()
    private val main = Handler(Looper.getMainLooper())

    /** The app whose mini viewer a rule blocks and Android wouldn't close. */
    private var stuckViewer: String? = null

    /** The app whose mini viewer Mast has just closed, and when: it takes a moment to go. */
    private var closedViewer: String? = null
    private var closedViewerAt = 0L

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
        if (event.eventType == AccessibilityEvent.TYPE_WINDOWS_CHANGED) return checkMiniViewer()
        if (event.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) return
        val app = event.packageName?.toString() ?: return
        val className = event.className?.toString() ?: return
        val activity = isActivity(app, className)
        if (isIgnored(app, className, activity) || isMiniViewer(app, event.windowId, activity)) return
        val now = System.currentTimeMillis()
        ScreenReceiver.appInFront(this, now)
        if (app == current) return
        cameToFront(app, now)
    }

    /**
     * Tells the core which app is in a floating mini viewer
     * (picture-in-picture), so its time there counts, and closes the viewer
     * if a rule blocks the app now. An app in a mini viewer is not in front,
     * so nothing else would count or stop it: sent home by a block, a video
     * app shrinks into one and carries on playing.
     *
     * Windows change far more often than mini viewers do, so the rules are
     * asked only when a viewer appears or changes hands, or with [again] set,
     * which [MastService] does every so often and Mast does when the rules
     * change: a limit can be reached while the viewer is up.
     */
    fun checkMiniViewer(again: Boolean = false, attempt: Int = 0) {
        val viewers = miniViewerWindows()
        val root = viewers.firstNotNullOfOrNull { window -> window.root?.takeUnless { it.packageName == SYSTEM_UI } }
        val known = ServiceState.miniViewer
        // With only Android's menu over the viewer to be seen, the app in it is the one it was.
        val app = root?.packageName?.toString() ?: known.takeIf { viewers.isNotEmpty() }
        val now = System.currentTimeMillis()
        ServiceState.miniViewer = app
        if (app != known) Mast.device.floating(app, now)
        if (app != stuckViewer) stuckViewer = null
        if (app != closedViewer) closedViewer = null
        if (root == null || app == null || (app == known && !again)) return
        // Closed a moment ago and still on its way out: closing it again would only say so twice.
        if (app == closedViewer && now - closedViewerAt < CLOSING_MS) return

        val stop = MastApp.enforcer.stopFor(app, now)
        val action = when (stop) {
            is Stop.Block -> "block"
            is Stop.Lock -> "lock_out"
            // A wait or a question is for opening the app, and it is open already.
            is Stop.Friction, null -> return
        }
        val closed = root.performAction(AccessibilityNodeInfo.ACTION_DISMISS)
        if (!closed && attempt < CLOSE_TRIES) {
            // Android refuses while the viewer is still shrinking into place.
            main.postDelayed({ checkMiniViewer(again = true, attempt + 1) }, CLOSE_RETRY_MS)
            return
        }
        // One that won't close is said once, not at every look.
        if (!closed && app == stuckViewer) return
        stuckViewer = app.takeUnless { closed }
        Log.i(MastApp.TAG, "mini viewer of $app ${if (closed) "closed" else "would not close"} for ${stop.restriction.ruleId}")
        if (closed) {
            closedViewer = app
            closedViewerAt = now
            MastApp.enforcer.miniViewerClosed(stop.restriction.ruleId, app, now)
            // If the core took the app to be in front, it isn't any more.
            if (current == app) sentHome(now)
        }
        Mast.device.receipt(
            if (closed) ReceiptOutcome.ENFORCED else ReceiptOutcome.UNENFORCED,
            stop.restriction.ruleId, action, app,
            if (closed) "mini viewer closed" else "mini viewer would not close", now,
        )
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
        // Nobody is left to say when the mini viewer goes away.
        if (ServiceState.miniViewer != null) {
            ServiceState.miniViewer = null
            Mast.device.floating(null, System.currentTimeMillis())
        }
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
    private fun isIgnored(app: String, className: String, activity: Boolean): Boolean {
        if (app in keyboards || app == SYSTEM_UI) return true
        if (app == packageName && className == BlockActivity::class.java.name) return true
        return !activity && (app == packageName || packageManager.getLaunchIntentForPackage(app) == null)
    }

    private fun isActivity(app: String, className: String): Boolean = try {
        packageManager.getActivityInfo(ComponentName(app, className), 0)
        true
    } catch (_: PackageManager.NameNotFoundException) {
        false
    }

    /**
     * An app in a mini viewer isn't in front, whatever the viewer's window
     * reports, and nor do the windows Android draws around the viewer in the
     * app's name put it there. An activity of the app in a window of its own
     * is the app opened again.
     */
    private fun isMiniViewer(app: String, windowId: Int, activity: Boolean): Boolean =
        miniViewerWindows().any { it.id == windowId || (!activity && it.root?.packageName?.toString() == app) }

    /**
     * The windows of the mini viewer: the app's own, and while its menu
     * (expand, close) is showing, one of Android's over it.
     */
    private fun miniViewerWindows(): List<AccessibilityWindowInfo> = windows.filter { it.isInPictureInPictureMode }

    companion object {
        /** How often, and how many times, to ask again for a mini viewer that wouldn't close. */
        private const val CLOSE_RETRY_MS = 250L
        private const val CLOSE_TRIES = 12

        /** How long a mini viewer Mast closed may take to go before Mast closes it again. */
        private const val CLOSING_MS = 3_000L

        private const val SYSTEM_UI = "com.android.systemui"

        /** How far back to look for the app that was in front when Mast started. */
        private const val LOOK_BACK_MS = 6 * 3_600_000L

        /** The running service, or null when the person has turned it off. */
        @Volatile
        var instance: MastAccessibilityService? = null
            private set
    }
}
