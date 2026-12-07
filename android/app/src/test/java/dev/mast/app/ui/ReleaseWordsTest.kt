package dev.mast.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.mast_ffi.MissingRulesView
import uniffi.mast_ffi.ReleaseView
import uniffi.mast_ffi.ReleasesView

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
        assertEquals("Old phone says it set rules that haven't reached this phone.", ReleaseWords.why(missing()))
        assertTrue(ReleaseWords.why(missing(pruned = true)).contains("asked the relay to delete rules"))
        assertEquals(
            "Rules from old phone reached this phone locked with a key it was never given, so it can't read them. It asks for the key again each time it syncs.",
            ReleaseWords.why(missing(unreadable = true)),
        )
        assertTrue(ReleaseWords.state(missing(), now).contains("seven days"))
        assertTrue(ReleaseWords.state(missing(releasedAt = now + week), now).startsWith("Its missing rules are given up "))
    }

    @Test
    fun aDeviceThatMadeTheAccountCantBeGivenUpFromHere() {
        assertEquals(
            "Everything stays blocked until they arrive. Old phone made this account, so this phone can't remove it or give up its missing rules.",
            ReleaseWords.state(missing(revoked = false, canGiveUp = false), now),
        )
        assertEquals(
            "That device made this account, so it can only be removed from another device that did.",
            AccountWords.friendlyError("relay: relay error (Forbidden, HTTP 403): only a root may revoke a root"),
        )
    }

    @Test
    fun theConfirmationSaysItTakesAWeekAndWhatIsLost() {
        val lines = ReleaseWords.confirm(missing(revoked = false))
        assertEquals("Old phone is removed from the account first.", lines.first())
        assertTrue(lines.any { it.contains("seven days") })
        assertTrue(lines.any { it.contains("lost for good") })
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
                .endsWith("It doesn't lift the block on this phone, so this phone has to give them up itself."),
        )
        assertTrue(ReleaseWords.pending(release(null), now).startsWith("Laptop asked to give up"))
        assertTrue(ReleaseWords.pending(release(null, mine = true), now).startsWith("This phone asked to give up"))
    }
}
