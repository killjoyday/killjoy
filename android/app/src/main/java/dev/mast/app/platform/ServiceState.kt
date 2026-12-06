package dev.mast.app.platform

/** What the platform services are doing, for the status screen. */
object ServiceState {
    @Volatile var accessibilityConnected = false
    @Volatile var foregroundServiceRunning = false
    @Volatile var nodeRunning = false
    @Volatile var foreground: String? = null
    @Volatile var foregroundSince = 0L
    @Volatile var lastTamper: String? = null
}
