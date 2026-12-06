package dev.mast.app

import android.app.Application
import dev.mast.app.core.Mast
import dev.mast.app.platform.Enforcer

/** Opens the core and holds the one enforcer for the process. */
class MastApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Mast.open(this)
        enforcer = Enforcer(this, Mast.device)
    }

    companion object {
        const val TAG = "Mast"

        lateinit var enforcer: Enforcer
            private set
    }
}
