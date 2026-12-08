package day.killjoy.app.ui

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.killjoy_ffi.MissingRulesView
import uniffi.killjoy_ffi.ReleaseView
import uniffi.killjoy_ffi.ReleasesView

/**
 * What this phone says when it blocks everything because it is missing
 * another device's rules, and the way out when that device is gone for good:
 * giving up its missing rules (docs/protocol.md, "Giving up a revoked
 * device's missing rules").
 */
object ReleaseWords {
    fun name(name: String): String = name.ifBlank { "an unnamed device" }

    /** The name of the block that stands for a device's missing rules. */
    fun title(device: String): String = "Missing rules from ${name(device)}"

    /** What that block is, on its own page. */
    fun standsFor(device: String): String =
        "Automatic fail-safe block because rules created on ${name(device)} haven't reached this phone. It can't be removed like a normal rule."

    /** What that block does, in place of a rule's sentence. */
    const val SENTENCE = "Everything is blocked until missing rules arrive or are abandoned."

    fun why(m: MissingRulesView): String =
        if (m.pruned) {
            "${name(m.name).replaceFirstChar(Char::uppercase)} asked the relay to delete rules it wasn't allowed to remove, so they can't be recovered."
        } else if (m.unreadable) {
            "Rules from ${name(m.name)} arrived encrypted with a key this phone doesn't have. Killjoy requests the key again each time it syncs."
        } else {
            "${name(m.name).replaceFirstChar(Char::uppercase)} reported rules that haven't synced to this phone yet."
        }

    fun state(m: MissingRulesView, now: Long): String {
        val at = m.releasedAt
        return when {
            at != null -> "Missing rules will be abandoned ${atTime(at, now)}. Everything stays blocked until then."
            !m.canGiveUp -> "Everything stays blocked until the rules arrive. ${name(m.name).replaceFirstChar(Char::uppercase)} created this account, so it can't be removed from this phone."
            else -> "Everything stays blocked until the rules arrive. If ${name(m.name)} is permanently lost, you can abandon its missing rules after a 7-day wait."
        }
    }

    /** What the confirmation says before giving them up. */
    fun confirm(m: MissingRulesView): List<String> = listOfNotNull(
        if (m.revoked) null else "${name(m.name).replaceFirstChar(Char::uppercase)} will be removed from the account.",
        "Takes 7 days from when the relay receives the request. Everything stays blocked until then, and any of your devices can cancel it.",
        "Any unsynced rules from ${name(m.name)} will be permanently skipped. Rules that already synced will remain active.",
    )

    fun pending(r: ReleaseView, now: Long): String {
        val who = if (r.byThisDevice) "This phone" else r.byName.ifBlank { "A device" }
        val whenText = r.at?.let { "Takes effect ${atTime(it, now)}." } ?: "Takes effect 7 days after syncing with the relay."
        // Another device's release counts here only if this phone holds as
        // much of the lost device's rules as it does, and the release covers
        // this phone; this phone's own always can.
        val here = if (r.countsHere) "" else " Doesn't lift the block on this phone—you must request it from here as well."
        return "$who requested abandoning missing rules from ${name(r.deviceName)}. $whenText$here"
    }

    /** The releases still waiting out their week. */
    fun waiting(all: ReleasesView, now: Long): List<ReleaseView> =
        all.releases.filter { !it.cancelled && (it.at == null || it.at!! > now) }
}

@Composable
fun MissingRulesScreen(nav: Nav) {
    val revision by Killjoy.revision.collectAsState()
    val scope = rememberCoroutineScope()
    val data = rememberPolled(5_000, revision) { Killjoy.device.releases() to Killjoy.device.status() }
    // As often as the data, so a release that has taken effect leaves
    // "Waiting" when the block lifts.
    val now = rememberNow(5_000)
    // The device whose missing rules the person is about to give up.
    var confirming by remember { mutableStateOf<MissingRulesView?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    fun run(act: () -> Unit) {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching(act) }
            busy = false
            result.onSuccess {
                confirming = null
                Killjoy.rulesChanged()
                KilljoyApp.enforcer.recheck(System.currentTimeMillis())
            }.onFailure { problem -> error = AccountWords.friendlyError(problem.message) }
        }
    }

    Page(title = "Missing rules", onBack = nav::back) {
        val (releases, status) = data ?: return@Page
        val canAct = status.account != null && !status.removed
        val target = confirming
        if (target != null) {
            Text(
                "Abandon missing rules from ${ReleaseWords.name(target.name)}?",
                style = KilljoyType.sentence,
                color = colors.ink,
            )
            for (line in ReleaseWords.confirm(target)) {
                Gap(10.dp)
                Text(line, style = KilljoyType.body, color = colors.ink)
            }
            error?.let {
                Gap(10.dp)
                Text(it, style = KilljoyType.small, color = colors.flare)
            }
            Gap(16.dp)
            HoldButton(text = if (busy) "Submitting…" else "Hold to abandon rules", enabled = !busy) {
                run { Killjoy.device.releaseDevice(target.deviceId) }
            }
            TextAction("Keep waiting") { confirming = null }
            return@Page
        }

        val blocking = releases.missing.filter { it.blocking }
        if (blocking.isEmpty()) {
            Quiet("No missing rules.")
        }
        for (m in blocking) {
            Text(
                "Everything is blocked because this phone is missing rules from ${ReleaseWords.name(m.name)}.",
                style = KilljoyType.sentence,
                color = colors.ink,
            )
            Gap(8.dp)
            Text(ReleaseWords.why(m), style = KilljoyType.body, color = colors.ink)
            Gap(8.dp)
            Text(ReleaseWords.state(m, now), style = KilljoyType.body, color = colors.fog)
            if (canAct && m.releasedAt == null && m.canGiveUp) {
                Gap(12.dp)
                PrimaryButton("Abandon missing rules") {
                    error = null
                    confirming = m
                }
            }
            Gap(20.dp)
        }
        val waiting = ReleaseWords.waiting(releases, now)
        if (waiting.isNotEmpty()) Heading("Pending")
        for (r in waiting) {
            Text(ReleaseWords.pending(r, now), style = KilljoyType.body, color = colors.ink, modifier = Modifier.padding(top = 8.dp))
            if (canAct && r.canCancel) {
                TextAction(if (busy) "Cancelling…" else "Cancel request") {
                    if (!busy) run { Killjoy.device.cancelRelease(r.eventId) }
                }
            }
        }
        error?.let {
            Gap(10.dp)
            Text(it, style = KilljoyType.small, color = colors.flare)
        }
    }
}
