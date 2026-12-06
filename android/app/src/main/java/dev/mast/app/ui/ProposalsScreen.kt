package dev.mast.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Apps
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.mast_ffi.ProposalView
import uniffi.mast_ffi.ProposedRule
import uniffi.mast_ffi.RuleView

/** What a proposal asks for, as a heading: "Add a block", "Remove a rule". */
fun proposalKind(item: ProposalView): String {
    val add = item.add
    val adds = when {
        add == null -> null
        add.allow -> "Add an allow"
        else -> "Add a block"
    }
    val mapping = item.mapping
    return when {
        mapping != null && (adds != null || item.retireId != null) -> "Change rules and categories"
        mapping != null -> MappingWords { it }.kind(mapping)
        adds != null && item.retireId != null -> "$adds and remove a rule"
        adds != null -> adds
        item.retireId != null -> "Remove a rule"
        else -> "Change nothing"
    }
}

/** Who sent it: "Coach (agent)". */
fun proposalSender(item: ProposalView): String {
    val name = item.senderName?.takeIf { it.isNotBlank() } ?: "An unnamed client"
    return item.senderKind?.let { "$name (${Grants.kindName(it).lowercase()})" } ?: name
}

/** What the inbox holds: rules about this person waiting for them, and open proposals. */
private class Inbox(val waiting: List<RuleView>, val proposals: Result<List<ProposalView>>, val names: Names)

/** The rules someone else made about this phone's person that wait for them to accept, oldest first. */
fun rulesAwaitingYou(now: Long): List<RuleView> =
    Mast.device.rules(now).filter { it.awaitingAcceptance && it.awaitingYou }.sortedBy { it.addedAt }

/**
 * The inbox: rules about you that wait for you to accept them, then the open
 * proposals from apps and agents, newest first.
 */
@Composable
fun ProposalsScreen(nav: Nav) {
    val context = LocalContext.current
    val words = remember { RuleWords { Apps.label(context, it) } }
    val revision by Mast.revision.collectAsState()
    val inbox = rememberPolled(5_000, revision) { now ->
        Inbox(rulesAwaitingYou(now), runCatching { Mast.device.proposals() }, Names.read())
    }
    val now = rememberNow(30_000)
    Page(title = "Inbox") {
        val read = inbox ?: return@Page
        val waiting = read.waiting
        if (waiting.isNotEmpty()) {
            Text(
                if (waiting.size == 1) {
                    "Someone else made a rule about you. It doesn't count until you accept it."
                } else {
                    "Someone else made these rules about you. None of them counts until you accept it."
                },
                style = MastType.body,
                color = colors.fog,
            )
            Heading("Rules waiting for you", Modifier.semantics { heading() })
            for (rule in waiting) WaitingRuleRow(rule, words, read.names, now) { nav.go(Route.Rule(rule.id)) }
        }
        val items = read.proposals.getOrElse { problem ->
            if (waiting.isNotEmpty()) Heading("Proposals", Modifier.semantics { heading() })
            Text("Can't read proposals", style = MastType.strong, color = colors.flare)
            Quiet(AccountWords.friendlyError(problem.message))
            return@Page
        }.sortedByDescending { it.received ?: it.time }
        if (items.isEmpty()) {
            if (waiting.isNotEmpty()) return@Page
            Text(
                "Nothing is waiting. When someone makes a rule about you, or an app or agent suggests adding a rule, removing one, or what something counts as, it appears here, and nothing changes until you accept it.",
                style = MastType.body,
                color = colors.fog,
            )
            return@Page
        }
        if (waiting.isNotEmpty()) Heading("Proposals", Modifier.semantics { heading() })
        Text(
            "${if (items.size == 1) "1 suggestion from an app or agent is" else "${items.size} suggestions from apps and agents are"} waiting. Nothing changes until you accept it.",
            style = MastType.body,
            color = colors.fog,
        )
        Gap(12.dp)
        for (item in items) ProposalRow(item, now) { nav.go(Route.Proposal(item.eventId)) }
    }
}

/** A rule about you that waits for you: what it says, who made it, and what accepting gives them. */
@Composable
private fun WaitingRuleRow(rule: RuleView, words: RuleWords, names: Names, now: Long, onClick: () -> Unit) {
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(onClickLabel = "Open rule", role = Role.Button, onClick = onClick)
            .padding(vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(words.title(rule.draft, now), style = MastType.strong, color = colors.ink)
        Quiet("From ${names.of(rule.ownerId)}, ${AccountWords.lastSeen(rule.addedAt, now).lowercase()}")
        Text(
            if (rule.custom) "It says more than these screens can show. Its page has the whole rule." else words.sentence(rule.draft, now),
            style = MastType.body,
            color = colors.ink,
        )
        Quiet("Only ${names.of(rule.ownerId)} can remove it once you accept.")
    }
}

