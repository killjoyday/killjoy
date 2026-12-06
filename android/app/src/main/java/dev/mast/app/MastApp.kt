package dev.mast.app

import android.app.Application
import dev.mast.app.core.Mast
import dev.mast.app.platform.AndroidPlatform
import dev.mast.app.platform.Enforcer

/** Opens the core node and holds the one enforcer for the process. */
class MastApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Mast.open(this, AndroidPlatform(this))
        enforcer = Enforcer(this, Mast.device)
    }

    companion object {
        const val TAG = "Mast"

        lateinit var enforcer: Enforcer
            private set

        val hasEnforcer: Boolean
            get() = ::enforcer.isInitialized
    }
}
