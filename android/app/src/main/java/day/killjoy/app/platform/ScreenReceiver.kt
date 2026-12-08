package day.killjoy.app.platform

import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.PowerManager
import day.killjoy.app.core.Killjoy

/**
 * Screen off, unlocks, and clock and zone changes. Android only delivers
 * these to receivers registered at run time, so [KilljoyService] registers it.
 *
 * The core counts no time while it believes the phone locked, so an unlock
 * it never hears of would leave every limit uncounted until the next one.
 * Two things guard against that. The receiver must be registered as
 * exported: the lock screen sends USER_PRESENT, it is not part of the system
 * server, and a receiver that isn't exported hears only the system server and
 * its own app. (Every action here is one only the system may send, so nothing
 * else can reach it.) And [appInFront] checks the phone itself whenever an
 * app comes to the front.
 */
class ScreenReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val now = System.currentTimeMillis()
        when (intent.action) {
            Intent.ACTION_SCREEN_OFF -> locked(now)
            // With no lock screen, Android sends no USER_PRESENT: the screen coming on is the unlock.
            Intent.ACTION_SCREEN_ON -> if (inUse(context)) unlocked(now)
            Intent.ACTION_USER_PRESENT -> unlocked(now)
            Intent.ACTION_TIME_CHANGED -> TamperMonitor.report("The clock was set", now)
            Intent.ACTION_TIMEZONE_CHANGED -> Killjoy.zoneChanged()
        }
    }

    companion object {
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_USER_PRESENT)
            addAction(Intent.ACTION_TIME_CHANGED)
            addAction(Intent.ACTION_TIMEZONE_CHANGED)
        }

        /** Whether the core was last told the phone is locked. */
        @Volatile
        private var locked = false

        /** Tells the core where the phone stands when Killjoy starts, which may be with the screen off. */
        fun begin(context: Context, now: Long) {
            if (!inUse(context)) locked(now)
        }

        /**
         * An app has come to the front. If the core was told the phone is
         * locked and the screen is on with no lock screen up, it hasn't
         * heard of the unlock, or not yet: tell it now.
         */
        fun appInFront(context: Context, now: Long) {
            if (inUse(context)) unlocked(now)
        }

        private fun locked(now: Long) {
            locked = true
            Killjoy.device.locked(now)
        }

        /** Whichever of the broadcast and [appInFront] comes first says so; the other finds it said. */
        private fun unlocked(now: Long) {
            if (!locked) return
            locked = false
            Killjoy.device.unlocked(now)
        }

        private fun inUse(context: Context): Boolean =
            context.getSystemService(PowerManager::class.java).isInteractive &&
                !context.getSystemService(KeyguardManager::class.java).isKeyguardLocked
    }
}
