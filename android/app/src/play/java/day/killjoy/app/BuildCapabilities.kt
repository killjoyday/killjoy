package day.killjoy.app

/**
 * What this build flavour can ask Android for.
 *
 * The `play` build leaves out location, Wi-Fi SSID reading, device admin, and
 * the direct battery-optimisation exemption permission. Their manifest entries
 * are removed in `src/play/AndroidManifest.xml`.
 */
object BuildCapabilities {
    const val location: Boolean = false
    const val deviceAdmin: Boolean = false
    const val directBatteryExemption: Boolean = false
}
