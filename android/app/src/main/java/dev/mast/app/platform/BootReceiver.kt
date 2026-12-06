package dev.mast.app.platform

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Starts Mast's service after the device boots and after Mast is updated. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> MastService.start(context)
        }
    }
}
