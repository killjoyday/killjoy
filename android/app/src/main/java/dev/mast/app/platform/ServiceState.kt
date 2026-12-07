package dev.mast.app.platform

/** What the platform services are doing, for the status screen. */
object ServiceState {
    @Volatile var accessibilityConnected = false
    @Volatile var foregroundServiceRunning = false
    @Volatile var nodeRunning = false
    @Volatile var foreground: String? = null
    @Volatile var foregroundSince = 0L

    /** The app showing in a floating mini viewer, if one is. */
    @Volatile var miniViewer: String? = null
    @Volatile var lastTamper: String? = null
}
