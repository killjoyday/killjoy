package dev.mast.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Apps
import uniffi.mast_ffi.CapPer
import uniffi.mast_ffi.DeviceException
import uniffi.mast_ffi.ExitHow
import uniffi.mast_ffi.RuleView

/** One rule: what it says, where it stands, and the only two things that can be done to it. */
@Composable
fun RuleDetail(nav: Nav, id: String) {
    val context = LocalContext.current
    val revision by Mast.revision.collectAsState()
    // An empty list means the rule has gone; null means not read yet.
    val read = rememberPolled(2_000, revision, id) { now -> Mast.device.rules(now).filter { it.id == id } to Names.read() }
    val found = read?.first
    val names = read?.second ?: Names.nobody
    val now = rememberNow(1_000)
    val words = remember { RuleWords { Apps.label(context, it) } }
    var removing by rememberSaveable { mutableStateOf(false) }
    var accepting by rememberSaveable { mutableStateOf(false) }
    var showJson by rememberSaveable { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    fun change(act: (Long) -> Unit) {
        try {
            val at = System.currentTimeMillis()
            act(at)
            Mast.rulesChanged()
            MastApp.enforcer.recheck(at)
            error = null
        } catch (problem: DeviceException) {
            error = problem.message
        }
    }

    Page(onBack = nav::back) {
        if (found == null) return@Page
        val rule: RuleView? = found.firstOrNull()
        if (rule == null) {
            Text("This rule has ended", style = MastType.headline, color = colors.ink, modifier = Modifier.padding(top = 4.dp, bottom = 12.dp))
            Text("It no longer applies to anything.", style = MastType.body, color = colors.fog)
            return@Page
        }
        val missingFrom = rule.missingFrom
        if (missingFrom != null) {
            MissingRulesBlock(nav, missingFrom)
            return@Page
        }
        val draft = rule.draft
        val (status, holding) = ruleStatus(rule, now, names)
        Text(words.title(draft, now), style = MastType.headline, color = colors.ink, modifier = Modifier.padding(top = 4.dp, bottom = 12.dp))
        Text(
            if (rule.custom) "This rule says more than these screens can show. Its JSON below is the whole of it." else words.sentence(draft, now),
            style = MastType.sentence,
            color = colors.ink,
        )
        Gap(20.dp)
        Text(status.ifEmpty { "Always open" }, style = MastType.strong, color = if (holding) colors.brass else colors.fog)
        rule.progress?.let { progress ->
            Meter((progress.value / progress.limit).toFloat(), Modifier.padding(top = 10.dp), color = if (rule.inForce) colors.brass else colors.tide)
        }

        Gap(20.dp)
        Divider()
        Gap(8.dp)
        Fact(if (rule.awaitingAcceptance) "Made" else "Started", dayAndDate(rule.addedAt, now))
        if (rule.ownerId != null) Fact("Made by", names.start(rule.ownerId))
        if (rule.subjectId != null) Fact("About", names.start(rule.subjectId))
        if (!rule.fromThisDevice || rule.senderName != null) {
            Fact("Added on", if (rule.fromThisDevice) "This phone" else rule.senderName ?: "Another device")
        }
        if (rule.pendingSync) {
            Fact("Sync", "Waiting to reach the relay", colors.tide)
        }
        if (rule.shared && rule.contributions.size > 1) {
            Fact("Counted across", AccountWords.deviceBreakdown(rule.contributions))
        }
        if (!draft.allow) {
            Fact(
                "To remove it",
                when {
                    draft.until != null -> "Ends by itself"
                    draft.retireDelayMs == 0uL -> "At once"
                    Acceptance.mine(rule) -> "${spoken(draft.retireDelayMs.toLong())} after asking"
                    else -> "${spoken(draft.retireDelayMs.toLong())} after ${names.of(rule.ownerId)} asks"
                },
            )
            draft.keepUntil?.let { Fact("Not before", dayOfYear(it, now)) }
            if (draft.dayStarts.toInt() != DAY_STARTS) Fact("Its day starts", minuteOfDay(draft.dayStarts.toInt()))
            val exit = draft.exit
            val cap = exit?.cap
            val used = rule.exit?.used
            if (cap != null && used != null) {
                val left = (cap.count.toInt() - used.toInt()).coerceAtLeast(0)
                Fact(
                    if ((exit.how as? ExitHow.Ask)?.waitMinutes == 0u) "Passes left" else "Uses left",
                    "$left of ${cap.count} ${if (cap.per == CapPer.DAY) "today" else "this week"}",
                )
            }
            rule.exit?.earnedSeconds?.let { earned ->
                val needed = (exit?.how as? ExitHow.Earn)?.minutes?.toLong() ?: return@let
                Fact(
                    "Earned today",
                    when {
                        (used ?: 0u) > 0u -> "Used"
                        earned.toLong() >= needed * 60 -> "Yes, not used yet"
                        else -> "${duration(earned.toLong() / 60 * 60)} of ${duration(needed * 60)}"
                    },
                )
            }
        }
        Gap(8.dp)
        Divider()

        if (rule.awaitingAcceptance) {
            Heading(if (rule.awaitingYou) "Waiting for you" else "Not accepted yet")
            Text(Acceptance.explain(rule, names), style = MastType.body, color = colors.ink)
            if (rule.awaitingYou && !accepting) {
                Gap(16.dp)
                PrimaryButton("Accept…") {
                    error = null
                    accepting = true
                }
            } else if (rule.awaitingYou) {
                Heading("If you accept")
                for (line in Acceptance.ifAccepted(rule, names)) {
                    Text(line, style = MastType.body, color = colors.ink, modifier = Modifier.padding(bottom = 8.dp))
                }
                Gap(8.dp)
                PrimaryButton("Accept this rule") {
                    change { Mast.device.acceptRule(id) }
                    if (error == null) accepting = false
                }
                TextAction("Not now", color = colors.fog) { accepting = false }
            }
            Gap(8.dp)
        }

        val retiring = rule.retiringAt
        val until = draft.until
        when {
            // Only the person who made a rule can remove it.
            // While it waits for you, the step above already says who can remove it.
            !Acceptance.mine(rule) && rule.awaitingYou -> {}
            !Acceptance.mine(rule) -> {
                Gap(20.dp)
                Text(
                    "Only ${names.of(rule.ownerId)} can remove this rule.",
                    style = MastType.body,
                    color = colors.fog,
                )
            }
            retiring != null -> {
                Heading("Being removed")
                Text(
                    "It keeps holding until ${dayAndClock(retiring, now)}, ${timeLeft(retiring - now)} from now. Until then you can change your mind.",
                    style = MastType.body,
                    color = colors.ink,
                )
                Gap(16.dp)
                PrimaryButton("Keep this rule") { change { Mast.device.keepRule(id, it) } }
            }
            rule.retiringPendingSync || rule.retiringNeedsApproval -> {
                Heading("Being removed")
                Text(
                    if (rule.retiringNeedsApproval) {
                        "Removal has been asked for and is waiting for approval. Until then it keeps holding."
                    } else {
                        "Removal has been asked for and is waiting to reach the relay. The delay starts once the relay receives it."
                    },
                    style = MastType.body,
                    color = colors.ink,
                )
                Gap(16.dp)
                PrimaryButton("Keep this rule") { change { Mast.device.keepRule(id, it) } }
            }
            until != null && !draft.allow -> {
                Gap(20.dp)
                Text(
                    "It ends by itself and can't be ended early. That is what you chose when you started it.",
                    style = MastType.body,
                    color = colors.fog,
                )
            }
            !removing -> {
                Gap(12.dp)
                TextAction("Remove this rule", color = colors.flare) { removing = true }
            }
            else -> {
                val delay = draft.retireDelayMs.toLong()
                Heading("Remove this rule?")
                if (draft.allow || delay == 0L) {
                    Text("It stops applying at once.", style = MastType.body, color = colors.ink)
                    Gap(16.dp)
                    PrimaryButton("Remove now") {
                        change { Mast.device.retireRule(id, it) }
                        // It is gone; there is nothing left here to look at.
                        if (error == null) nav.back()
                    }
                } else {
                    Text(
                        "It keeps holding for ${spoken(delay)}, until ${dayAndClock(now + delay, now)}. That wait is the point of the rule. You can change your mind at any time before then.",
                        style = MastType.body,
                        color = colors.ink,
                    )
                    Gap(16.dp)
                    HoldButton("Hold to ask for removal") {
                        change { Mast.device.retireRule(id, it) }
                        removing = false
                    }
                }
                TextAction("Keep it", color = colors.fog) { removing = false }
            }
        }
        error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(top = 8.dp)) }

        Gap(20.dp)
        Quiet("A rule can't be changed once it has started. To change this one, start a new rule from it, then remove this one.")
        if (!rule.custom) {
            TextAction("Start a new rule from this") {
                // A one-off rule's copy starts again with the same length.
                val length = draft.until?.let { ((it - rule.addedAt) / 60_000L).toInt().coerceAtLeast(5) }
                // A date that has gone by can't be the new rule's earliest removal.
                val keep = draft.keepUntil?.takeIf { it > now }
                nav.go(Route.Editor("New rule", draft.copy(until = null, keepUntil = keep), forMinutes = length))
            }
        }
        TextAction(if (showJson) "Hide the JSON" else "See it as JSON") { showJson = !showJson }
        if (showJson) {
            Column {
                Text(
                    rule.json,
                    style = MastType.small.copy(fontFamily = FontFamily.Monospace, fontSize = 12.sp, lineHeight = 17.sp),
                    color = colors.fog,
                )
            }
        }
    }
}

/**
 * The page of the block that stands for another device's missing rules. Nobody
 * made it, so it has no dates, removal or copy: only what it is and the way to
 * the screen that can end it.
 */
@Composable
private fun MissingRulesBlock(nav: Nav, device: String) {
    Text(ReleaseWords.title(device), style = MastType.headline, color = colors.ink, modifier = Modifier.semantics { heading() }.padding(top = 4.dp, bottom = 12.dp))
    Text(ReleaseWords.SENTENCE, style = MastType.sentence, color = colors.ink)
    Gap(20.dp)
    Text("Holding", style = MastType.strong, color = colors.brass)
    Gap(20.dp)
    Divider()
    Gap(12.dp)
    Text(ReleaseWords.standsFor(device), style = MastType.body, color = colors.ink)
    Gap(8.dp)
    TextAction("Why, and what you can do") { nav.go(Route.MissingRules) }
}
