package day.killjoy.app.platform

import android.accessibilityservice.AccessibilityService
import android.app.ActivityManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.admin.DevicePolicyManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.telecom.TelecomManager
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import day.killjoy.app.BuildCapabilities
import day.killjoy.app.KilljoyApp
import day.killjoy.app.R
import day.killjoy.app.ui.BlockActivity
import day.killjoy.app.ui.MainActivity
import day.killjoy.app.ui.duration
import uniffi.killjoy_ffi.ApplyOutcome
import uniffi.killjoy_ffi.DeviceInterface
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.PlatformDirective
import uniffi.killjoy_ffi.PlatformDirectiveKind
import uniffi.killjoy_ffi.Restriction

/** What the block screen is asked to do about one app, or one site in a browser. */
sealed interface Stop {
    val restriction: Restriction

    /** The whole device is locked apart from an allowlist. */
    data class Lock(override val restriction: Restriction, val action: DraftAction.LockOut) : Stop

    data class Block(override val restriction: Restriction, val close: Boolean) : Stop

    /**
     * The app may open once the person has waited [seconds] and, with
     * [askWhy], said what they are opening it for. [rules] are every rule
     * whose friction this covers.
     */
    data class Friction(
        override val restriction: Restriction,
        val seconds: Int,
        val askWhy: Boolean,
        val rules: Set<String>,
    ) : Stop
}

/**
 * Carries out the directives that `killjoy-node` sends through [AndroidPlatform],
 * and resolves what [BlockActivity] should display for a held app.
 */
class Enforcer(private val context: Context, private val device: DeviceInterface) {
    private val main = Handler(Looper.getMainLooper())
    private val lock = Any()

    /** Friction someone has been through: the rules it covered, and when the app left the front. */
    private class Pass(val rules: Set<String>, var leftAt: Long? = null)

    /** A whole-device lock currently held by the node. */
    private data class ActiveLock(val ruleId: String, val allow: Set<String>, val screenOff: Boolean)

    /**
     * Passes, and what was last stopped, go by the thing a rule holds: the
     * site a browser shows, or else the app. A pass for a site is for that
     * site, not for the browser.
     */
    private val passes = mutableMapOf<String, Pass>()
    private var front: String? = null

    /** The site [front] shows, when it is a browser Killjoy can read the address of. */
    private var frontSite: String? = null
    private var activeLock: ActiveLock? = null

    /** A block screen waiting for the home screen to come up, so going home doesn't cover it. */
    private var pendingBlockScreen: Runnable? = null
    private var pendingBlock: String? = null
    private var lastEnforced: String? = null
    private var lastEnforcedAt: Long = 0L

    /** When each rule last told someone about each app, so it doesn't say so again at every open. */
    private val told = mutableMapOf<Pair<String, String>, Long>()

    /**
     * What Android can do here, by the action's name in the core. Everything
     * needs the accessibility service, which is how Killjoy knows what is in
     * front; telling also needs leave to post notifications.
     */
    val enforceable: List<String>
        get() = when {
            KilljoyAccessibilityService.instance == null -> emptyList()
            NotificationManagerCompat.from(context).areNotificationsEnabled() -> listOf("block", "wait", "intent", "inform", "lock_out")
            else -> listOf("block", "wait", "intent", "lock_out")
        }

    /**
     * Never restricted: Killjoy itself, the system UI, the home screen (where
     * enforcement sends people) and the phone app, so calls always work.
     */
    fun isExempt(app: String): Boolean =
        app == context.packageName || app == SYSTEM_UI || app == dialer || app in Apps.homePackages(context)

    val dialer: String? by lazy { context.getSystemService(TelecomManager::class.java)?.defaultDialerPackage }

    /**
     * Applies one directive delivered by `killjoy-node` on the callback thread.
     * The node records a `core/receipt` from the returned [ApplyOutcome].
     */
    fun applyDirective(directive: PlatformDirective): ApplyOutcome = when (val kind = directive.kind) {
        is PlatformDirectiveKind.App -> applyAppDirective(directive.ruleId, kind.app, kind.action)
        is PlatformDirectiveKind.LockOut -> applyLockOutDirective(directive.ruleId, kind)
        is PlatformDirectiveKind.Other -> ApplyOutcome.Unsupported("Android can't enforce ${kind.action}")
    }