@Composable
private fun ProposalRow(item: ProposalView, now: Long, onClick: () -> Unit) {
    val context = LocalContext.current
    val words = remember { RuleWords { Apps.label(context, it) } }
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(onClickLabel = "Open proposal", role = Role.Button, onClick = onClick)
            .padding(vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(proposalKind(item), style = MastType.strong, color = colors.ink)
        Quiet("From ${proposalSender(item)}, ${AccountWords.lastSeen(item.received ?: item.time, now).lowercase()}")
        if (item.reason.isNotBlank()) Text("“${item.reason}”", style = MastType.body, color = colors.ink)
        val rule = item.add ?: item.retireRule
        if (rule != null) Quiet(words.title(rule.draft, now))
        item.mapping?.let { Quiet(MappingWords { app -> Apps.label(context, app) }.sentence(it)) }
    }
}

/** One proposal in full, with accept and decline. */
@Composable
fun ProposalScreen(nav: Nav, eventId: String) {
    val context = LocalContext.current
    val words = remember { RuleWords { Apps.label(context, it) } }
    val mappingWords = remember { MappingWords { Apps.label(context, it) } }
    val revision by Mast.revision.collectAsState()
    val list = rememberPolled(5_000, revision, eventId) { runCatching { Mast.device.proposals() }.getOrNull() }
    val now = rememberNow(15_000)
    val scope = rememberCoroutineScope()
    var step by rememberSaveable { mutableStateOf(Step.Read) }
    var reason by rememberSaveable { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var outcome by rememberSaveable { mutableStateOf<String?>(null) }

    outcome?.let { said ->
        Page(title = "Done", footer = { PrimaryButton("Back to proposals") { nav.back() } }) {
            Text(said, style = MastType.sentence, color = colors.ink)
        }
        return
    }

    val items = list ?: run { Page(onBack = nav::back) {}; return }
    val item = items.firstOrNull { it.eventId == eventId }
    if (item == null) {
        Page(title = "Already answered", onBack = nav::back) {
            Quiet("This proposal isn't open any more. It may have been answered on another device.")
        }
        return
    }

    fun act(work: () -> String) {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching(work) }
            busy = false
            result.onSuccess {
                Mast.rulesChanged()
                outcome = it
            }.onFailure { error = AccountWords.friendlyError(it.message) }
        }
    }

    Page(
        title = proposalKind(item),
        onBack = { if (step == Step.Read) nav.back() else step = Step.Read },
        footer = {
            error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
            when (step) {
                Step.Read -> {
                    PrimaryButton("Accept…", enabled = !busy) { step = Step.Accept }
                    TextAction("Decline…", color = colors.fog) { step = Step.Decline }
                }
                Step.Accept -> {
                    PrimaryButton(if (busy) "Accepting…" else "Accept", enabled = !busy) {
                        act {
                            val done = Mast.device.acceptProposal(item.eventId)
                            acceptedWords(item, done.retiringAt, done.retiringNeedsApproval, done.mapped, words, mappingWords)
                        }
                    }
                    TextAction("Not now", color = colors.fog) { step = Step.Read }
                }
                Step.Decline -> {
                    PrimaryButton(if (busy) "Declining…" else "Decline", enabled = !busy) {
                        act {
                            Mast.device.declineProposal(item.eventId, reason.trim().ifBlank { null })
                            "Declined. No rules were changed, and the proposal leaves the inbox on all your devices."
                        }
                    }
                    TextAction("Not now", color = colors.fog) { step = Step.Read }
                }
            }
        },
    ) {
        Quiet("From ${proposalSender(item)}, ${dayAndDate(item.received ?: item.time, now).replaceFirstChar(Char::lowercase)}")
        if (item.reason.isNotBlank()) {
            Gap(12.dp)
            Text("“${item.reason}”", style = MastType.sentence, color = colors.ink)
        }

        item.add?.let { rule ->
            Heading(if (rule.allow) "The allow it would add" else "The block it would add", Modifier.semantics { heading() })
            RuleReading(rule, words, now)
            Gap(6.dp)
            Quiet(removalWords(rule, words))
        }
        item.retireId?.let { id ->
            Heading("The rule it would remove", Modifier.semantics { heading() })
            val rule = item.retireRule
            if (rule == null) {
                Quiet("This phone doesn't hold that rule any more ($id).")
            } else {
                RuleReading(rule, words, now)
                // Once accepting, the same words appear under "If you accept".
                if (step != Step.Accept) {
                    Gap(6.dp)
                    Text(retireTiming(rule.allow, rule.retire, now, rule.retiringAt), style = MastType.body, color = colors.ink)
                }
            }
        }

        item.mapping?.let { mapping ->
            Heading("The change it would make", Modifier.semantics { heading() })
            Text(mappingWords.sentence(mapping), style = MastType.body, color = colors.ink)
            // Once accepting, the same lines appear under "If you accept".
            if (step != Step.Accept) {
                for (line in mappingWords.effect(mapping, item.mappingEffect)) {
                    Gap(4.dp)
                    Quiet(line)
                }
            }
        }

        when (step) {
            Step.Accept -> {
                Gap(20.dp)
                Divider()
                Heading("If you accept")
                Text(acceptWords(item, words, now, mappingWords), style = MastType.body, color = colors.ink)
                item.mapping?.let { mapping ->
                    for (line in mappingWords.effect(mapping, item.mappingEffect)) {
                        Gap(4.dp)
                        Text(line, style = MastType.body, color = colors.ink)
                    }
                }
            }
            Step.Decline -> {
                Gap(20.dp)
                Divider()
                Heading("If you decline")
                Text("No rules or categories change. Your answer is recorded so the proposal leaves the inbox on all your devices.", style = MastType.body, color = colors.ink)
                Gap(12.dp)
                OutlinedTextField(
                    value = reason,
                    onValueChange = { reason = it.take(200) },
                    label = { Text("Reason (optional)") },
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Done),
                    modifier = Modifier.fillMaxWidth(),
                )
                Quiet("Recorded with your answer, so the sender can see why.", Modifier.padding(top = 6.dp))
            }
            Step.Read -> {}
        }
    }
}

