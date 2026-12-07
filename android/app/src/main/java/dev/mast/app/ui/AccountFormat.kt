package dev.mast.app.ui

import java.net.URI
import uniffi.mast_ffi.DeviceCapabilitiesView
import uniffi.mast_ffi.DeviceStatus
import uniffi.mast_ffi.DeviceUsage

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
        "Cancelled. The code no longer works, and this phone is as it was."
    } else {
        "Cancelled. The relay couldn't be reached to close the code, but this phone won't take up any answer to it."
    }

    /** Hostname of a relay URL for compact display, or the raw string if unparseable. */
    fun relayHost(url: String): String = try {
        URI(url).host?.takeIf { it.isNotBlank() } ?: url
    } catch (_: Exception) {
        url
    }

    /** Relative "last seen" wording: "just now", "4 min ago", "2 hours ago", or date. */
    fun lastSeen(at: Long?, now: Long): String {
        if (at == null) return "Not heard from yet"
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
        val account = status.account ?: return "On this phone only" to SyncTone.Quiet
        if (status.removed) return "Removed from account" to SyncTone.Alert
        if (account.connected) {
            return when {
                status.outbox > 0uL -> "Syncing ${status.outbox} pending" to SyncTone.Active
                else -> "Connected" to SyncTone.Quiet
            }
        }
        val heard = account.lastHeard?.let { " · last heard ${lastSeen(it, now).lowercase()}" }.orEmpty()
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

    /** Plain explanation of a relay or node error message for UI display. */
    fun friendlyError(raw: String?): String {
        if (raw.isNullOrBlank()) return "Something went wrong."
        return when {
            raw.contains("signup token", ignoreCase = true) ->
                "The signup token wasn't accepted by the relay."
            raw.contains("standalone blocks", ignoreCase = true) ->
                "Remove your active standalone rules first, so linking an account doesn't leave them behind."
            raw.contains("no device is waiting", ignoreCase = true) ->
                "No device is waiting with that code. Check the letters or ask for a new code."
            raw.contains("not a pairing code", ignoreCase = true) ->
                "That doesn't look like a pairing code."
            raw.contains("already has an account", ignoreCase = true) ->
                "This phone is already linked to an account."
            raw.contains("no invitation is waiting", ignoreCase = true) ->
                "No invitation is waiting with that code. Check the letters and the relay address, or ask for a new code."
            raw.contains("nobody has answered that invitation", ignoreCase = true) ->
                "Their phone hasn't answered yet. Once they've entered the code there, try again."
            raw.contains("not an invitation code", ignoreCase = true) ->
                "That doesn't look like an invitation code."
            raw.contains("invitation was withdrawn", ignoreCase = true) ->
                "The invitation was withdrawn. Ask them for a new code."
            raw.contains("already been admitted", ignoreCase = true) ->
                "They've already been admitted, so there's nothing to withdraw."
            raw.contains("new device cancelled", ignoreCase = true) ->
                "The other device cancelled. Ask for a new code."
            // The relay's pairing mailbox refuses a second answer to the
            // same code, which is what retrying a used code looks like.
            raw.contains("already been answered", ignoreCase = true) ||
                raw.contains("has already been written", ignoreCase = true) ->
                "That code has already been used. Ask for a new one."
            raw.contains("this device is joining", ignoreCase = true) ->
                "Too late to cancel: the other device has already answered, and this phone is joining."
            // The pairing answer's cut-off for version 1 grants and the
            // relay's grant listing disagree (docs/security.md, question F).
            raw.contains("contradicts the cut-off", ignoreCase = true) ->
                "This phone didn't join, and nothing on it changed. The relay's list of the account's devices didn't match what the device that admitted it sent, which a relay could use to loosen rules. Start again with a new code, and if it keeps happening, don't use this relay."
            raw.contains("only a root may revoke a root", ignoreCase = true) ->
                "That device made this account, so it can only be removed from another device that did."
            raw.contains("transport error", ignoreCase = true) || raw.contains("dns", ignoreCase = true) ->
                "Couldn't reach the relay. Check your connection and relay address."
            else -> raw
        }
    }
}

enum class SyncTone { Quiet, Active, Warn, Alert }
