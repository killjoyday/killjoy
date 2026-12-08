package day.killjoy.app.platform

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
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.ui.BlockActivity
import uniffi.killjoy_ffi.ReceiptOutcome
import uniffi.killjoy_ffi.siteShown

/**
 * Tracks the foreground app from window state changes and hands each change
 * to the core and the enforcer, and closes the mini viewer of an app a rule
 * blocks. It reads two things of what is on the screen: which app a mini
 * viewer belongs to, and the address in a browser's address bar, so that
 * rules can be about sites ([Browsers]).
 */
class KilljoyAccessibilityService : AccessibilityService() {
    private var current: String? = null

    /** Which site [current] shows, and the last site seen in each browser. */
    private val sites = BrowserSiteTracker(::siteShown)
    private var siteCheckPending = false
    private var keyboards: Set<String> = emptySet()
    private val main = Handler(Looper.getMainLooper())

    /** The app whose mini viewer a rule blocks and Android wouldn't close. */
    private var stuckViewer: String? = null

    /** The app whose mini viewer Killjoy has just closed, and when: it takes a moment to go. */
    private var closedViewer: String? = null
    private var closedViewerAt = 0L

    override fun onServiceConnected() {
        instance = this
        ServiceState.accessibilityConnected = true
        keyboards = getSystemService(InputMethodManager::class.java)
            .enabledInputMethodList.map { it.packageName }.toSet()
        KilljoyService.start(this)
        Thread {
            Killjoy.refreshCapabilities()
            findWhatIsInFront()
        }.start()
    }

    /**
     * Window changes say what comes to the front from now on. Killjoy can start
     * with an app already there, after an update or when Android restarts it,
     * and until something else came to the front that app would be neither
     * counted nor stopped. Android's own usage record says which app it is,
     * if Killjoy has been given leave to read it.
     */
    private fun findWhatIsInFront() {
        if (!Requirement.UsageAccess.isGranted(this)) return
        val now = System.currentTimeMillis()
        val app = UsageStatsSource(this).foregroundChanges(now - LOOK_BACK_MS, now).lastOrNull()?.first ?: return
        mainExecutor.execute { if (current == null) cameToFront(app, now) }
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent) {
        if (event.eventType == AccessibilityEvent.TYPE_WINDOWS_CHANGED) return checkMiniViewer()
        // Asked for only while a browser is in front ([watchAddress]).
        if (event.eventType == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED) {
            if (event.packageName?.toString() == current) siteMayHaveChanged()
            return
        }
        if (event.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) return
        val app = event.packageName?.toString() ?: return
        val className = event.className?.toString() ?: return
        val activity = isActivity(app, className)
        if (isIgnored(app, className, activity) || isMiniViewer(app, event.windowId, activity)) return
        val now = System.currentTimeMillis()
        ScreenReceiver.appInFront(this, now)
        if (app == current) return siteMayHaveChanged()
        cameToFront(app, now)
    }

    /**
     * Looks at the browser's address bar shortly, once for however many
     * changes arrive in the meantime: a page that is loading or scrolling
     * reports changes many times a second.
     */
    private fun siteMayHaveChanged() {
        if (siteCheckPending || current?.let(Browsers::isKnown) != true) return
        siteCheckPending = true
        main.postDelayed({
            siteCheckPending = false
            checkSite()
        }, SITE_CHECK_MS)
    }

    /**
     * Tells the core and the enforcer when the browser in front shows a
     * different site. While someone types in the address bar, or the bar is
     * out of sight, the browser is still where it was. [KilljoyService] also
     * calls this every so often, in case a change went unreported.
     */
    fun checkSite() {
        val app = current?.takeIf(Browsers::isKnown) ?: return
        val root = windowOf(app) ?: return
        val update = sites.onAddressRead(app, Browsers.address(app, root))
        ServiceState.addressRead = sites.addressRead
        if (update == null) return
        val now = System.currentTimeMillis()
        ServiceState.site = update.site
        KilljoyApp.enforcer.foregroundChanged(app, update.site, now)
        Killjoy.device.foreground(app, update.site, now)
    }

    /** The window [app] has in front, to look for its address bar in. */
    private fun windowOf(app: String): AccessibilityNodeInfo? =
        rootInActiveWindow?.takeIf { it.packageName?.toString() == app }
            ?: windows.firstNotNullOfOrNull { window ->
                window.takeIf { it.type == AccessibilityWindowInfo.TYPE_APPLICATION && !it.isInPictureInPictureMode }
                    ?.root?.takeIf { it.packageName?.toString() == app }
            }