private enum class Step { Read, Accept, Decline }

@Composable
private fun RuleReading(rule: ProposedRule, words: RuleWords, now: Long) {
    Text(words.title(rule.draft, now), style = MastType.strong, color = colors.ink)
    Gap(4.dp)
    Text(words.sentence(rule.draft, now), style = MastType.body, color = colors.ink)
    if (rule.custom) {
        Gap(4.dp)
        Quiet("It also has parts this phone can't put into words. Its page shows the whole rule once it is added.")
    }
}

private fun removalWords(rule: ProposedRule, words: RuleWords): String {
    if (rule.custom) {
        val delay = rule.retire.delayMs.toLong()
        return if (delay == 0L) "Removing it takes effect at once." else "Removing it takes ${spoken(delay)}."
    }
    return words.removal(rule.draft)
}

/** What will happen, said before the person confirms. */
fun acceptWords(item: ProposalView, words: RuleWords, now: Long, mappingWords: MappingWords = MappingWords { it }): String {
    val parts = mutableListOf<String>()
    item.add?.let { rule ->
        parts += if (rule.allow) {
            "${words.title(rule.draft, now)} is added as an allow. It wins against an existing block only once it has stood for that block's removal time."
        } else {
            "${words.title(rule.draft, now)} is added and applies at once."
        }
    }
    if (item.retireId != null) {
        val rule = item.retireRule
        parts += if (rule == null) {
            "Removal of the rule starts on its own terms."
        } else {
            "Removal of ${words.title(rule.draft, now)} starts. ${retireTiming(rule.allow, rule.retire, now, rule.retiringAt)}"
        }
    }
    item.mapping?.let { parts += mappingWords.beforeAccepting(it) }
    return parts.joinToString(" ")
}

private fun acceptedWords(
    item: ProposalView,
    retiringAt: Long?,
    needsApproval: Boolean,
    mapped: Boolean,
    words: RuleWords,
    mappingWords: MappingWords,
): String {
    val now = System.currentTimeMillis()
    val parts = mutableListOf("Accepted.")
    item.add?.let { parts += "${words.title(it.draft, now)} is added." }
    if (item.retireId != null) {
        val name = item.retireRule?.let { words.title(it.draft, now) } ?: "The rule"
        parts += when {
            needsApproval -> "$name keeps holding until its approval arrives and its delay has passed."
            retiringAt != null && retiringAt > now -> "$name keeps holding until about ${dayAndClock(retiringAt, now)}."
            else -> "$name stops as soon as the relay receives your answer."
        }
    }
    item.mapping?.takeIf { mapped }?.let { parts += mappingWords.accepted(it) }
    return parts.joinToString(" ")
}
