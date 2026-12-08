package day.killjoy.app

import android.app.Application
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.AndroidPlatform
import day.killjoy.app.platform.Enforcer

/** Opens the core node and holds the one enforcer for the process. */
class KilljoyApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Killjoy.open(this, AndroidPlatform(this))
        enforcer = Enforcer(this, Killjoy.device)
    }

    companion object {
        const val TAG = "Killjoy"

        lateinit var enforcer: Enforcer
            private set

        val hasEnforcer: Boolean
            get() = ::enforcer.isInitialized
    }
}
