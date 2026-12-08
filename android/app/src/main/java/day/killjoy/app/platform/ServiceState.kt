package day.killjoy.app.platform

/** What the platform services are doing, for the status screen. */
object ServiceState {
    @Volatile var accessibilityConnected = false
    @Volatile var foregroundServiceRunning = false
    @Volatile var nodeRunning = false
    @Volatile var foreground: String? = null
    @Volatile var foregroundSince = 0L

    /** The site the browser in front shows, if it is one Killjoy can read the address of. */
    @Volatile var site: String? = null

    /** Whether the address bar of the browser in front has been found since it came to the front. */
    @Volatile var addressRead = false

    /** The app showing in a floating mini viewer, if one is. */
    @Volatile var miniViewer: String? = null
    @Volatile var lastTamper: String? = null

    /** Live context sensor state (Model v4). */
    @Volatile var currentWifi: String? = null
    @Volatile var currentFocus: String? = null
    @Volatile var locationNeeded = false
    @Volatile var locationActive = false
    @Volatile var lastFixLat: Double? = null
    @Volatile var lastFixLon: Double? = null
    @Volatile var lastFixAccuracyM: Double? = null
    @Volatile var lastFixAt: Long = 0L
}
