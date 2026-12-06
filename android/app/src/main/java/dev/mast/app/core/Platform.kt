package dev.mast.app.core

/** What the core asks of the platform. Implemented by the Android platform code. */
interface Platform {
    /** Puts the whole device into [state], replacing the previous one. */
    fun applyDeviceState(state: DeviceState)

    /** What this device can observe and enforce right now. */
    fun capabilities(): Capabilities
}

sealed interface DeviceState {
    data object Normal : DeviceState

    /**
     * Nothing but [allow] (package names) may be used until [until]. With
     * [screenOff], the screen is also turned off when the state starts.
     */
    data class LockedOut(
        val rule: String,
        val allow: Set<String>,
        val until: Long?,
        val screenOff: Boolean,
    ) : DeviceState
}

/** Mirrors `core/capabilities` in mast-model: signal names and action names. */
data class Capabilities(val platform: String, val observe: List<String>, val enforce: List<String>)
