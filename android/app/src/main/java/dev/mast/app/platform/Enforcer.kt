package dev.mast.app.platform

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
import dev.mast.app.MastApp
import dev.mast.app.R
import dev.mast.app.ui.BlockActivity
import dev.mast.app.ui.MainActivity
import dev.mast.app.ui.duration
import uniffi.mast_ffi.ApplyOutcome
import uniffi.mast_ffi.DeviceInterface
import uniffi.mast_ffi.DraftAction
import uniffi.mast_ffi.Limit
import uniffi.mast_ffi.PlatformDirective
import uniffi.mast_ffi.PlatformDirectiveKind
import uniffi.mast_ffi.Restriction

/** What the block screen is asked to do about one app. */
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
 * Carries out the directives that `mast-node` sends through [AndroidPlatform],
 * and resolves what [BlockActivity] should display for a held app.
 */
class Enforcer(private val context: Context, private val device: DeviceInterface) {
    private val main = Handler(Looper.getMainLooper())
    private val lock = Any()

    /** Friction someone has been through: the rules it covered, and when the app left the front. */
    private class Pass(val rules: Set<String>, var leftAt: Long? = null)

    /** A whole-device lock currently held by the node. */
    private data class ActiveLock(val ruleId: String, val allow: Set<String>, val screenOff: Boolean)

    private val passes = mutableMapOf<String, Pass>()
    private var front: String? = null
    private var activeLock: ActiveLock? = null

    /** A block screen waiting for the home screen to come up, so going home doesn't cover it. */
    private var pendingBlockScreen: Runnable? = null
    private var pendingBlockApp: String? = null
    private var lastEnforcedApp: String? = null
    private var lastEnforcedAt: Long = 0L

    /** When each rule last told someone about each app, so it doesn't say so again at every open. */
    private val told = mutableMapOf<Pair<String, String>, Long>()

    /**
     * What Android can do here, by the action's name in the core. Everything
     * needs the accessibility service, which is how Mast knows what is in
     * front; telling also needs leave to post notifications.
     */
    val enforceable: List<String>
        get() = when {
            MastAccessibilityService.instance == null -> emptyList()
            NotificationManagerCompat.from(context).areNotificationsEnabled() -> listOf("block", "wait", "intent", "inform", "lock_out")
            else -> listOf("block", "wait", "intent", "lock_out")
        }

    /**
     * Never restricted: Mast itself, the system UI, the home screen (where
     * enforcement sends people) and the phone app, so calls always work.
     */
    fun isExempt(app: String): Boolean =
        app == context.packageName || app == SYSTEM_UI || app == dialer || app in Apps.homePackages(context)

    val dialer: String? by lazy { context.getSystemService(TelecomManager::class.java)?.defaultDialerPackage }

