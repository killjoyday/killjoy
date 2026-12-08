package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class QrCodeTest {
    @Test
    fun encodesAccountsLinkUrlWithValidFinderAndTimingPatterns() {
        val url = "https://accounts.killjoy.day/link/aaaaaaaaaaaaaaaaaaaaaaaaaa"
        val m = QrCode.encode(url)
        // 58 bytes fits in Version 4-L (capacity 78 bytes, 33x33 modules).
        assertEquals(33, m.size)

        // Top-left finder pattern: 7x7 outer ring dark, 5x5 inner ring light, 3x3 center dark.
        for (i in 0..6) {
            assertTrue(m[i, 0])
            assertTrue(m[i, 6])
            assertTrue(m[0, i])
            assertTrue(m[6, i])
        }
        assertFalse(m[1, 1])
        assertTrue(m[3, 3])
        // Separator around top-left finder is light.
        for (i in 0..7) {
            assertFalse(m[7, i])
            assertFalse(m[i, 7])
        }
        // Timing pattern alternates dark/light along row 6 and col 6.
        for (i in 8 until m.size - 8) {
            assertEquals(i % 2 == 0, m[i, 6])
            assertEquals(i % 2 == 0, m[6, i])
        }
        // Always-dark module at (8, size - 8).
        assertTrue(m[8, m.size - 8])
    }
}
