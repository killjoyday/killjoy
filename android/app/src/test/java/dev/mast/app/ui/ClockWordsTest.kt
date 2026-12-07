package dev.mast.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.mast_ffi.ClockStatusView

class ClockWordsTest {
    private fun clock(ahead: Long, corrected: Boolean = false, relay: String? = null) =
        ClockStatusView(aheadMs = ahead, corrected = corrected, measuredAt = null, timeRelay = relay)

    @Test
    fun aClockBehindWithNothingCorrectingItSaysSoAndAdvises() {
        val behind = clock(3 * 3_600_000L + 12 * 60_000L)
        assertEquals("3 hours 12 minutes behind this phone's clock; nothing corrects it.", ClockWords.compared(behind, hasAccount = false))
        assertTrue(ClockWords.needsAdvice(behind))
    }

    @Test
    fun aRelayKeepingTimeIsNamed() {
        val kept = clock(500, corrected = true, relay = "https://relay.example")
        assertEquals("Agrees with this phone's clock; kept right by asking relay.example the time.", ClockWords.compared(kept, hasAccount = false))
        assertFalse(ClockWords.needsAdvice(kept))
        assertEquals("Agrees with this phone's clock; the account's relay keeps it right.", ClockWords.compared(clock(0, corrected = true), hasAccount = true))
    }

    @Test
    fun thePhonesNetworkTimeKeepingTimeIsNamed() {
        val kept = clock(-40_000, corrected = true)
        assertEquals(
            "40 seconds ahead of this phone's clock; kept right by the time this phone gets from the network.",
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
        assertEquals("5 minutes ahead of this phone's clock; nothing corrects it.", ClockWords.compared(ahead, hasAccount = false))
        assertFalse(ClockWords.needsAdvice(ahead))
    }
}
