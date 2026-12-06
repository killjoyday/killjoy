package dev.mast.app.platform

import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import dev.mast.app.MastApp
import dev.mast.app.core.SessionCause
import dev.mast.app.core.SessionKind

/**
 * Screen on and off, unlocks (which start sessions) and clock changes.
 * Android only delivers these to receivers registered at run time, so
 * [MastService] registers it.
 */
class ScreenReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val now = System.currentTimeMillis()
        val core = MastApp.core
        when (intent.action) {
            Intent.ACTION_SCREEN_ON -> {
                core.screenOn(now)
                // With no keyguard, Android sends no USER_PRESENT: the screen coming on is the unlock.
                if (!context.getSystemService(KeyguardManager::class.java).isKeyguardLocked) unlocked(now)
            }
            Intent.ACTION_SCREEN_OFF -> core.screenOff(now)
            Intent.ACTION_USER_PRESENT -> unlocked(now)
            Intent.ACTION_TIME_CHANGED -> TamperMonitor.report("The clock was set", now)
        }
    }

    private fun unlocked(at: Long) =
        MastApp.core.sessionStarted(SessionKind.Unlock, null, SessionCause.Unknown, at)

    companion object {
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_USER_PRESENT)
            addAction(Intent.ACTION_TIME_CHANGED)
        }
    }
}
