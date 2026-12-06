package dev.mast.app.platform

import android.accessibilityservice.AccessibilityService
import android.app.ActivityManager
import android.app.admin.DevicePolicyManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.telecom.TelecomManager
import android.util.Log
import dev.mast.app.MastApp
import dev.mast.app.ui.BlockActivity
import uniffi.mast_ffi.DeviceInterface
import uniffi.mast_ffi.DraftAction
import uniffi.mast_ffi.ReceiptOutcome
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
 * Carries out what the core decides. The core says which rules restrict an
 * app and what each wants done; this picks, per rule, the first action
 * Android can enforce, and applies the strictest.
 */
class Enforcer(private val context: Context, private val device: DeviceInterface) {
    private val main = Handler(Looper.getMainLooper())

    /** Friction someone has been through: the rules it covered, and when the app left the front. */
    private class Pass(val rules: Set<String>, var leftAt: Long? = null)

    private val passes = mutableMapOf<String, Pass>()
    private var front: String? = null
    private var lockRule: String? = null

    /** A block screen waiting for the home screen to come up, so going home doesn't cover it. */
    private var pendingBlockScreen: Runnable? = null

    /** What Android can do here, by the action's name in the core. */
    val enforceable: List<String>
        get() = if (MastAccessibilityService.instance != null) listOf("block", "wait", "intent", "lock_out") else emptyList()

    /**
     * Never restricted: Mast itself, the system UI, the home screen (where
     * enforcement sends people) and the phone app, so calls always work.
     */
    fun isExempt(app: String): Boolean =
        app == context.packageName || app == SYSTEM_UI || app == dialer || app in Apps.homePackages(context)

    val dialer: String? by lazy { context.getSystemService(TelecomManager::class.java)?.defaultDialerPackage }

    /** [app] has come to the front. */
    fun foregroundChanged(app: String, now: Long) {
        front?.takeIf { it != app }?.let { passes[it]?.leftAt = now }
        front = app
        if (app in Apps.homePackages(context)) {
            pendingBlockScreen?.let {
                main.removeCallbacks(it)
                it.run()
            }
        }
        check(app, now)
    }

    /** Time has passed or a rule changed: look again at the lock state and the app in front. */
    fun recheck(now: Long = System.currentTimeMillis()) {
        val lock = device.lockOut(now)
        val began = lock != null && lock.ruleId != lockRule
        lockRule = lock?.ruleId
        val app = front
        if (lock != null && began) {
            val action = lock.actions.firstOrNull() as? DraftAction.LockOut
            device.receipt(ReceiptOutcome.ENFORCED, lock.ruleId, "lock_out", null, null, now)
            if (app != null && !isExempt(app)) check(app, now)
            if (action?.screenOff == true) main.postDelayed({ lockScreen() }, SCREEN_OFF_DELAY_MS)
            return
        }
        if (app != null) check(app, now)
    }

    /** The person completed the wait or the question for [rules] on [app]. */
    fun passFriction(app: String, rules: Set<String>) {
        passes[app] = Pass(rules)
    }

    /** What stops [app] now, or null if it may be used. */
    fun stopFor(app: String, now: Long): Stop? {
        if (isExempt(app)) return null
        var lock: Stop.Lock? = null
        var block: Stop.Block? = null
        var seconds = 0
        var askWhy = false
        var frictionBy: Restriction? = null
        val frictionRules = mutableSetOf<String>()
        for (restriction in device.decide(app, now)) {
            when (val action = restriction.actions.firstOrNull { it !is DraftAction.Other }) {
                null -> device.receipt(ReceiptOutcome.UNENFORCED, restriction.ruleId, null, app, null, now)
                is DraftAction.LockOut -> if (app !in action.allow) lock = lock ?: Stop.Lock(restriction, action)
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
                is DraftAction.Other -> Unit
            }
        }
        lock?.let { return it }
        block?.let { return it }
        val friction = frictionBy ?: return null
        if (passes[app]?.rules?.containsAll(frictionRules) == true) return null
        return Stop.Friction(friction, seconds, askWhy, frictionRules)
    }

    private fun check(app: String, now: Long) {
        passes[app]?.let { pass ->
            val leftAt = pass.leftAt
            if (leftAt != null && now - leftAt > PASS_GRACE_MS) passes.remove(app) else pass.leftAt = null
        }
        val stop = stopFor(app, now) ?: return
        Log.i(MastApp.TAG, "stopping $app: ${stop::class.simpleName} by ${stop.restriction.ruleId}")
        val service = MastAccessibilityService.instance
        if (service == null) {
            // Without the accessibility service nothing can be put in front of the app.
            device.receipt(ReceiptOutcome.UNENFORCED, stop.restriction.ruleId, null, app, "accessibility off", now)
            return
        }
        device.receipt(ReceiptOutcome.ATTEMPT, stop.restriction.ruleId, actionName(stop), app, null, now)
        goHomeThenShowBlockScreen(service, app, stop)
        if (stop is Stop.Block && stop.close && canCloseApps) main.postDelayed({ closeApp(app) }, CLOSE_DELAY_MS)
    }

    private fun actionName(stop: Stop) = when (stop) {
        is Stop.Lock -> "lock_out"
        is Stop.Block -> "block"
        is Stop.Friction -> if (stop.askWhy) "intent" else "wait"
    }

    /**
     * Going home is asynchronous, so the block screen waits until the home
     * screen is in front (or a short timeout passes); otherwise home covers it.
     */
    private fun goHomeThenShowBlockScreen(service: MastAccessibilityService, app: String, stop: Stop) {
        pendingBlockScreen?.let(main::removeCallbacks)
        val show = Runnable {
            pendingBlockScreen = null
            service.startActivity(BlockActivity.intent(service, app, stop).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
        pendingBlockScreen = show
        service.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME)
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

        /** A friction pass survives leaving the app for this long, such as for a share sheet. */
        const val PASS_GRACE_MS = 20_000L
    }
}
