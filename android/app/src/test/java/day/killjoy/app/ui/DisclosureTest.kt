package day.killjoy.app.ui

import day.killjoy.app.BuildCapabilities
import day.killjoy.app.platform.Requirement
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DisclosureTest {
    @Test
    fun accessibilityDisclosureCoversPolicyPoints() {
        val d = disclosureFor(Requirement.Accessibility)
        assertNotNull(d)
        val joined = d!!.paragraphs.joinToString(" ").lowercase()
        assertTrue("names accessibility service", "accessibility" in joined)
        assertTrue("explains browser address bar", "address bar" in joined)
        assertTrue("explains mini viewer", "mini viewer" in joined)
        assertTrue("explains what it does not read", "does not read" in joined)
        assertTrue("explains encryption / local storage", "encrypted" in joined)
    }

    @Test
    fun usageAndNotificationAccessHaveDisclosures() {
        assertNotNull(disclosureFor(Requirement.UsageAccess))
        assertNotNull(disclosureFor(Requirement.NotificationAccess))
        assertNull(disclosureFor(Requirement.Notifications))
        assertNull(disclosureFor(Requirement.Battery))
        assertNull(disclosureFor(Requirement.DeviceAdmin))
    }

    @Test
    fun availableRequirementsFollowBuildCapabilities() {
        assertEquals(BuildCapabilities.deviceAdmin, Requirement.DeviceAdmin in Requirement.available)
        assertTrue(Requirement.Accessibility in Requirement.available)
        assertTrue(Requirement.UsageAccess in Requirement.available)
        assertTrue(Requirement.NotificationAccess in Requirement.available)
        assertTrue(Requirement.Notifications in Requirement.available)
        assertTrue(Requirement.Battery in Requirement.available)
    }
}
