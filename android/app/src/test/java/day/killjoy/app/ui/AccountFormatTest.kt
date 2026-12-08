package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.AccountStatusView
import uniffi.killjoy_ffi.DeviceCapabilitiesView
import uniffi.killjoy_ffi.DeviceStatus
import uniffi.killjoy_ffi.DeviceUsage

class AccountFormatTest {
    private val now = 1_796_644_800_000L

    private fun status(
        account: AccountStatusView? = null,
        outbox: ULong = 0uL,
        relayError: String? = null,
        removed: Boolean = false,
    ) = DeviceStatus(
        version = "0.1.0",
        modelVersion = 1u,
        deviceId = "c_aaaaaaaaaaaaaaaaaaaaaaaaaa",
        deviceName = "Pixel",
        personId = "p_aaaaaaaaaaaaaaaaaaaaaaaaaa",
        zone = "Etc/UTC",
        now = now,
        account = account,
        outbox = outbox,
        rejected = 0uL,
        dropped = 0uL,
        relayError = relayError,
        removed = removed,
    )

    @Test
    fun pairingCodesAreNormalisedAndChecked() {
        assertEquals("wxyz-2345", AccountWords.cleanPairingCode("  WXYZ-2345 "))
        assertEquals("bt4b-za7g-lk5j-4jxo", AccountWords.formatPairingCode("bt4bza7glk5j4jxo"))
        assertTrue(AccountWords.isCompletePairingCode("bt4b-za7g-lk5j-4jxo"))
        assertTrue(AccountWords.isCompletePairingCode("bt4bza7glk5j4jxo"))
        assertFalse(AccountWords.isCompletePairingCode("WXYZ-23"))
    }

    @Test
    fun relayHostExtractsHostnameCleanly() {
        assertEquals(
            "relay.killjoy.day",
            AccountWords.relayHost("https://relay.killjoy.day"),
        )
        assertEquals("not a url", AccountWords.relayHost("not a url"))
    }

    @Test
    fun lastSeenFormatsRelativeTimes() {
        assertEquals("Never", AccountWords.lastSeen(null, now))
        assertEquals("Just now", AccountWords.lastSeen(now - 20_000L, now))
        assertEquals("5 min ago", AccountWords.lastSeen(now - 5 * 60_000L, now))
        assertEquals("1 hour ago", AccountWords.lastSeen(now - 3_600_000L, now))
        assertEquals("3 hours ago", AccountWords.lastSeen(now - 3 * 3_600_000L, now))
    }

    @Test
    fun capabilitiesLineDescribesPlatformAndActionsInPlainWords() {
        assertEquals("Waiting for capabilities", AccountWords.capabilitiesLine(null))
        val android = DeviceCapabilitiesView(
            platform = "android",
            observe = listOf("foreground", "session"),
            enforce = listOf("block", "wait", "intent", "lock_out"),
        )
        assertEquals(
            "Android · enforces block, pause, ask why and lock",
            AccountWords.capabilitiesLine(android),
        )
        val observeOnly = DeviceCapabilitiesView(
            platform = "linux",
            observe = listOf("foreground"),
            enforce = emptyList(),
        )
        assertEquals("Linux · observes only", AccountWords.capabilitiesLine(observeOnly))
    }

    @Test
    fun syncStateCoversStandaloneConnectedPendingOfflineAndRemoved() {
        assertEquals("Local only" to SyncTone.Quiet, AccountWords.syncState(status(), now))

        val connected = AccountStatusView("a_1", "https://relay.example", connected = true, lastHeard = now)
        assertEquals("Connected" to SyncTone.Quiet, AccountWords.syncState(status(account = connected), now))
        assertEquals(
            "Syncing (2 pending)" to SyncTone.Active,
            AccountWords.syncState(status(account = connected, outbox = 2uL), now),
        )
        assertEquals(
            "Removed" to SyncTone.Alert,
            AccountWords.syncState(status(account = connected, removed = true), now),
        )

        val offline = AccountStatusView("a_1", "https://relay.example", connected = false, lastHeard = now - 120_000L)
        assertEquals(
            "Offline · last synced 2 min ago" to SyncTone.Warn,
            AccountWords.syncState(status(account = offline, relayError = "transport error"), now),
        )
    }

    @Test
    fun deviceBreakdownNamesThisPhoneAndOtherDevices() {
        val items = listOf(
            DeviceUsage("c_1", "Pixel", thisDevice = true, seconds = 120u),
            DeviceUsage("c_2", "laptop", thisDevice = false, seconds = 300u),
        )
        assertEquals("2 min on this phone, 5 min on laptop", AccountWords.deviceBreakdown(items))
    }

    @Test
    fun friendlyErrorsMapRelayAndNodeMessages() {
        assertTrue(AccountWords.friendlyError("signup token does not match").contains("signup token"))
        assertTrue(AccountWords.friendlyError("standalone blocks that haven't retired").contains("local rules"))
        // As the node words it when the relay's listing moves the root grant.
        val cutOff = "the relay's grant listing contradicts the cut-off 1796600811978 the admitting device handed over, " +
            "so this device didn't join: the earliest version 2 grant it lists was registered at 1796600811979"
        assertTrue(AccountWords.friendlyError(cutOff).startsWith("Didn't join; nothing changed."))
        assertTrue(AccountWords.friendlyError(cutOff).contains("new code"))
        assertEquals(
            "That code has already been used. Request a new one.",
            AccountWords.friendlyError("relay: relay error (Conflict, HTTP 409): the response has already been written"),
        )
        assertTrue(AccountWords.friendlyError("no device is waiting with that code").contains("waiting"))
        assertTrue(AccountWords.friendlyError("transport error: connection refused").contains("relay"))
        assertTrue(AccountWords.friendlyError("nobody has answered that invitation yet").contains("hasn't answered"))
        assertTrue(AccountWords.friendlyError("no invitation is waiting with that code").contains("No invitation"))
        assertTrue(
            AccountWords.friendlyError("the other device already answered pairing abcd; this device is joining")
                .contains("Too late to cancel"),
        )
        assertTrue(AccountWords.friendlyError("the new device cancelled this pairing").contains("cancelled"))
        assertTrue(AccountWords.friendlyError("this device has blocks that haven't retired").contains("local rules"))
        assertTrue(AccountWords.friendlyError("sign-in link timed out before the browser confirmed it").contains("10 minutes"))
        assertTrue(AccountWords.friendlyError("could not reach the accounts service (dns error)").contains("accounts.killjoy.day"))
        assertTrue(AccountWords.friendlyError("that sign-in already has a Killjoy account").contains("already has Killjoy"))
        assertEquals(
            "Turn on sign-in from Laptop instead.",
            AccountWords.friendlyAttachBlocked("this device is at grant chain depth 3 and cannot create a sign-in; attach from Laptop instead"),
        )
    }

    @Test
    fun cancellingSaysWhetherTheCodeWasClosed() {
        assertTrue(AccountWords.cancelledWords(true).contains("no longer valid"))
        assertTrue(AccountWords.cancelledWords(false).contains("Couldn't reach"))
    }
}
