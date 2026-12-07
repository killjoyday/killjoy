package dev.mast.app.ui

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
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.mast_ffi.MissingRulesView
import uniffi.mast_ffi.ReleaseView
import uniffi.mast_ffi.ReleasesView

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
        "Nobody made this rule. It stands for rules ${name(device)} set that haven't reached this phone, so it can't be removed like a rule."

    /** What that block does, in place of a rule's sentence. */
    const val SENTENCE = "Everything is blocked until they reach this phone or are given up."

    fun why(m: MissingRulesView): String =
        if (m.pruned) {
            "${name(m.name).replaceFirstChar(Char::uppercase)} asked the relay to delete rules it may not, so they can't be read back."
        } else if (m.unreadable) {
            "Rules from ${name(m.name)} reached this phone locked with a key it was never given, so it can't read them. It asks for the key again each time it syncs."
        } else {
            "${name(m.name).replaceFirstChar(Char::uppercase)} says it set rules that haven't reached this phone."
        }

    fun state(m: MissingRulesView, now: Long): String {
        val at = m.releasedAt
        return when {
            at != null -> "Its missing rules are given up ${atTime(at, now)}. Until then everything stays blocked."
            !m.canGiveUp -> "Everything stays blocked until they arrive. ${name(m.name).replaceFirstChar(Char::uppercase)} made this account, so this phone can't remove it or give up its missing rules."
            else -> "Everything stays blocked until they arrive. If ${name(m.name)} is lost for good, its missing rules can be given up instead, which takes seven days."
        }
    }

    /** What the confirmation says before giving them up. */
    fun confirm(m: MissingRulesView): List<String> = listOfNotNull(
        if (m.revoked) null else "${name(m.name).replaceFirstChar(Char::uppercase)} is removed from the account first.",
        "This takes seven days from when the relay receives it. Until then everything stays blocked, and any of your devices can cancel it.",
        "Rules from ${name(m.name)} that haven't reached any of your devices by then are lost for good: a block it set that never arrived won't apply. Rules from it that did arrive keep applying.",
    )

    fun pending(r: ReleaseView, now: Long): String {
        val who = if (r.byThisDevice) "This phone" else r.byName.ifBlank { "A device" }
        val whenText = r.at?.let { "It takes effect ${atTime(it, now)}." } ?: "It takes effect seven days after it reaches the relay."
        // Another device's release counts here only if this phone holds as
        // much of the lost device's rules as it does, and the release covers
        // this phone; this phone's own always can.
        val here = if (r.countsHere) "" else " It doesn't lift the block on this phone, so this phone has to give them up itself."
        return "$who asked to give up the missing rules of ${name(r.deviceName)}. $whenText$here"
    }

    /** The releases still waiting out their week. */
    fun waiting(all: ReleasesView, now: Long): List<ReleaseView> =
        all.releases.filter { !it.cancelled && (it.at == null || it.at!! > now) }
}

@Composable
fun MissingRulesScreen(nav: Nav) {
    val revision by Mast.revision.collectAsState()
    val scope = rememberCoroutineScope()
    val data = rememberPolled(5_000, revision) { Mast.device.releases() to Mast.device.status() }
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
                Mast.rulesChanged()
                MastApp.enforcer.recheck(System.currentTimeMillis())
            }.onFailure { problem -> error = AccountWords.friendlyError(problem.message) }
        }
    }

    Page(title = "Missing rules", onBack = nav::back) {
        val (releases, status) = data ?: return@Page
        val canAct = status.account != null && !status.removed
        val target = confirming
        if (target != null) {
            Text(
                "Give up the missing rules of ${ReleaseWords.name(target.name)}?",
                style = MastType.sentence,
                color = colors.ink,
            )
            for (line in ReleaseWords.confirm(target)) {
                Gap(10.dp)
                Text(line, style = MastType.body, color = colors.ink)
            }
            error?.let {
                Gap(10.dp)
                Text(it, style = MastType.small, color = colors.flare)
            }
            Gap(16.dp)
            HoldButton(text = if (busy) "Giving them up…" else "Hold to give them up", enabled = !busy) {
                run { Mast.device.releaseDevice(target.deviceId) }
            }
            TextAction("Keep waiting for them") { confirming = null }
            return@Page
        }

        val blocking = releases.missing.filter { it.blocking }
        if (blocking.isEmpty()) {
            Quiet("This phone isn't missing rules from any device.")
        }
        for (m in blocking) {
            Text(
                "Everything is blocked because this phone is missing rules from ${ReleaseWords.name(m.name)}.",
                style = MastType.sentence,
                color = colors.ink,
            )
            Gap(8.dp)
            Text(ReleaseWords.why(m), style = MastType.body, color = colors.ink)
            Gap(8.dp)
            Text(ReleaseWords.state(m, now), style = MastType.body, color = colors.fog)
            if (canAct && m.releasedAt == null && m.canGiveUp) {
                Gap(12.dp)
                PrimaryButton("Give up its missing rules") {
                    error = null
                    confirming = m
                }
            }
            Gap(20.dp)
        }
        val waiting = ReleaseWords.waiting(releases, now)
        if (waiting.isNotEmpty()) Heading("Waiting")
        for (r in waiting) {
            Text(ReleaseWords.pending(r, now), style = MastType.body, color = colors.ink, modifier = Modifier.padding(top = 8.dp))
            if (canAct && r.canCancel) {
                TextAction(if (busy) "Cancelling…" else "Cancel it") {
                    if (!busy) run { Mast.device.cancelRelease(r.eventId) }
                }
            }
        }
        error?.let {
            Gap(10.dp)
            Text(it, style = MastType.small, color = colors.flare)
        }
    }
}
