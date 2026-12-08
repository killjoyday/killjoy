package day.killjoy.app.platform

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BrowserSiteTrackerTest {
    private val chrome = "com.android.chrome"
    private val firefox = "org.mozilla.firefox"
    private val otherApp = "com.example.notes"

    private fun parse(bar: String): String? {
        val token = bar.trim().substringBefore(' ')
        if (token.isEmpty() || token.startsWith("about:") || token.startsWith("chrome:") || !token.contains('.')) {
            return null
        }
        return token.substringBefore('/').lowercase()
    }

    @Test
    fun returningToScrolledDownBrowserRestoresLastSite() {
        val tracker = BrowserSiteTracker(::parse)

        assertEquals("x.com", tracker.onForeground(chrome, isBrowser = true, Address.Showing("x.com/home")))
        assertTrue(tracker.addressRead)

        // Leave Chrome, then return with the address bar scrolled out of sight.
        assertNull(tracker.onForeground(otherApp, isBrowser = false, null))
        assertEquals("x.com", tracker.onForeground(chrome, isBrowser = true, Address.Hidden))
        assertFalse(tracker.addressRead)

        // Scrolling down further emits no duplicate change.
        assertNull(tracker.onAddressRead(chrome, Address.Hidden))

        // Scrolling back up reveals the same site: addressRead flips true without re-emitting.
        assertNull(tracker.onAddressRead(chrome, Address.Showing("x.com/explore")))
        assertTrue(tracker.addressRead)
        assertEquals("x.com", tracker.currentSite)

        // Navigating to a different site updates both current and remembered site.
        assertEquals(SiteUpdate("github.com"), tracker.onAddressRead(chrome, Address.Showing("github.com/killjoyday/killjoy")))
        assertEquals("github.com", tracker.currentSite)
    }

    @Test
    fun windowNotReadyAtForegroundRestoresOnFollowUpHiddenRead() {
        val tracker = BrowserSiteTracker(::parse)

        tracker.onForeground(chrome, isBrowser = true, Address.Showing("x.com/home"))
        tracker.onForeground(otherApp, isBrowser = false, null)

        // Window wasn't available yet when Chrome came to front.
        assertNull(tracker.onForeground(chrome, isBrowser = true, read = null))
        assertFalse(tracker.addressRead)

        // Follow-up check finds the window with a hidden address bar -> restores x.com.
        assertEquals(SiteUpdate("x.com"), tracker.onAddressRead(chrome, Address.Hidden))
        assertEquals("x.com", tracker.currentSite)
        assertFalse(tracker.addressRead)

        // Another hidden check does not emit again.
        assertNull(tracker.onAddressRead(chrome, Address.Hidden))
    }

    @Test
    fun windowNotReadyAtForegroundDoesNotFlashOldSiteWhenOpeningNewLink() {
        val tracker = BrowserSiteTracker(::parse)

        tracker.onForeground(chrome, isBrowser = true, Address.Showing("x.com/home"))
        tracker.onForeground(otherApp, isBrowser = false, null)

        // User tapped a github.com link from another app; window isn't ready at t=0.
        assertNull(tracker.onForeground(chrome, isBrowser = true, read = null))

        // Follow-up check reads github.com directly, never resurrecting x.com.
        assertEquals(SiteUpdate("github.com"), tracker.onAddressRead(chrome, Address.Showing("github.com")))
        assertTrue(tracker.addressRead)
        assertEquals("github.com", tracker.currentSite)
    }

    @Test
    fun newTabOrBlankPageClearsRememberedSite() {
        val tracker = BrowserSiteTracker(::parse)

        tracker.onForeground(chrome, isBrowser = true, Address.Showing("x.com/home"))
        assertEquals(SiteUpdate(null), tracker.onAddressRead(chrome, Address.Showing("Search or type URL")))
        assertNull(tracker.currentSite)

        // Tab switcher or returning to Chrome with hidden bar must not resurrect x.com.
        assertNull(tracker.onAddressRead(chrome, Address.Hidden))
        tracker.onForeground(otherApp, isBrowser = false, null)
        assertNull(tracker.onForeground(chrome, isBrowser = true, Address.Hidden))
    }

    @Test
    fun forgetClearsOnlyThatBrowserAfterLeavingBlockedSite() {
        val tracker = BrowserSiteTracker(::parse)

        tracker.onForeground(chrome, isBrowser = true, Address.Showing("x.com"))
        tracker.onForeground(firefox, isBrowser = true, Address.Showing("reddit.com"))

        tracker.forget(chrome)
        tracker.onSentHome()

        // Chrome was navigated away from x.com -> does not restore x.com on hidden bar.
        assertNull(tracker.onForeground(chrome, isBrowser = true, Address.Hidden))
        // Firefox was untouched -> still restores reddit.com.
        assertEquals("reddit.com", tracker.onForeground(firefox, isBrowser = true, Address.Hidden))
    }

    @Test
    fun sentHomeKeepsRememberedSiteForUnleftBrowser() {
        val tracker = BrowserSiteTracker(::parse)

        tracker.onForeground(chrome, isBrowser = true, Address.Showing("x.com/home"))
        tracker.onSentHome()

        assertNull(tracker.currentSite)
        assertFalse(tracker.addressRead)

        // Reopening Chrome while still scrolled down on x.com restores x.com.
        assertEquals("x.com", tracker.onForeground(chrome, isBrowser = true, Address.Hidden))
    }

    @Test
    fun returningWhileEditingPreservesRememberedSite() {
        val tracker = BrowserSiteTracker(::parse)

        tracker.onForeground(chrome, isBrowser = true, Address.Showing("x.com/home"))
        tracker.onForeground(otherApp, isBrowser = false, null)

        assertEquals("x.com", tracker.onForeground(chrome, isBrowser = true, Address.Editing))
        assertFalse(tracker.addressRead)
    }
}
