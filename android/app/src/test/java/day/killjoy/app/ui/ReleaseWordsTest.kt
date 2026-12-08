package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.MissingRulesView
import uniffi.killjoy_ffi.ReleaseView
import uniffi.killjoy_ffi.ReleasesView

class ReleaseWordsTest {
    private val now = 1_796_644_800_000L
    private val week = 7L * 24 * 60 * 60 * 1000

    private fun missing(revoked: Boolean = true, pruned: Boolean = false, unreadable: Boolean = false, releasedAt: Long? = null, canGiveUp: Boolean = true) = MissingRulesView(
        deviceId = "c_bbbbbbbbbbbbbbbbbbbbbbbbbb",
        ruleId = "r_bbbbbbbbbbbbbbbbbbbbbbbbbb",
        name = "old phone",
        revoked = revoked,
        pruned = pruned,
        unreadable = unreadable,
        blocking = releasedAt == null || releasedAt > now,
        releasedAt = releasedAt,
        canGiveUp = canGiveUp,
    )

    private fun release(at: Long?, cancelled: Boolean = false, countsHere: Boolean = true, mine: Boolean = false) = ReleaseView(
        eventId = "01JREL0000000000000000000A",
        deviceId = "c_bbbbbbbbbbbbbbbbbbbbbbbbbb",
        deviceName = "old phone",
        byName = "Laptop",
        at = at,
        countsHere = countsHere,
        cancelled = cancelled,
        canCancel = !cancelled,
        byThisDevice = mine,
    )

    @Test
    fun sayWhyEverythingIsBlocked() {
        assertEquals("Old phone reported rules that haven't synced to this phone yet.", ReleaseWords.why(missing()))
        assertTrue(ReleaseWords.why(missing(pruned = true)).contains("asked the relay to delete rules"))
        assertEquals(
            "Rules from old phone arrived encrypted with a key this phone doesn't have. Killjoy requests the key again each time it syncs.",
            ReleaseWords.why(missing(unreadable = true)),
        )
        assertTrue(ReleaseWords.state(missing(), now).contains("7-day wait"))
        assertTrue(ReleaseWords.state(missing(releasedAt = now + week), now).startsWith("Missing rules will be abandoned "))
    }

    @Test
    fun aDeviceThatMadeTheAccountCantBeGivenUpFromHere() {
        assertEquals(
            "Everything stays blocked until the rules arrive. Old phone created this account, so it can't be removed from this phone.",
            ReleaseWords.state(missing(revoked = false, canGiveUp = false), now),
        )
        assertEquals(
            "This device created the account and can only be removed from another root device.",
            AccountWords.friendlyError("relay: relay error (Forbidden, HTTP 403): only a root may revoke a root"),
        )
    }

    @Test
    fun theConfirmationSaysItTakesAWeekAndWhatIsLost() {
        val lines = ReleaseWords.confirm(missing(revoked = false))
        assertEquals("Old phone will be removed from the account.", lines.first())
        assertTrue(lines.any { it.contains("7 days") })
        assertTrue(lines.any { it.contains("permanently skipped") })
        assertEquals(2, ReleaseWords.confirm(missing()).size)
    }

    @Test
    fun onlyReleasesStillWaitingAreListed() {
        val all = ReleasesView(
            missing = listOf(missing()),
            releases = listOf(release(now + week), release(now - 1), release(now + week, cancelled = true), release(null)),
        )
        assertEquals(2, ReleaseWords.waiting(all, now).size)
        assertTrue(
            ReleaseWords.pending(release(null, countsHere = false), now)
                .endsWith("Doesn't lift the block on this phone—you must request it from here as well."),
        )
        assertTrue(ReleaseWords.pending(release(null), now).startsWith("Laptop requested abandoning"))
        assertTrue(ReleaseWords.pending(release(null, mine = true), now).startsWith("This phone requested abandoning"))
    }
}
