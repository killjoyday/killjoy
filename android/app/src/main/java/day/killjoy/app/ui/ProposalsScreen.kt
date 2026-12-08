package day.killjoy.app.ui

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
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Apps
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.killjoy_ffi.ProposalView
import uniffi.killjoy_ffi.ProposedPlace
import uniffi.killjoy_ffi.ProposedRule
import uniffi.killjoy_ffi.RuleView
import uniffi.killjoy_ffi.UnlockDecisionView
import uniffi.killjoy_ffi.UnlockRequestStatusView
import uniffi.killjoy_ffi.UnlockRequestView

/** What a proposal asks for, as a heading: "Add a block", "Remove a rule". */
fun proposalKind(item: ProposalView): String {
    val add = item.add
    val adds = when {
        add == null -> null
        add.allow -> "Add allow rule"
        else -> "Add block rule"
    }
    val mapping = item.mapping
    val place = item.place
    return when {
        place != null && (adds != null || item.retireId != null || mapping != null) -> "Update rules and places"
        place != null -> if (place.add) "Add place zone" else "Remove place zone"
        mapping != null && (adds != null || item.retireId != null) -> "Update rules and categories"
        mapping != null -> MappingWords { it }.kind(mapping)
        adds != null && item.retireId != null -> "$adds and remove rule"
        adds != null -> adds
        item.retireId != null -> "Remove rule"
        else -> "No changes"
    }
}

private fun placeProposalSentence(place: ProposedPlace): String =
    if (place.add) "Add ${placeZoneSummary(place.zone)} to “${place.name}”."
    else "Remove ${placeZoneSummary(place.zone)} from “${place.name}”."

/** Who sent it: "Coach (agent)". */
fun proposalSender(item: ProposalView): String {
    val name = item.senderName?.takeIf { it.isNotBlank() } ?: "Unnamed client"
    return item.senderKind?.let { "$name (${Grants.kindName(it).lowercase()})" } ?: name
}

/** What the inbox holds: incoming unlock requests, rules waiting for acceptance, and open proposals. */
private class Inbox(
    val unlocks: List<UnlockRequestView>,
    val waiting: List<RuleView>,
    val proposals: Result<List<ProposalView>>,
    val names: Names,
)

/** The rules someone else made about this phone's person that wait for them to accept, oldest first. */
fun rulesAwaitingYou(now: Long): List<RuleView> =
    Killjoy.device.rules(now).filter { it.awaitingAcceptance && it.awaitingYou }.sortedBy { it.addedAt }

/** Open unlock requests this device is permitted to answer. */
fun unlockRequestsForYou(): List<UnlockRequestView> =
    runCatching { Killjoy.device.unlockRequests(UnlockRequestStatusView.OPEN, true, null) }
        .getOrDefault(emptyList())
        .filter { it.canAnswer }

/**
 * The inbox: incoming unlock requests, rules about you that wait for you to accept them,
 * then the open proposals from apps and agents, newest first.
 */