    private fun applyAppDirective(ruleId: String, app: String, action: DraftAction): ApplyOutcome {
        if (isExempt(app)) return ApplyOutcome.Enforced("exempt")
        val now = System.currentTimeMillis()
        // The core acts on what is in front, which for a browser is the site it shows.
        val site = synchronized(lock) { frontSite.takeIf { front == app } }
        val held = site ?: app
        if (action is DraftAction.Inform) return inform(ruleId, app, site, now)
        val service = KilljoyAccessibilityService.instance
            ?: return ApplyOutcome.Unsupported("accessibility off")
        synchronized(lock) {
            if (action is DraftAction.Wait || action is DraftAction.Intent) {
                if (passes[held]?.rules?.contains(ruleId) == true) {
                    return ApplyOutcome.Enforced("friction pass")
                }
            }
            if (pendingBlock == held || (lastEnforced == held && now - lastEnforcedAt < DEDUP_MS)) {
                return ApplyOutcome.Enforced(null)
            }
            lastEnforced = held
            lastEnforcedAt = now
        }
        Log.i(KilljoyApp.TAG, "enforcing $action on $held by $ruleId")
        main.post {
            if (site == null) {
                goHomeThenShowBlockScreen(service, app, null)
                if (action is DraftAction.Block && action.close && canCloseApps) {
                    main.postDelayed({ closeApp(app) }, CLOSE_DELAY_MS)
                }
                return@post
            }
            // A page can change in the moment since the core looked at it.
            val showing = synchronized(lock) { frontSite.takeIf { front == app } }
            val stop = stopFor(app, now, showing) ?: return@post
            takeAway(service, app, showing, stop, now)
        }
        return ApplyOutcome.Enforced(null)
    }

    /**
     * Sends [app] home and shows what holds it. When what holds it is a
     * block on the [site] it shows and not on the browser, the browser
     * first leaves the site, or the same page would be there, and be
     * stopped, every time the browser was opened. A pause or a question
     * leaves the page where it is, to be opened once it is done.
     */
    private fun takeAway(service: KilljoyAccessibilityService, app: String, site: String?, stop: Stop, now: Long) {
        val siteOnly = site != null && stop is Stop.Block && stopFor(app, now, null) == null
        if (!siteOnly) return goHomeThenShowBlockScreen(service, app, site)
        // A browser that won't take an empty page from Killjoy goes back a page instead.
        if (!Browsers.leaveSite(context, app)) {
            service.forgetSite(app)
            service.performGlobalAction(AccessibilityService.GLOBAL_ACTION_BACK)
        }
        main.postDelayed({ goHomeThenShowBlockScreen(service, app, site) }, LEAVE_SITE_MS)
    }

