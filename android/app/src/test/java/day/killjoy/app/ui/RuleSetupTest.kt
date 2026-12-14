package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.DeviceException

class RuleSetupTest {
    @Test fun failedAllowListCanBeRetriedOrCleared() {
        val apps = listOf("org.example.maps")
        val failure = saveAllowedApps(apps) { throw DeviceException.Storage("write failed") }
        assertTrue(failure.orEmpty().contains("Try again"))
        assertNull(saveAllowedApps(apps) {
            assertTrue(it.allow)
            assertEquals(apps, it.apps)
        })
        assertNull(saveAllowedApps(emptyList()) { error("No rule for an empty selection") })
    }

    @Test fun visitingPlacesKeepsTheDraftButStartingAgainDoesNot() {
        val editor = Route.Editor("Daily limit", blankDraft())
        val nav = Nav(editor)
        editor.currentDraft.value = blankDraft().copy(name = "Evenings")
        nav.go(Route.Places)
        nav.back()
        assertEquals("Evenings", (nav.top as Route.Editor).currentDraft.value.name)
        assertEquals("", Route.Editor("Daily limit", blankDraft()).currentDraft.value.name)
    }

    @Test fun missingConditionsExplainTheEffectOnEachKindOfRule() {
        assertTrue(unknownCondition(true).contains("won’t apply"))
        assertTrue(unknownCondition(false).contains("as met"))
        assertFalse(unknownCondition(false).contains("fails closed"))
    }
}