@Composable
fun ProposalsScreen(nav: Nav) {
    val context = LocalContext.current
    val words = remember { RuleWords { Apps.label(context, it) } }
    val revision by Killjoy.revision.collectAsState()
    val inbox = rememberPolled(5_000, revision) { now ->
        Inbox(unlockRequestsForYou(), rulesAwaitingYou(now), runCatching { Killjoy.device.proposals() }, Names.read())
    }
    var unlockError by remember { mutableStateOf<String?>(null) }
    val now = rememberNow(30_000)
    Page(title = "Inbox") {
        val read = inbox ?: return@Page
        val unlocks = read.unlocks
        val waiting = read.waiting
        if (unlocks.isNotEmpty()) {
            Heading("Unlock requests", Modifier.semantics { heading() })
            Text(
                "Check the condition before approving a temporary unlock.",
                style = KilljoyType.body,
                color = colors.fog,
            )
            unlockError?.let {
                Text(it, style = KilljoyType.small, color = colors.flare, modifier = Modifier.padding(top = 6.dp))
            }
            for (req in unlocks) {
                UnlockRequestRow(req, read.names, now) { decision, note ->
                    runCatching {
                        Killjoy.device.answerUnlockRequest(req.eventId, decision, note)
                        unlockError = null
                        Killjoy.rulesChanged()
                    }.onFailure { err ->
                        unlockError = AccountWords.friendlyError(err.message)
                    }
                }
            }
        }
        if (waiting.isNotEmpty()) {
            Text(
                if (waiting.size == 1) {
                    "Someone created a rule for you. It won't apply until you accept it."
                } else {
                    "Someone created these rules for you. They won't apply until you accept them."
                },
                style = KilljoyType.body,
                color = colors.fog,
            )
            Heading("Rules awaiting acceptance", Modifier.semantics { heading() })
            for (rule in waiting) WaitingRuleRow(rule, words, read.names, now) { nav.go(Route.Rule(rule.id)) }
        }
        val items = read.proposals.getOrElse { problem ->
            if (waiting.isNotEmpty() || unlocks.isNotEmpty()) Heading("Proposals", Modifier.semantics { heading() })
            Text("Couldn't load proposals", style = KilljoyType.strong, color = colors.flare)
            Quiet(AccountWords.friendlyError(problem.message))
            return@Page
        }.sortedByDescending { it.received ?: it.time }
        if (items.isEmpty()) {
            if (waiting.isNotEmpty() || unlocks.isNotEmpty()) return@Page
            Text(
                "Nothing pending. Unlock requests, rules created for you, and suggestions from apps or agents appear here for review.",
                style = KilljoyType.body,
                color = colors.fog,
            )
            return@Page
        }
        if (waiting.isNotEmpty() || unlocks.isNotEmpty()) Heading("Proposals", Modifier.semantics { heading() })
        Text(
            "${if (items.size == 1) "1 pending proposal" else "${items.size} pending proposals"}. Nothing changes until you accept.",
            style = KilljoyType.body,
            color = colors.fog,
        )
        Gap(12.dp)
        for (item in items) ProposalRow(item, now) { nav.go(Route.Proposal(item.eventId)) }
    }
}

