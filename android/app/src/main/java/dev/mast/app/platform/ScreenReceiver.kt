package dev.mast.app.platform

import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import dev.mast.app.core.Mast

/**
 * Screen off, unlocks, and clock and zone changes. Android only delivers
 * these to receivers registered at run time, so [MastService] registers it.
 */
class ScreenReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val now = System.currentTimeMillis()
        when (intent.action) {
            Intent.ACTION_SCREEN_OFF -> Mast.device.locked(now)
            // With no keyguard, Android sends no USER_PRESENT: the screen coming on is the unlock.
            Intent.ACTION_SCREEN_ON ->
                if (!context.getSystemService(KeyguardManager::class.java).isKeyguardLocked) Mast.device.unlocked(now)
            Intent.ACTION_USER_PRESENT -> Mast.device.unlocked(now)
            Intent.ACTION_TIME_CHANGED -> TamperMonitor.report("The clock was set", now)
            Intent.ACTION_TIMEZONE_CHANGED -> Mast.zoneChanged()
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
    }
}
