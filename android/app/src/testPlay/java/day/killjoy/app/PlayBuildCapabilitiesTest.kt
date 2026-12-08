package day.killjoy.app

import day.killjoy.app.platform.Requirement
import org.junit.Assert.assertFalse
import org.junit.Test

class PlayBuildCapabilitiesTest {
    @Test
    fun playBuildDisablesRestrictedCapabilities() {
        assertFalse(BuildCapabilities.location)
        assertFalse(BuildCapabilities.deviceAdmin)
        assertFalse(BuildCapabilities.directBatteryExemption)
        assertFalse(Requirement.DeviceAdmin in Requirement.available)
    }
}