    /** Says that [ruleId] is in force for [app], or the [site] it shows, and stops nothing. */
    private fun inform(ruleId: String, app: String, site: String?, now: Long): ApplyOutcome {
        if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) {
            return ApplyOutcome.Unsupported("notifications off")
        }
        synchronized(lock) {
            val last = told[ruleId to (site ?: app)]
            if (last != null && now - last < TELL_AGAIN_MS) return ApplyOutcome.Enforced("already told")
            told[ruleId to (site ?: app)] = now
        }
        val rule = device.rules(now).firstOrNull { it.id == ruleId }
        val progress = rule?.progress
        val text = when (val limit = rule?.draft?.limit) {
            is Limit.Time -> progress?.let {
                "${duration(it.value.toLong())} of your ${duration(it.limit.toLong())} limit is used, and you asked to be told rather than stopped."
            }
            is Limit.Opens -> progress?.let { "Opened ${it.value.toInt()} of ${limit.count} times, which is the limit you set." }
            is Limit.Unlocks -> progress?.let { "Picked up ${it.value.toInt()} of ${limit.count} times, which is the limit you set." }
            null -> null
        } ?: "Your rule is holding now, though you only asked to be told."
        notice(ruleId, site ?: Apps.label(context, app), text)
        return ApplyOutcome.Enforced(null)
    }

    /**
     * A rule closed [app]'s floating mini viewer. Unless the block screen has
     * just said so, a notice does: otherwise the viewer would vanish with
     * nothing to say why.
     */
    fun miniViewerClosed(ruleId: String, app: String, now: Long) {
        val shown = synchronized(lock) { lastEnforced == app && now - lastEnforcedAt < JUST_BLOCKED_MS }
        if (shown || !NotificationManagerCompat.from(context).areNotificationsEnabled()) return
        notice(ruleId, Apps.label(context, app), "Closed because your rule blocks it, even in the corner.")
    }

    /** Posts a notice titled [about], an app's name or a site, that opens the rule behind it. */
    private fun notice(ruleId: String, about: String, text: String) {
        val manager = context.getSystemService(NotificationManager::class.java)
        // High importance, so it shows over the app it is about.
        manager.createNotificationChannel(NotificationChannel(NOTICE_CHANNEL, "Rule notices", NotificationManager.IMPORTANCE_HIGH))
        val open = PendingIntent.getActivity(
            context, ruleId.hashCode(), MainActivity.showRule(context, ruleId),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notice = Notification.Builder(context, NOTICE_CHANNEL)
            .setContentTitle(about)
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_stat_killjoy)
            .setContentIntent(open)
            .setAutoCancel(true)
            .setTimeoutAfter(NOTICE_SHOWN_MS)
            .build()
        manager.notify(ruleId, NOTICE_ID, notice)
    }

    private fun applyLockOutDirective(ruleId: String, kind: PlatformDirectiveKind.LockOut): ApplyOutcome {
        if (!kind.active) {
            synchronized(lock) { activeLock = null }
            return ApplyOutcome.Enforced(null)
        }
        val currentFront: String?
        val currentSite: String?
        synchronized(lock) {
            activeLock = ActiveLock(ruleId, kind.allow.toSet(), kind.screenOff)
            currentFront = front
            currentSite = frontSite
        }
        val service = KilljoyAccessibilityService.instance
        if (service == null) {
            if (kind.screenOff && BuildCapabilities.deviceAdmin) {
                val dpm = context.getSystemService(DevicePolicyManager::class.java)
                if (dpm.isAdminActive(KilljoyDeviceAdmin.component(context))) {
                    main.post { lockScreen() }
                    return ApplyOutcome.Enforced("screen off")
                }
            }
            return ApplyOutcome.Unsupported("accessibility off")
        }
        main.post {
            // The directive lists the apps the lock leaves open; a site it leaves open is the core's to say.
            if (currentFront != null && !isExempt(currentFront) && currentFront !in kind.allow &&
                stopFor(currentFront, System.currentTimeMillis(), currentSite) != null
            ) {
                goHomeThenShowBlockScreen(service, currentFront, currentSite)
            }
            if (kind.screenOff) {
                main.postDelayed({ lockScreen() }, SCREEN_OFF_DELAY_MS)
            }
        }
        return ApplyOutcome.Enforced(null)
    }

    /** [app] has come to the front, or the [site] it shows has changed. */
    fun foregroundChanged(app: String, site: String?, now: Long) {
        val heldLock: ActiveLock?
        val held = site ?: app
        synchronized(lock) {
            (frontSite ?: front)?.takeIf { it != held }?.let { passes[it]?.leftAt = now }
            front = app
            frontSite = site
            passes[held]?.let { pass ->
                val leftAt = pass.leftAt
                if (leftAt != null && now - leftAt > PASS_GRACE_MS) passes.remove(held) else pass.leftAt = null
            }
            heldLock = activeLock
        }
        if (app in Apps.homePackages(context)) {
            main.post {
                val pending = synchronized(lock) {
                    val run = pendingBlockScreen
                    pendingBlockScreen = null
                    pendingBlock = null
                    run
                }
                pending?.let {
                    main.removeCallbacks(it)
                    it.run()
                }
            }
            return
        }
        // The node emits LockOut only when the lock begins or lifts, not on
        // each app launch during the lock, so enforce a held lock here.
        if (heldLock != null && !isExempt(app) && app !in heldLock.allow) {
            val stop = stopFor(app, now, site)
            if (stop is Stop.Lock) {
                val service = KilljoyAccessibilityService.instance ?: return
                goHomeThenShowBlockScreen(service, app, site)
            }
        }
    }

    /** Looks again at the lock state and app in front after a local rule change. */
    fun recheck(now: Long = System.currentTimeMillis()) {
        main.post { KilljoyAccessibilityService.instance?.checkMiniViewer(again = true) }
        val (app, site) = synchronized(lock) { front to frontSite }
        if (app == null || isExempt(app)) return
        val stop = stopFor(app, now, site) ?: return
        val service = KilljoyAccessibilityService.instance ?: return
        main.post { takeAway(service, app, site, stop, now) }
    }

    /** The person completed the wait or the question for [rules] on [held], an app or a site. */
    fun passFriction(held: String, rules: Set<String>) {
        synchronized(lock) {
            passes[held] = Pass(rules)
        }
    }

    /** What stops [app] now, showing [site] if it is a browser showing one, or null if it may be used. */
    fun stopFor(app: String, now: Long, site: String? = null): Stop? {
        if (isExempt(app)) return null
        var lockStop: Stop.Lock? = null
        var block: Stop.Block? = null
        var seconds = 0
        var askWhy = false
        var frictionBy: Restriction? = null
        val frictionRules = mutableSetOf<String>()
        for (restriction in device.decide(app, site, now)) {
            when (val action = restriction.actions.firstOrNull { it !is DraftAction.Other }) {
                null -> Unit
                is DraftAction.LockOut -> if (app !in action.allow) lockStop = lockStop ?: Stop.Lock(restriction, action)
                is DraftAction.Block -> block = block ?: Stop.Block(restriction, action.close)
                is DraftAction.Wait -> {
                    seconds = maxOf(seconds, action.seconds.toInt())
                    frictionBy = frictionBy ?: restriction
                    frictionRules += restriction.ruleId
                }
                is DraftAction.Intent -> {
                    askWhy = true
                    frictionBy = frictionBy ?: restriction
                    frictionRules += restriction.ruleId
                }
                is DraftAction.Inform, is DraftAction.Other -> Unit
            }
        }
        lockStop?.let { return it }
        block?.let { return it }
        val friction = frictionBy ?: return null
        val passed = synchronized(lock) { passes[site ?: app]?.rules?.containsAll(frictionRules) == true }
        if (passed) return null
        return Stop.Friction(friction, seconds, askWhy, frictionRules)
    }

    /**
     * Going home is asynchronous, so the block screen waits until the home
     * screen is in front (or a short timeout passes); otherwise home covers it.
     */
    private fun goHomeThenShowBlockScreen(service: KilljoyAccessibilityService, app: String, site: String?) {
        val show = Runnable {
            synchronized(lock) {
                pendingBlockScreen = null
                pendingBlock = null
            }
            service.startActivity(BlockActivity.intent(service, app, site).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
        synchronized(lock) {
            pendingBlockScreen?.let(main::removeCallbacks)
            pendingBlockScreen = show
            pendingBlock = site ?: app
            front = null
            frontSite = null
        }
        service.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME)
        // Posted, so it comes after whatever is still handling the app's arrival.
        main.post { service.sentHome(System.currentTimeMillis()) }
        main.postDelayed(show, HOME_TIMEOUT_MS)
    }

    /** Turns the screen off. Returns whether anything could. */
    fun lockScreen(): Boolean {
        val service = KilljoyAccessibilityService.instance
        if (service?.performGlobalAction(AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN) == true) return true
        if (!BuildCapabilities.deviceAdmin) return false
        val dpm = context.getSystemService(DevicePolicyManager::class.java)
        if (!dpm.isAdminActive(KilljoyDeviceAdmin.component(context))) return false
        dpm.lockNow()
        return true
    }

    /**
     * Ends [app]'s process once it is in the background. From Android 14 an
     * app may only end its own processes, so there a block leaves the blocked
     * app's process alone (it still can't be used).
     */
    private val canCloseApps = Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE

    private fun closeApp(app: String) {
        context.getSystemService(ActivityManager::class.java).killBackgroundProcesses(app)
    }

    private companion object {
        const val SYSTEM_UI = "com.android.systemui"
        const val CLOSE_DELAY_MS = 1_500L
        const val HOME_TIMEOUT_MS = 1_000L
        const val SCREEN_OFF_DELAY_MS = 2_500L
        const val DEDUP_MS = 600L

        /** How long a browser is given to leave a blocked site before it is sent home. */
        const val LEAVE_SITE_MS = 350L

        /** A block screen shown this recently has already said why a mini viewer closed. */
        const val JUST_BLOCKED_MS = 5_000L

        /** A friction pass survives leaving the app for this long, such as for a share sheet. */
        const val PASS_GRACE_MS = 20_000L

        const val NOTICE_CHANNEL = "notices"
        const val NOTICE_ID = 2

        /** A rule that only tells says so about one app no more often than this. */
        const val TELL_AGAIN_MS = 15 * 60_000L
        const val NOTICE_SHOWN_MS = 5 * 60_000L
    }
}
