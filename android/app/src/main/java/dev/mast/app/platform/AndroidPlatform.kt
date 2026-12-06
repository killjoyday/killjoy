package dev.mast.app.platform

import android.accessibilityservice.AccessibilityService
import android.app.ActivityManager
import android.app.admin.DevicePolicyManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import dev.mast.app.MastApp
import dev.mast.app.core.Action
import dev.mast.app.core.Capabilities
import dev.mast.app.core.Decision
import dev.mast.app.core.DeviceState
import dev.mast.app.core.Platform
import dev.mast.app.ui.BlockActivity

/** Android's side of the boundary: carries out what the core decides. */
class AndroidPlatform(private val context: Context) : Platform {
    private val main = Handler(Looper.getMainLooper())

    /** A block screen waiting for the home screen to come up, so going home doesn't cover it. */
    private var pendingBlockScreen: Runnable? = null

    @Volatile
    var deviceState: DeviceState = DeviceState.Normal
        private set

    /**
     * Never enforced on: Mast itself, the system UI, and home screens, which
     * are where enforcement sends people.
     */
    fun isExempt(app: String): Boolean =
        app == context.packageName || app == SYSTEM_UI || app in Apps.homePackages(context)

    /** Carries out [restriction] against [app], which has just come to the foreground. */
    fun enforce(app: String, restriction: Decision.Restricted) {
        val service = MastAccessibilityService.instance
        val applied = if (service != null) {
            goHomeThenShowBlockScreen(service, app, restriction)
            when (val action = restriction.action) {
                is Action.Block -> if (action.close && canCloseApps) main.postDelayed({ closeApp(app) }, CLOSE_DELAY_MS)
                is Action.LockOut -> if (action.screenOff) lockScreen()
            }
            true
        } else {
            // Without the accessibility service, device admin can still lock the screen.
            lockScreen()
        }
        MastApp.core.enforced(app, restriction, applied, System.currentTimeMillis())
    }

    override fun applyDeviceState(state: DeviceState) {
        deviceState = state
        if (state !is DeviceState.LockedOut) return // the block screen itself says when a lock has ended
        val restriction = Decision.Restricted(state.rule, Action.LockOut(state.allow, state.screenOff), state.until)
        main.post {
            val service = MastAccessibilityService.instance
            if (service != null) {
                goHomeThenShowBlockScreen(service, null, restriction)
            } else {
                showBlockScreen(context, null, restriction)
            }
            val applied = !state.screenOff || lockScreen()
            MastApp.core.enforced(null, restriction, applied && service != null, System.currentTimeMillis())
        }
    }

    override fun capabilities(): Capabilities {
        val accessibility = MastAccessibilityService.instance != null
        val observe = buildList {
            if (accessibility || Requirement.UsageAccess.isGranted(context)) add("foreground")
            if (accessibility) add("session")
            if (Requirement.NotificationAccess.isGranted(context)) add("notification")
        }
        val enforce = if (accessibility) listOf("block", "lock_out") else emptyList()
        return Capabilities("android", observe, enforce)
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

    /** Called when a home screen comes to the front. */
    fun homeShown() {
        pendingBlockScreen?.let {
            main.removeCallbacks(it)
            it.run()
        }
    }

    /**
     * Going home is asynchronous, so the block screen waits until the home
     * screen is in front (or a short timeout passes); otherwise home covers it.
     */
    private fun goHomeThenShowBlockScreen(
        service: MastAccessibilityService,
        app: String?,
        restriction: Decision.Restricted,
    ) {
        pendingBlockScreen?.let(main::removeCallbacks)
        val show = Runnable {
            pendingBlockScreen = null
            showBlockScreen(service, app, restriction)
        }
        pendingBlockScreen = show
        service.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME)
        main.postDelayed(show, HOME_TIMEOUT_MS)
    }

    private fun showBlockScreen(from: Context, app: String?, restriction: Decision.Restricted) {
        val intent = BlockActivity.intent(from, app, restriction).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        from.startActivity(intent)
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
    }
}
