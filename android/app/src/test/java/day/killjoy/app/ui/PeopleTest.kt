package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.DeviceInfoView

class PeopleTest {
    private val me = "p_me"

    private fun client(id: String, person: String, kind: String = "device", valid: Boolean = true) = DeviceInfoView(
        id = id,
        kind = kind,
        name = id,
        personId = person,
        thisDevice = id == "phone",
        valid = valid,
        lastHeartbeat = null,
        capabilities = null,
        access = null,
        expiresAt = null,
    )

    @Test
    fun yourDevicesComeFirstAndOneOtherPersonIsAnotherPerson() {
        val clients = listOf(
            client("partner-phone", "p_partner"),
            client("phone", me),
            client("laptop", me),
            client("agent", "p_partner", kind = "agent"),
        )
        val groups = People.groups(me, clients)
        assertEquals(listOf("Your devices", "Another person's devices"), groups.map { it.heading })
        assertEquals(listOf("phone", "laptop"), groups[0].devices.map { it.id })
        assertTrue(groups[0].you)
        assertEquals(listOf("partner-phone"), groups[1].devices.map { it.id })
        assertEquals("Yours", People.owner(me, clients[1], clients))
        assertEquals("Another person's", People.owner(me, clients[3], clients))
    }

    @Test
    fun severalOtherPeopleAreNumberedInTheAccountsOrder() {
        val clients = listOf(
            client("phone", me),
            client("a", "p_a"),
            client("b", "p_b"),
            client("a2", "p_a"),
        )
        val groups = People.groups(me, clients)
        assertEquals(listOf("Your devices", "Person 2's devices", "Person 3's devices"), groups.map { it.heading })
        assertEquals(listOf("a", "a2"), groups[1].devices.map { it.id })
        assertEquals("Person 3's", People.owner(me, clients[2], clients))
    }

    @Test
    fun removedDevicesAndAppsDontMakeAPersonGroup() {
        val clients = listOf(
            client("phone", me),
            client("old", "p_gone", valid = false),
            client("app", "p_app_only", kind = "app"),
        )
        assertEquals(listOf("Your devices"), People.groups(me, clients).map { it.heading })
        // Still named, just not as anyone the list shows.
        assertEquals("Another person's", People.owner(me, clients[1], clients))
    }

    @Test
    fun aPersonInASentenceIsYouAnotherPersonOrNumbered() {
        val one = listOf(client("phone", me), client("p", "p_partner"))
        assertEquals("you", People.called(me, null, one))
        assertEquals("you", People.called(me, me, one))
        assertEquals("another person", People.called(me, "p_partner", one))
        assertEquals("a person no longer on the account", People.called(me, "p_unlisted", one))
        val two = one + client("q", "p_third")
        assertEquals("Person 2", People.called(me, "p_partner", two))
    }
}
