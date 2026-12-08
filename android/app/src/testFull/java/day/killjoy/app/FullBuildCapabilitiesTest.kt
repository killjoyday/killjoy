package day.killjoy.app

import day.killjoy.app.platform.Requirement
import org.junit.Assert.assertTrue
import org.junit.Test

class FullBuildCapabilitiesTest {
    @Test
    fun fullBuildEnablesAllCapabilities() {
        assertTrue(BuildCapabilities.location)
        assertTrue(BuildCapabilities.deviceAdmin)
        assertTrue(BuildCapabilities.directBatteryExemption)
        assertTrue(Requirement.DeviceAdmin in Requirement.available)
    }
}
