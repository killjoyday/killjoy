package day.killjoy.app.platform

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Starts Killjoy's service after the device boots and after Killjoy is updated. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> KilljoyService.start(context)
        }
    }
}