    /**
     * Applies one directive delivered by `mast-node` on the callback thread.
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
        if (action is DraftAction.Inform) return inform(ruleId, app, now)
        val service = MastAccessibilityService.instance
            ?: return ApplyOutcome.Unsupported("accessibility off")
        synchronized(lock) {
            if (action is DraftAction.Wait || action is DraftAction.Intent) {
                if (passes[app]?.rules?.contains(ruleId) == true) {
                    return ApplyOutcome.Enforced("friction pass")
                }
            }
            if (pendingBlockApp == app || (lastEnforcedApp == app && now - lastEnforcedAt < DEDUP_MS)) {
                return ApplyOutcome.Enforced(null)
            }
            lastEnforcedApp = app
            lastEnforcedAt = now
        }
        Log.i(MastApp.TAG, "enforcing $action on $app by $ruleId")
        main.post {
            goHomeThenShowBlockScreen(service, app)
            if (action is DraftAction.Block && action.close && canCloseApps) {
                main.postDelayed({ closeApp(app) }, CLOSE_DELAY_MS)
            }
        }
        return ApplyOutcome.Enforced(null)
    }

    /** Says that [ruleId] is in force for [app], and stops nothing. */
    private fun inform(ruleId: String, app: String, now: Long): ApplyOutcome {
        if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) {
            return ApplyOutcome.Unsupported("notifications off")
        }
        synchronized(lock) {
            val last = told[ruleId to app]
            if (last != null && now - last < TELL_AGAIN_MS) return ApplyOutcome.Enforced("already told")
            told[ruleId to app] = now
        }
        val rule = device.rules(now).firstOrNull { it.id == ruleId }
        val progress = rule?.progress
        val text = when (val limit = rule?.draft?.limit) {
            is Limit.Time -> progress?.let { "${duration(it.value.toLong())} used. You set ${duration(it.limit.toLong())}." }
            is Limit.Opens -> progress?.let { "Opened ${it.value.toInt()} times. You set ${limit.count}." }
            is Limit.Unlocks -> progress?.let { "This phone picked up ${it.value.toInt()} times. You set ${limit.count}." }
            null -> null
        } ?: "A rule you set says to tell you about this."
        notice(ruleId, app, text)
        return ApplyOutcome.Enforced(null)
    }

    /**
     * A rule closed [app]'s floating mini viewer. Unless the block screen has
     * just said so, a notice does: otherwise the viewer would vanish with
     * nothing to say why.
     */
    fun miniViewerClosed(ruleId: String, app: String, now: Long) {
        val shown = synchronized(lock) { lastEnforcedApp == app && now - lastEnforcedAt < JUST_BLOCKED_MS }
        if (shown || !NotificationManagerCompat.from(context).areNotificationsEnabled()) return
        notice(ruleId, app, "Closed. A rule you set blocks it now.")
    }

    /** Posts a notice about [app] that opens the rule behind it. */
    private fun notice(ruleId: String, app: String, text: String) {
        val manager = context.getSystemService(NotificationManager::class.java)
        // High importance, so it shows over the app it is about.
        manager.createNotificationChannel(NotificationChannel(NOTICE_CHANNEL, "Rule notices", NotificationManager.IMPORTANCE_HIGH))
        val open = PendingIntent.getActivity(
            context, ruleId.hashCode(), MainActivity.showRule(context, ruleId),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notice = Notification.Builder(context, NOTICE_CHANNEL)
            .setContentTitle(Apps.label(context, app))
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_stat_mast)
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
        synchronized(lock) {
            activeLock = ActiveLock(ruleId, kind.allow.toSet(), kind.screenOff)
            currentFront = front
        }
        val service = MastAccessibilityService.instance
        if (service == null) {
            if (kind.screenOff) {
                val dpm = context.getSystemService(DevicePolicyManager::class.java)
                if (dpm.isAdminActive(MastDeviceAdmin.component(context))) {
                    main.post { lockScreen() }
                    return ApplyOutcome.Enforced("screen off")
                }
            }
            return ApplyOutcome.Unsupported("accessibility off")
        }
        main.post {
            if (currentFront != null && !isExempt(currentFront) && currentFront !in kind.allow) {
                goHomeThenShowBlockScreen(service, currentFront)
            }
            if (kind.screenOff) {
                main.postDelayed({ lockScreen() }, SCREEN_OFF_DELAY_MS)
            }
        }
        return ApplyOutcome.Enforced(null)
    }

    /** [app] has come to the front. */
    fun foregroundChanged(app: String, now: Long) {
        val heldLock: ActiveLock?
        synchronized(lock) {
            front?.takeIf { it != app }?.let { passes[it]?.leftAt = now }
            front = app
            passes[app]?.let { pass ->
                val leftAt = pass.leftAt
                if (leftAt != null && now - leftAt > PASS_GRACE_MS) passes.remove(app) else pass.leftAt = null
            }
            heldLock = activeLock
        }
        if (app in Apps.homePackages(context)) {
            main.post {
                val pending = synchronized(lock) {
                    val run = pendingBlockScreen
                    pendingBlockScreen = null
                    pendingBlockApp = null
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
            val stop = stopFor(app, now)
            if (stop is Stop.Lock) {
                val service = MastAccessibilityService.instance ?: return
                goHomeThenShowBlockScreen(service, app)
            }
        }
    }

    /** Looks again at the lock state and app in front after a local rule change. */
    fun recheck(now: Long = System.currentTimeMillis()) {
        main.post { MastAccessibilityService.instance?.checkMiniViewer(again = true) }
        val app = synchronized(lock) { front } ?: return
        if (isExempt(app)) return
        val stop = stopFor(app, now) ?: return
        val service = MastAccessibilityService.instance ?: return
        main.post { goHomeThenShowBlockScreen(service, app) }
    }

    /** The person completed the wait or the question for [rules] on [app]. */
    fun passFriction(app: String, rules: Set<String>) {
        synchronized(lock) {
            passes[app] = Pass(rules)
        }
    }

    /** What stops [app] now, or null if it may be used. */
    fun stopFor(app: String, now: Long): Stop? {
        if (isExempt(app)) return null
        var lockStop: Stop.Lock? = null
        var block: Stop.Block? = null
        var seconds = 0
        var askWhy = false
        var frictionBy: Restriction? = null
        val frictionRules = mutableSetOf<String>()
        for (restriction in device.decide(app, now)) {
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
        val passed = synchronized(lock) { passes[app]?.rules?.containsAll(frictionRules) == true }
        if (passed) return null
        return Stop.Friction(friction, seconds, askWhy, frictionRules)
    }

    /**
     * Going home is asynchronous, so the block screen waits until the home
     * screen is in front (or a short timeout passes); otherwise home covers it.
     */
    private fun goHomeThenShowBlockScreen(service: MastAccessibilityService, app: String) {
        val show = Runnable {
            synchronized(lock) {
                pendingBlockScreen = null
                pendingBlockApp = null
            }
            service.startActivity(BlockActivity.intent(service, app).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
        synchronized(lock) {
            pendingBlockScreen?.let(main::removeCallbacks)
            pendingBlockScreen = show
            pendingBlockApp = app
            front = null
        }
        service.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME)
        // Posted, so it comes after whatever is still handling the app's arrival.
        main.post { service.sentHome(System.currentTimeMillis()) }
        main.postDelayed(show, HOME_TIMEOUT_MS)
    }

    /** Turns the screen off. Returns whether anything could. */
    fun lockScreen(): Boolean {
        val service = MastAccessibilityService.instance
        if (service?.performGlobalAction(AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN) == true) return true
        val dpm = context.getSystemService(DevicePolicyManager::class.java)
        if (!dpm.isAdminActive(MastDeviceAdmin.component(context))) return false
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
