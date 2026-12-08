package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.ClockStatusView

class ClockWordsTest {
    private fun clock(ahead: Long, corrected: Boolean = false, relay: String? = null) =
        ClockStatusView(aheadMs = ahead, corrected = corrected, measuredAt = null, timeRelay = relay)

    @Test
    fun aClockBehindWithNothingCorrectingItSaysSoAndAdvises() {
        val behind = clock(3 * 3_600_000L + 12 * 60_000L)
        assertEquals("3 hours 12 minutes behind phone clock; not synced.", ClockWords.compared(behind, hasAccount = false))
        assertTrue(ClockWords.needsAdvice(behind))
    }

    @Test
    fun aRelayKeepingTimeIsNamed() {
        val kept = clock(500, corrected = true, relay = "https://relay.example")
        assertEquals("Matches phone clock; synced with relay.example.", ClockWords.compared(kept, hasAccount = false))
        assertFalse(ClockWords.needsAdvice(kept))
        assertEquals("Matches phone clock; synced with account relay.", ClockWords.compared(clock(0, corrected = true), hasAccount = true))
    }

    @Test
    fun thePhonesNetworkTimeKeepingTimeIsNamed() {
        val kept = clock(-40_000, corrected = true)
        assertEquals(
            "40 seconds ahead of phone clock; synced with Android network time.",
            ClockWords.compared(kept, hasAccount = false),
        )
        assertTrue(ClockWords.keptByNetworkTime(kept, hasAccount = false))
        assertFalse(ClockWords.keptByNetworkTime(kept, hasAccount = true))
        assertFalse(ClockWords.keptByNetworkTime(clock(0, corrected = true, relay = "https://relay.example"), hasAccount = false))
        assertFalse(ClockWords.keptByNetworkTime(clock(0), hasAccount = false))
    }

    @Test
    fun aClockAheadIsDescribedButNeverAdvisedOn() {
        val ahead = clock(-5 * 60_000L)
        assertEquals("5 minutes ahead of phone clock; not synced.", ClockWords.compared(ahead, hasAccount = false))
        assertFalse(ClockWords.needsAdvice(ahead))
    }
}
