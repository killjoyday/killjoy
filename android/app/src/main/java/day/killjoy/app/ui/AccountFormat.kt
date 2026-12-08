package day.killjoy.app.ui

import java.net.URI
import uniffi.killjoy_ffi.DeviceCapabilitiesView
import uniffi.killjoy_ffi.DeviceStatus
import uniffi.killjoy_ffi.DeviceUsage

/** Plain-language helpers for account, sync, pairing and multi-device views. */
object AccountWords {
    /** Normalises a pairing code as the person types it: trimmed, stripped of spaces. */
    fun cleanPairingCode(raw: String): String =
        raw.trim().lowercase().replace(" ", "")

    /** Formats a 16-character pairing code in groups of four for reading. */
    fun formatPairingCode(code: String): String {
        val raw = code.filterNot { it.isWhitespace() || it == '-' }
        return if (raw.length > 4) raw.chunked(4).joinToString("-") else raw
    }

    /** Whether a typed pairing code looks complete enough to submit. */
    fun isCompletePairingCode(raw: String): Boolean {
        val letters = cleanPairingCode(raw).replace("-", "")
        return letters.length >= 8
    }

    /** What cancelling a waiting pairing did, for the line shown after it. */
    fun cancelledWords(withdrawn: Boolean): String = if (withdrawn) {
        "Cancelled, so the code is no longer valid."
    } else {
        "Cancelled locally. Couldn't reach the relay to close the code, so this phone won't accept responses to it."
    }

    /** Hostname of a relay URL for compact display, or the raw string if unparseable. */
    fun relayHost(url: String): String = try {
        URI(url).host?.takeIf { it.isNotBlank() } ?: url
    } catch (_: Exception) {
        url
    }

    /** Relative "last seen" wording: "just now", "4 min ago", "2 hours ago", or date. */
    fun lastSeen(at: Long?, now: Long): String {
        if (at == null) return "Never"
        val ago = (now - at).coerceAtLeast(0L)
        return when {
            ago < 60_000L -> "Just now"
            ago < 3_600_000L -> "${ago / 60_000L} min ago"
            ago < 24 * 3_600_000L -> {
                val hours = ago / 3_600_000L
                if (hours == 1L) "1 hour ago" else "$hours hours ago"
            }
            else -> dayAndDate(at, now)
        }
    }

    /** Human-readable platform name. */
    fun platformName(platform: String): String = when (platform.lowercase()) {
        "android" -> "Android"
        "linux" -> "Linux"
        "macos" -> "macOS"
        "windows" -> "Windows"
        "ios" -> "iOS"
        else -> platform.replaceFirstChar(Char::uppercase)
    }

    /** Plain names for enforcement capabilities. */
    fun actionWords(actions: List<String>): String = actions.map { action ->
        when (action) {
            "block" -> "block"
            "wait" -> "pause"
            "intent" -> "ask why"
            "lock_out" -> "lock"
            "inform" -> "notice"
            "grayscale" -> "grayscale"
            "hold_notifications" -> "hold notifications"
            "hide_section" -> "hide sections"
            "slow_network" -> "slow network"
            else -> action.replace('_', ' ')
        }
    }.let { joined(it, limit = 6) }

    /** Plain names for observation signals. */
    fun observeWords(signals: List<String>): String = signals.map { signal ->
        when (signal) {
            "foreground" -> "active apps"
            "session" -> "unlocks"
            "notification" -> "notifications"
            "idle" -> "idle time"
            "section" -> "sections"
            "items" -> "items"
            else -> signal.replace('_', ' ')
        }
    }.let { joined(it, limit = 6) }

    /** One-line capability summary for a row in the device list. */
    fun capabilitiesLine(caps: DeviceCapabilitiesView?): String {
        if (caps == null) return "Waiting for capabilities"
        val plat = platformName(caps.platform)
        val enforces = if (caps.enforce.isEmpty()) "observes only" else "enforces ${actionWords(caps.enforce)}"
        return "$plat · $enforces"
    }

    /** Concise sync state for Settings and Devices. */
    fun syncState(status: DeviceStatus, now: Long): Pair<String, SyncTone> {
        val account = status.account ?: return "Local only" to SyncTone.Quiet
        if (status.removed) return "Removed" to SyncTone.Alert
        if (account.connected) {
            return when {
                status.outbox > 0uL -> "Syncing (${status.outbox} pending)" to SyncTone.Active
                else -> "Connected" to SyncTone.Quiet
            }
        }
        val heard = account.lastHeard?.let { " · last synced ${lastSeen(it, now).lowercase()}" }.orEmpty()
        return if (status.relayError != null) {
            "Offline$heard" to SyncTone.Warn
        } else {
            "Connecting$heard" to SyncTone.Quiet
        }
    }

