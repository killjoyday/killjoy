package dev.mast.app

import android.app.Application
import android.util.Log
import dev.mast.app.core.Core
import dev.mast.app.core.StandInCore
import dev.mast.app.platform.AndroidPlatform

/** Holds the one platform and the one core for the process. */
class MastApp : Application() {
    override fun onCreate() {
        super.onCreate()
        platform = AndroidPlatform(this)
        standIn = StandInCore(platform) { Log.i(TAG, it) }
    }

    companion object {
        const val TAG = "Mast"

        lateinit var platform: AndroidPlatform
            private set

        /** The stand-in core. Its rule-setting entry points are used by the rules screen. */
        lateinit var standIn: StandInCore
            private set

        /** The core as the platform sees it. Becomes the Rust node once it is wired in. */
        val core: Core get() = standIn
    }
}
