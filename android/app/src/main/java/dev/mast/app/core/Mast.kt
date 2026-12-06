package dev.mast.app.core

import android.content.Context
import java.io.File
import java.time.ZoneId
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import uniffi.mast_ffi.Device
import uniffi.mast_ffi.modelVersion

/**
 * The Mast core for this device, through the bindings that
 * scripts/android-build-core.sh generates from crates/mast-ffi.
 *
 * Everything that isn't Android lives behind [device]: usage tracking, rule
 * evaluation, storage. The platform code tells it what it sees and asks it
 * what to enforce; the screens ask it what to show. Nothing in this package
 * touches Android UI.
 */
object Mast {
    lateinit var device: Device
        private set

    /** The rule model version the core understands. */
    val modelVersion: Int by lazy { modelVersion().toInt() }

    private val changes = MutableStateFlow(0)

    /** Goes up whenever rules change, so screens showing them read again. */
    val revision: StateFlow<Int> get() = changes

    fun open(context: Context) {
        val dir = File(context.filesDir, "mast")
        device = Device.open(dir.path, zone(), System.currentTimeMillis())
    }

    fun rulesChanged() {
        changes.value += 1
    }

    fun zoneChanged() = device.setZone(zone())

    private fun zone(): String = ZoneId.systemDefault().id
}