    /** Formats a per-device breakdown: "1 min on this phone, 2 min on laptop". */
    fun deviceBreakdown(items: List<DeviceUsage>): String = items.joinToString(", ") { item ->
        val place = if (item.thisDevice) "this phone" else item.deviceName
        "${duration(item.seconds.toLong())} on $place"
    }

    /** Plain explanation when this phone cannot turn on sign-in for its account. */
    fun friendlyAttachBlocked(raw: String?): String {
        if (raw.isNullOrBlank()) return "This phone can't turn on sign-in right now."
        val match = Regex("attach from (.+?) instead", RegexOption.IGNORE_CASE).find(raw)
        if (match != null) {
            return "Turn on sign-in from ${match.groupValues[1]} instead."
        }
        if (raw.contains("grant chain depth", ignoreCase = true)) {
            return "Turn on sign-in from the first device you set up instead."
        }
        return friendlyError(raw)
    }

    /** Plain explanation of a relay or node error message for UI display. */
    fun friendlyError(raw: String?): String {
        if (raw.isNullOrBlank()) return "Something went wrong."
        return when {
            raw.contains("signup token", ignoreCase = true) ->
                "The signup token wasn't accepted."
            raw.contains("standalone blocks", ignoreCase = true) ||
                raw.contains("blocks that haven't retired", ignoreCase = true) ->
                "Remove active local rules before signing in."
            raw.contains("sign-in link is already waiting", ignoreCase = true) ->
                "Sign-in is already in progress. Cancel or finish it before starting again."
            raw.contains("sign-in link timed out", ignoreCase = true) ||
                raw.contains("sign-in timed out", ignoreCase = true) ->
                "Sign-in timed out after 10 minutes. Start again to continue."
            raw.contains("return code expired", ignoreCase = true) ||
                raw.contains("link expired or was not found", ignoreCase = true) ->
                "Sign-in expired. Start again to continue."
            raw.contains("could not open the answer", ignoreCase = true) ->
                "Couldn't verify the response from accounts.killjoy.day. Start again to try once more."
            raw.contains("already has a Killjoy account", ignoreCase = true) ->
                "That account already has Killjoy set up. Sign out of it first or use a different one."
            raw.contains("did not include a signup ticket", ignoreCase = true) ->
                "Couldn't create a new account. Choose Sign in if you already have one."
            raw.contains("too many requests to the accounts service", ignoreCase = true) ->
                "Too many requests to accounts.killjoy.day. Try again in a moment."
            raw.contains("could not reach the accounts service", ignoreCase = true) ->
                "Couldn't reach accounts.killjoy.day. Check your internet connection and try again."
            raw.contains("no device is waiting", ignoreCase = true) ->
                "No device is waiting with that code. Check the code or request a new one."
            raw.contains("not a pairing code", ignoreCase = true) ->
                "Invalid pairing code."
            raw.contains("already has an account", ignoreCase = true) ->
                "This phone is already linked to an account."
            raw.contains("no invitation is waiting", ignoreCase = true) ->
                "No invitation found for that code. Check the code and relay address, or request a new one."
            raw.contains("nobody has answered that invitation", ignoreCase = true) ->
                "Their device hasn't answered yet. Try again once they enter the code."
            raw.contains("not an invitation code", ignoreCase = true) ->
                "Invalid invitation code."
            raw.contains("invitation was withdrawn", ignoreCase = true) ->
                "Invitation was withdrawn. Ask for a new code."
            raw.contains("already been admitted", ignoreCase = true) ->
                "Already admitted—nothing to withdraw."
            raw.contains("new device cancelled", ignoreCase = true) ->
                "The other device cancelled pairing. Request a new code."
            // The relay's pairing mailbox refuses a second answer to the
            // same code, which is what retrying a used code looks like.
            raw.contains("already been answered", ignoreCase = true) ||
                raw.contains("has already been written", ignoreCase = true) ->
                "That code has already been used. Request a new one."
            raw.contains("this device is joining", ignoreCase = true) ->
                "Too late to cancel—the other device has already accepted."
            // The pairing answer's cut-off for version 1 grants and the
            // relay's grant listing disagree (docs/security.md, question F).
            raw.contains("contradicts the cut-off", ignoreCase = true) ->
                "Didn't join; nothing changed. The relay's device list didn't match the admitting device's, which could be used to weaken rules. Try again with a new code, and stop using this relay if it repeats."
            raw.contains("only a root may revoke a root", ignoreCase = true) ->
                "This device created the account and can only be removed from another root device."
            raw.contains("transport error", ignoreCase = true) || raw.contains("dns", ignoreCase = true) ->
                "Couldn't reach the relay. Check your connection and relay address."
            else -> raw
        }
    }
}

enum class SyncTone { Quiet, Active, Warn, Alert }