@Composable
private fun UnlockRequestRow(
    req: UnlockRequestView,
    names: Names,
    now: Long,
    onAnswer: (UnlockDecisionView, String?) -> Unit,
) {
    var note by remember(req.eventId) { mutableStateOf("") }
    Column(
        Modifier
            .fillMaxWidth()
            .padding(vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(req.ruleName.ifBlank { req.ruleId }, style = KilljoyType.strong, color = colors.ink)
        val fromName = req.requesterDeviceName?.takeIf { it.isNotBlank() } ?: names.of(req.requesterId)
        Quiet("From $fromName · ${req.opensMinutes} min · expires ${atTime(req.expiresAt, now)}")
        Quiet("Covers: ${req.targetSummary}")
        req.condition?.takeIf { it.isNotBlank() }?.let { cond ->
            Text("Condition: $cond", style = KilljoyType.body, color = colors.ink)
        }
        req.note?.takeIf { it.isNotBlank() }?.let { msg ->
            Text("“$msg”", style = KilljoyType.body, color = colors.fog)
        }
        OutlinedTextField(
            value = note,
            onValueChange = { note = it.take(500) },
            placeholder = { Text("Optional reply note", style = KilljoyType.small, color = colors.fog) },
            modifier = Modifier.fillMaxWidth(),
            singleLine = true,
        )
        ChipRow {
            TextAction("Approve (${req.opensMinutes}m)") {
                onAnswer(UnlockDecisionView.GRANT, note.trim().ifEmpty { null })
            }
            TextAction("Decline") {
                onAnswer(UnlockDecisionView.DECLINE, note.trim().ifEmpty { null })
            }
        }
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
        Text(words.title(rule.draft, now), style = KilljoyType.strong, color = colors.ink)
        Quiet("From ${names.of(rule.ownerId)}, ${AccountWords.lastSeen(rule.addedAt, now).lowercase()}")
        Text(
            if (rule.custom) "Uses options not shown here. Open the rule to see the full JSON." else words.sentence(rule.draft, now),
            style = KilljoyType.body,
            color = colors.ink,
        )
        Quiet("Once accepted, only ${names.of(rule.ownerId)} can remove it.")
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
        Text(proposalKind(item), style = KilljoyType.strong, color = colors.ink)
        Quiet("From ${proposalSender(item)}, ${AccountWords.lastSeen(item.received ?: item.time, now).lowercase()}")
        if (item.reason.isNotBlank()) Text("“${item.reason}”", style = KilljoyType.body, color = colors.ink)
        val rule = item.add ?: item.retireRule
        if (rule != null) Quiet(words.title(rule.draft, now))
        item.mapping?.let { Quiet(MappingWords { app -> Apps.label(context, app) }.sentence(it)) }
        item.place?.let { Quiet(placeProposalSentence(it)) }
    }
}

/** One proposal in full, with accept and decline. */
@Composable
fun ProposalScreen(nav: Nav, eventId: String) {
    val context = LocalContext.current
    val words = remember { RuleWords { Apps.label(context, it) } }
    val mappingWords = remember { MappingWords { Apps.label(context, it) } }
    val revision by Killjoy.revision.collectAsState()
    val list = rememberPolled(5_000, revision, eventId) { runCatching { Killjoy.device.proposals() }.getOrNull() }
    val now = rememberNow(15_000)
    val scope = rememberCoroutineScope()
    var step by rememberSaveable { mutableStateOf(Step.Read) }
    var reason by rememberSaveable { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var outcome by rememberSaveable { mutableStateOf<String?>(null) }

    outcome?.let { said ->
        Page(title = "Done", footer = { PrimaryButton("Back to inbox") { nav.back() } }) {
            Text(said, style = KilljoyType.sentence, color = colors.ink)
        }
        return
    }

    val items = list ?: run { Page(onBack = nav::back) {}; return }
    val item = items.firstOrNull { it.eventId == eventId }
    if (item == null) {
        Page(title = "Already handled", onBack = nav::back) {
            Quiet("This proposal is no longer open. It may have been answered on another device.")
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
                Killjoy.rulesChanged()
                outcome = it
            }.onFailure { error = AccountWords.friendlyError(it.message) }
        }
    }

    Page(
        title = proposalKind(item),
        onBack = { if (step == Step.Read) nav.back() else step = Step.Read },
        footer = {
            error?.let { Text(it, style = KilljoyType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
            when (step) {
                Step.Read -> {
                    PrimaryButton("Accept", enabled = !busy) { step = Step.Accept }
                    TextAction("Decline", color = colors.fog) { step = Step.Decline }
                }
                Step.Accept -> {
                    PrimaryButton(if (busy) "Accepting…" else "Confirm accept", enabled = !busy) {
                        act {
                            val done = Killjoy.device.acceptProposal(item.eventId)
                            acceptedWords(item, done.retiringAt, done.retiringNeedsApproval, done.mapped, done.placed, words, mappingWords)
                        }
                    }
                    TextAction("Cancel", color = colors.fog) { step = Step.Read }
                }
                Step.Decline -> {
                    PrimaryButton(if (busy) "Declining…" else "Confirm decline", enabled = !busy) {
                        act {
                            Killjoy.device.declineProposal(item.eventId, reason.trim().ifBlank { null })
                            "Declined. No rules were changed."
                        }
                    }
                    TextAction("Cancel", color = colors.fog) { step = Step.Read }
                }
            }
        },
    ) {
        Quiet("From ${proposalSender(item)}, ${dayAndDate(item.received ?: item.time, now).replaceFirstChar(Char::lowercase)}")
        if (item.reason.isNotBlank()) {
            Gap(12.dp)
            Text("“${item.reason}”", style = KilljoyType.sentence, color = colors.ink)
        }

        item.add?.let { rule ->
            Heading(if (rule.allow) "Allow rule to add" else "Block rule to add", Modifier.semantics { heading() })
            RuleReading(rule, words, now)
            Gap(6.dp)
            Quiet(removalWords(rule, words))
        }
        item.retireId?.let { id ->
            Heading("Rule to remove", Modifier.semantics { heading() })
            val rule = item.retireRule
            if (rule == null) {
                Quiet("This rule is no longer on this phone ($id).")
            } else {
                RuleReading(rule, words, now)
                // Once accepting, the same words appear under "Confirm acceptance".
                if (step != Step.Accept) {
                    Gap(6.dp)
                    Text(retireTiming(rule.allow, rule.retire, now, rule.retiringAt), style = KilljoyType.body, color = colors.ink)
                }
            }
        }

        item.mapping?.let { mapping ->
            Heading("Category change", Modifier.semantics { heading() })
            Text(mappingWords.sentence(mapping), style = KilljoyType.body, color = colors.ink)
            // Once accepting, the same lines appear under "Confirm acceptance".
            if (step != Step.Accept) {
                for (line in mappingWords.effect(mapping, item.mappingEffect)) {
                    Gap(4.dp)
                    Quiet(line)
                }
            }
        }

        item.place?.let { place ->
            Heading("Place change", Modifier.semantics { heading() })
            Text(placeProposalSentence(place), style = KilljoyType.body, color = colors.ink)
            if (!place.add) {
                Gap(4.dp)
                Quiet("Removing a zone waits out each dependent block's removal delay before loosening it.")
            }
        }

        when (step) {
            Step.Accept -> {
                Gap(20.dp)
                Divider()
                Heading("Confirm acceptance")
                Text(acceptWords(item, words, now, mappingWords), style = KilljoyType.body, color = colors.ink)
                item.mapping?.let { mapping ->
                    for (line in mappingWords.effect(mapping, item.mappingEffect)) {
                        Gap(4.dp)
                        Text(line, style = KilljoyType.body, color = colors.ink)
                    }
                }
            }
            Step.Decline -> {
                Gap(20.dp)
                Divider()
                Heading("Confirm decline")
                Text("No rules or categories will change. This removes the proposal from all your devices.", style = KilljoyType.body, color = colors.ink)
                Gap(12.dp)
                OutlinedTextField(
                    value = reason,
                    onValueChange = { reason = it.take(200) },
                    label = { Text("Reason (optional)") },
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Done),
                    modifier = Modifier.fillMaxWidth(),
                )
                Quiet("Shared with the sender.", Modifier.padding(top = 6.dp))
            }
            Step.Read -> {}
        }
    }
}

private enum class Step { Read, Accept, Decline }

@Composable
private fun RuleReading(rule: ProposedRule, words: RuleWords, now: Long) {
    Text(words.title(rule.draft, now), style = KilljoyType.strong, color = colors.ink)
    Gap(4.dp)
    Text(words.sentence(rule.draft, now), style = KilljoyType.body, color = colors.ink)
    val customLabel = rule.exitLabel?.takeIf { it.isNotBlank() }
    val customUrl = rule.exitUrl?.takeIf { it.startsWith("https://") }
    if (customLabel != null || customUrl != null) {
        Gap(4.dp)
        val detail = listOfNotNull(customLabel, customUrl?.let { AccountWords.relayHost(it) }).joinToString(" · ")
        Quiet("Temporary access: $detail")
    }
    if (rule.custom) {
        Gap(4.dp)
        Quiet("Includes options not shown here. Full JSON will be visible on the rule page after adding.")
    }
}

private fun removalWords(rule: ProposedRule, words: RuleWords): String {
    if (rule.custom) {
        val delay = rule.retire.delayMs.toLong()
        val parts = mutableListOf(
            if (delay == 0L) "Can be removed immediately." else "${spoken(delay).replaceFirstChar(Char::uppercase)} removal delay.",
        )
        if (rule.retire.needsApproval) parts += "Requires approval."
        rule.retire.orEvent?.let { parts += "Can also be ended immediately by ${retireEventWords(it)}." }
        return parts.joinToString(" ")
    }
    return words.removal(rule.draft)
}

/** What will happen, said before the person confirms. */
fun acceptWords(item: ProposalView, words: RuleWords, now: Long, mappingWords: MappingWords = MappingWords { it }): String {
    val parts = mutableListOf<String>()
    item.add?.let { rule ->
        parts += if (rule.allow) {
            "Adds “${words.title(rule.draft, now)}” as an allow rule. It overrides existing blocks only after waiting out their removal delay."
        } else {
            "Adds “${words.title(rule.draft, now)}” and activates it immediately."
        }
    }
    if (item.retireId != null) {
        val rule = item.retireRule
        parts += if (rule == null) {
            "Starts removal of the rule according to its delay."
        } else {
            "Starts removal of “${words.title(rule.draft, now)}”. ${retireTiming(rule.allow, rule.retire, now, rule.retiringAt)}"
        }
    }
    item.mapping?.let { parts += mappingWords.beforeAccepting(it) }
    item.place?.let { parts += placeProposalSentence(it) }
    return parts.joinToString(" ")
}

private fun acceptedWords(
    item: ProposalView,
    retiringAt: Long?,
    needsApproval: Boolean,
    mapped: Boolean,
    placed: Boolean,
    words: RuleWords,
    mappingWords: MappingWords,
): String {
    val now = System.currentTimeMillis()
    val parts = mutableListOf("Accepted.")
    item.add?.let { parts += "Added “${words.title(it.draft, now)}”." }
    if (item.retireId != null) {
        val name = item.retireRule?.let { words.title(it.draft, now) } ?: "The rule"
        parts += when {
            needsApproval -> "“$name” stays active until approved and its delay passes."
            retiringAt != null && retiringAt > now -> "“$name” stays active until about ${dayAndClock(retiringAt, now)}."
            else -> "“$name” ends once synced with the relay."
        }
    }
    item.mapping?.takeIf { mapped }?.let { parts += mappingWords.accepted(it) }
    item.place?.takeIf { placed }?.let { parts += "Updated “${it.name}”." }
    return parts.joinToString(" ")
}