    /**
     * Asks Android for every change inside the window in front, but only
     * while that window is a browser's: there are a great many of them, and
     * the address changing is the only one Killjoy wants.
     */
    private fun watchAddress(watch: Boolean) {
        val info = serviceInfo ?: return
        val types = if (watch) WINDOW_EVENTS or AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED else WINDOW_EVENTS
        if (info.eventTypes == types) return
        info.eventTypes = types
        serviceInfo = info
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
     * which [KilljoyService] does every so often and Killjoy does when the rules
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
        if (app != known) Killjoy.device.floating(app, now)
        if (app != stuckViewer) stuckViewer = null
        if (app != closedViewer) closedViewer = null
        if (root == null || app == null || (app == known && !again)) return
        // Closed a moment ago and still on its way out: closing it again would only say so twice.
        if (app == closedViewer && now - closedViewerAt < CLOSING_MS) return

        val stop = KilljoyApp.enforcer.stopFor(app, now)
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
        Log.i(KilljoyApp.TAG, "mini viewer of $app ${if (closed) "closed" else "would not close"} for ${stop.restriction.ruleId}")
        if (closed) {
            closedViewer = app
            closedViewerAt = now
            KilljoyApp.enforcer.miniViewerClosed(stop.restriction.ruleId, app, now)
            // If the core took the app to be in front, it isn't any more.
            if (current == app) sentHome(now)
        }
        Killjoy.device.receipt(
            if (closed) ReceiptOutcome.ENFORCED else ReceiptOutcome.UNENFORCED,
            stop.restriction.ruleId, action, app,
            if (closed) "mini viewer closed" else "mini viewer would not close", now,
        )
    }

    private fun cameToFront(app: String, now: Long) {
        current = app
        val browser = Browsers.isKnown(app)
        watchAddress(browser)
        // A browser's window may not be there to read yet; if not, the look that follows finds the site.
        val read = if (browser) windowOf(app)?.let { Browsers.address(app, it) } else null
        val site = sites.onForeground(app, browser, read)
        ServiceState.foreground = app
        ServiceState.foregroundSince = now
        ServiceState.site = site
        ServiceState.addressRead = sites.addressRead
        // Notify the enforcer first (so home runs any pending block screen and held locks enforce),
        // then feed the node, which evaluates and sends app directives through AndroidPlatform.
        KilljoyApp.enforcer.foregroundChanged(app, site, now)
        // The home screen isn't use of anything.
        Killjoy.device.foreground(app.takeUnless { it in Apps.homePackages(this) }, site, now)
        if (browser) siteMayHaveChanged()
    }

    /**
     * Drops the site remembered for [app] after Killjoy sent the browser away
     * from a blocked page, so returning to [app] before the empty page loads
     * doesn't count or block the old site again.
     */
    fun forgetSite(app: String) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            sites.forget(app)
        } else {
            main.post { sites.forget(app) }
        }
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
        sites.onSentHome()
        watchAddress(false)
        ServiceState.foreground = null
        ServiceState.foregroundSince = now
        ServiceState.site = null
        ServiceState.addressRead = false
        Killjoy.device.foreground(null, null, now)
    }

    override fun onInterrupt() {}

    override fun onDestroy() {
        instance = null
        ServiceState.accessibilityConnected = false
        // Nobody is left to say when the mini viewer goes away.
        if (ServiceState.miniViewer != null) {
            ServiceState.miniViewer = null
            Killjoy.device.floating(null, System.currentTimeMillis())
        }
        Thread { Killjoy.refreshCapabilities() }.start()
        super.onDestroy()
    }

    /**
     * Keyboards, the system UI and Killjoy's own block screen don't change which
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

        /** How long a mini viewer Killjoy closed may take to go before Killjoy closes it again. */
        private const val CLOSING_MS = 3_000L

        private const val SYSTEM_UI = "com.android.systemui"

        /** The events Killjoy always asks for; the service's XML says the same. */
        private const val WINDOW_EVENTS =
            AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED or AccessibilityEvent.TYPE_WINDOWS_CHANGED

        /** How soon after a change in a browser's window its address bar is read. */
        private const val SITE_CHECK_MS = 150L

        /** How far back to look for the app that was in front when Killjoy started. */
        private const val LOOK_BACK_MS = 6 * 3_600_000L

        /** The running service, or null when the person has turned it off. */
        @Volatile
        var instance: KilljoyAccessibilityService? = null
            private set
    }
}
