package day.killjoy.app.platform

import android.content.Context
import android.os.Build
import android.os.SystemClock
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import uniffi.killjoy_ffi.ApplyOutcome
import uniffi.killjoy_ffi.PlatformCallback
import uniffi.killjoy_ffi.PlatformCapabilities
import uniffi.killjoy_ffi.PlatformDirective
import java.time.DateTimeException

/**
 * Connects `killjoy-node`'s platform traits to Android through the UniFFI
 * callback interface. Everything but [capabilities] and [networkTime] runs
 * on the dedicated Rust callback thread; those two are asked from the
 * core's own threads and must answer without calling back into it.
 */
class AndroidPlatform(private val context: Context) : PlatformCallback {
    override fun capabilities(): PlatformCapabilities {
        val accessibility = ServiceState.accessibilityConnected
        val observe = buildList {
            if (accessibility) add("foreground")
            add("session")
            add("notification")
            add("context")
            if (ContextObserver.hasLocationPermission(context)) add("location")
        }
        return PlatformCapabilities(
            platform = "android",
            observe = observe,
            enforce = if (accessibility && KilljoyApp.hasEnforcer) KilljoyApp.enforcer.enforceable else emptyList(),
        )
    }

    override fun startObserving() {
        ServiceState.nodeRunning = true
    }

    override fun stopObserving() {
        ServiceState.nodeRunning = false
    }

    override fun apply(directive: PlatformDirective): ApplyOutcome {
        if (!KilljoyApp.hasEnforcer) {
            return ApplyOutcome.Unsupported("enforcer not ready")
        }
        return KilljoyApp.enforcer.applyDirective(directive)
    }

    override fun onRulesChanged() {
        Killjoy.rulesChanged()
        ContextObserver.onRulesChanged()
        ProposalNotifier.check(context)
        // A limit reached while its app plays in a mini viewer: the core
        // sends directives only for the app in front.
        KilljoyAccessibilityService.instance?.let { service ->
            service.mainExecutor.execute { service.checkMiniViewer(again = true) }
        }
    }

    /**
     * The time Android has itself fetched from the network, which setting
     * the phone's clock doesn't change. With no account the core measures
     * it to make up the time the phone was off, under the same limits as a
     * relay's time (`docs/node.md`, "Time"). Nothing is sent: Android has
     * already fetched it. Null before Android 13, and until the phone has
     * been online since it started.
     */
    override fun networkTime(): Long? {
        if (!HAS_NETWORK_TIME) return null
        return try {
            SystemClock.currentNetworkTimeClock().millis()
        } catch (_: DateTimeException) {
            null
        }
    }

    companion object {
        /** Whether this version of Android keeps a network time an app can read (13 and later). */
        val HAS_NETWORK_TIME = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
    }
}
