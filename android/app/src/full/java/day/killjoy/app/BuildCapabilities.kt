package day.killjoy.app

/**
 * What this build flavour can ask Android for.
 *
 * The `full` build (direct install) keeps location, device admin, and the
 * direct battery-optimisation exemption prompt. The `play` build turns them
 * off and strips their manifest entries in `src/play/AndroidManifest.xml`.
 */
object BuildCapabilities {
    const val location: Boolean = true
    const val deviceAdmin: Boolean = true
    const val directBatteryExemption: Boolean = true
}
