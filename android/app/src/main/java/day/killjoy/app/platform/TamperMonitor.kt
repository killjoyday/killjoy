package day.killjoy.app.platform

import android.content.Context
import day.killjoy.app.core.Killjoy
import uniffi.killjoy_ffi.ReceiptOutcome

/**
 * Notices when a permission Killjoy had is taken away, and reports it to the
 * core. What was granted is kept on disk, so a permission turned off while
 * Killjoy wasn't running is noticed when it starts again.
 */
object TamperMonitor {
    private const val PREFS = "tamper"
    private const val GRANTED = "granted"

    @Synchronized
    fun check(context: Context) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val wasGranted = prefs.getStringSet(GRANTED, emptySet()).orEmpty()
        val granted = Requirement.available.filter { it.isGranted(context) }.map { it.name }.toSet()
        val now = System.currentTimeMillis()
        for (lost in wasGranted - granted) {
            val req = Requirement.available.firstOrNull { it.name == lost } ?: continue
            report("${req.title} was turned off", now)
        }
        if (granted != wasGranted) prefs.edit().putStringSet(GRANTED, granted).apply()
    }

    fun report(detail: String, at: Long) {
        ServiceState.lastTamper = detail
        Killjoy.device.receipt(ReceiptOutcome.TAMPER, null, null, null, detail, at)
    }
}
