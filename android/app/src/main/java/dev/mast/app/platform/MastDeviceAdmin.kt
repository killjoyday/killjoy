package dev.mast.app.platform

import android.app.admin.DeviceAdminReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent

/**
 * While active, Mast can't be uninstalled, and it can lock the screen when
 * the accessibility service can't.
 */
class MastDeviceAdmin : DeviceAdminReceiver() {
    override fun onDisableRequested(context: Context, intent: Intent): CharSequence =
        "Turning this off lets Mast be uninstalled. Mast records that it was turned off."

    override fun onDisabled(context: Context, intent: Intent) {
        TamperMonitor.check(context)
    }

    companion object {
        fun component(context: Context) = ComponentName(context, MastDeviceAdmin::class.java)
    }
}
