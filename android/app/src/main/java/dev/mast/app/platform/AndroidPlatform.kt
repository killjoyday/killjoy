package dev.mast.app.platform

import android.content.Context
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import uniffi.mast_ffi.ApplyOutcome
import uniffi.mast_ffi.PlatformCallback
import uniffi.mast_ffi.PlatformCapabilities
import uniffi.mast_ffi.PlatformDirective

/**
 * Connects `mast-node`'s platform traits to Android through the UniFFI
 * callback interface. Runs on the dedicated Rust callback thread, never on
 * the main thread or a Tokio worker.
 */
class AndroidPlatform(private val context: Context) : PlatformCallback {
    override fun capabilities(): PlatformCapabilities {
        val accessibility = ServiceState.accessibilityConnected
        return PlatformCapabilities(
            platform = "android",
            observe = if (accessibility) {
                listOf("foreground", "session", "notification")
            } else {
                listOf("session", "notification")
            },
            enforce = if (accessibility) {
                listOf("block", "wait", "intent", "lock_out")
            } else {
                emptyList()
            },
        )
    }

    override fun startObserving() {
        ServiceState.nodeRunning = true
    }

    override fun stopObserving() {
        ServiceState.nodeRunning = false
    }

    override fun apply(directive: PlatformDirective): ApplyOutcome {
        if (!MastApp.hasEnforcer) {
            return ApplyOutcome.Unsupported("enforcer not ready")
        }
        return MastApp.enforcer.applyDirective(directive)
    }

    override fun onRulesChanged() {
        Mast.rulesChanged()
        ProposalNotifier.check(context)
    }
}
