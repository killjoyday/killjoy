package day.killjoy.app.ui

import android.content.Intent
import android.provider.Settings
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Tags
import uniffi.killjoy_ffi.ApproverView
import uniffi.killjoy_ffi.CapPer
import uniffi.killjoy_ffi.DraftExit
import uniffi.killjoy_ffi.ExitCap
import uniffi.killjoy_ffi.ExitHow

/**
 * The ways through the editor offers. Passes and a wait are the same thing
 * in the rule, an ask on the block screen: a pass opens at once and is
 * counted, a wait opens later.
 */
private enum class Way { None, Passes, Wait, Tag, Earn, Approval }

private fun wayOf(exit: DraftExit?): Way = when (val how = exit?.how) {
    null -> Way.None
    is ExitHow.Ask -> if (how.waitMinutes == 0u) Way.Passes else Way.Wait
    is ExitHow.Tag -> Way.Tag
    is ExitHow.Earn -> Way.Earn
    is ExitHow.Approval -> Way.Approval
}

private data class ApproverChoice(val label: String, val approver: ApproverView)

private fun availableApprovers(): List<ApproverChoice> = runCatching {
    val myPerson = Killjoy.device.status().personId
    val names = Names.read()
    val out = mutableListOf<ApproverChoice>()
    val seenPeople = mutableSetOf<String>()
    for (d in Killjoy.device.devices()) {
        if (!d.valid) continue
        when {
            d.kind == "agent" || d.kind == "app" -> {
                val label = d.name.ifBlank { d.id.take(10) }
                out += ApproverChoice("$label (${d.kind})", ApproverView.Client(d.id))
            }
            d.kind == "device" && d.personId != myPerson && seenPeople.add(d.personId) -> {
                out += ApproverChoice(names.of(d.personId), ApproverView.Person(d.personId))
            }
        }
    }
    out
}.getOrDefault(emptyList())

private val defaultCap = ExitCap(3u, CapPer.WEEK)

/**
 * The part of the rule editor that sets a way through a block: nothing,
 * passes, an ask with a wait, a scanned tag, or time earned in other apps.
 * [onPickEarners] opens the app picker for the apps that earn it.
 */
@Composable
fun ExitControls(exit: DraftExit?, onPickEarners: () -> Unit, onChange: (DraftExit?) -> Unit) {
    val way = wayOf(exit)
    val opens = exit?.opensMinutes ?: 15u
    // Choosing the way already chosen changes nothing, so a tap beside its controls doesn't reset them.
    fun choose(to: Way, make: () -> DraftExit?) {
        if (way != to) onChange(make())
    }

    Heading("Way through")
    Text(
        "An optional way to open a block for a while without removing it, which can't be changed once the rule starts.",
        style = KilljoyType.small,
        color = colors.soft,
    )
    Gap(4.dp)
    Option("None", "Stays blocked until the rule ends or is removed.", way == Way.None, { choose(Way.None) { null } })
    Option("Passes", "Unlock immediately a set number of times per day or week.", way == Way.Passes, {
        choose(Way.Passes) { DraftExit(ExitHow.Ask(0u), opens, defaultCap) }
    }) {
        Controls {
            val cap = exit?.cap ?: defaultCap
            Stepper(cap.count.toInt(), 1..20, label = { if (it == 1) "1 pass" else "$it passes" }) {
                onChange(exit?.copy(cap = cap.copy(count = it.toUInt())))
            }
            ChipRow {
                Chip("per day", cap.per == CapPer.DAY) { onChange(exit?.copy(cap = cap.copy(per = CapPer.DAY))) }
                Chip("per week", cap.per == CapPer.WEEK) { onChange(exit?.copy(cap = cap.copy(per = CapPer.WEEK))) }
            }
            OpensFor(exit, onChange)
        }
    }
    Option("Ask, then wait", "Ask on the block screen, then wait before it opens.", way == Way.Wait, {
        choose(Way.Wait) { DraftExit(ExitHow.Ask(20u), opens, null) }
    }) {
        Controls {
            val wait = (exit?.how as? ExitHow.Ask)?.waitMinutes?.toInt() ?: 20
            Quiet("Wait time")
            ChipRow {
                for (minutes in listOf(5, 10, 20, 30, 60, 120)) {
                    Chip(duration(minutes * 60L), wait == minutes) { onChange(exit?.copy(how = ExitHow.Ask(minutes.toUInt()))) }
                }
            }
            OpensFor(exit, onChange)
            CapControls(exit, onChange)
        }
    }
    Option("NFC tag", "Unlock by scanning an NFC tag or card.", way == Way.Tag, {
        choose(Way.Tag) { DraftExit(ExitHow.Tag(""), opens, null) }
    }) {
        Controls {
            TagSetup((exit?.how as? ExitHow.Tag)?.id.orEmpty()) { onChange(exit?.copy(how = ExitHow.Tag(it))) }
            Quiet("An NFC tag adds physical friction, not security—tag IDs can be cloned to writable tags.")
            OpensFor(exit, onChange)
            CapControls(exit, onChange)
        }
    }
    Option("Earn time", "Unlock after spending time in another app.", way == Way.Earn, {
        choose(Way.Earn) { DraftExit(ExitHow.Earn(emptyList(), emptyList(), 30u), opens, null) }
    }) {
        Controls {
            val how = exit?.how as? ExitHow.Earn ?: return@Controls
            Column {
                for (category in how.categories) {
                    Text(categoryName(category).replaceFirstChar(Char::uppercase), style = KilljoyType.body, color = colors.ink, modifier = Modifier.padding(vertical = 8.dp))
                }
                for (app in how.apps) AppRow(app)
                val empty = how.apps.isEmpty() && how.categories.isEmpty()
                if (empty) Quiet("None selected.", Modifier.padding(vertical = 6.dp))
                TextAction(if (empty) "Select earning apps" else "Edit", onClick = onPickEarners)
            }
            Quiet("Required time")
            Stepper(
                value = how.minutes.toInt(),
                range = 5..600,
                step = { if (it < 60) 5 else 15 },
                label = { duration(it * 60L) },
            ) { onChange(exit.copy(how = how.copy(minutes = it.toUInt()))) }
            OpensFor(exit, onChange)
            Quiet("Once per day. Reaching the target in any selected app earns the unlock.")
        }
    }
    val approvers = remember { availableApprovers() }
    Option("Ask someone first", "An agent, app, or another person approves a temporary unlock.", way == Way.Approval, {
        val first = approvers.firstOrNull()?.approver ?: ApproverView.Client("")
        choose(Way.Approval) { DraftExit(ExitHow.Approval(first, null), opens, ExitCap(2u, CapPer.DAY)) }
    }) {
        Controls {
            val how = exit?.how as? ExitHow.Approval ?: return@Controls
            Quiet("Who approves")
            if (approvers.isEmpty()) {
                Quiet("Admit an agent/app or invite another person on your account first.")
            } else {
                ChipRow {
                    for (choice in approvers) {
                        Chip(choice.label, how.approver == choice.approver) {
                            onChange(exit.copy(how = how.copy(approver = choice.approver)))
                        }
                    }
                }
            }
            Quiet("Condition (optional, shown to the approver)")
            OutlinedTextField(
                value = how.condition.orEmpty(),
                onValueChange = { text ->
                    val trimmed = text.take(500)
                    onChange(exit.copy(how = how.copy(condition = trimmed.ifEmpty { null })))
                },
                placeholder = { Text("e.g. Show 500 words written today", style = KilljoyType.small, color = colors.soft) },
                modifier = Modifier.fillMaxWidth(),
                singleLine = false,
                maxLines = 3,
            )
            OpensFor(exit, onChange)
            CapControls(exit, onChange)
        }
    }
}

@Composable
private fun Controls(content: @Composable () -> Unit) {
    Column(Modifier.padding(bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) { content() }
}

/** How long each use opens the rule for. */
@Composable
private fun OpensFor(exit: DraftExit?, onChange: (DraftExit?) -> Unit) {
    Quiet("Unlock duration")
    ChipRow {
        for (minutes in listOf(5, 10, 15, 30, 60)) {
            Chip(duration(minutes * 60L), exit?.opensMinutes?.toInt() == minutes) { onChange(exit?.copy(opensMinutes = minutes.toUInt())) }
        }
    }
}

/** An optional limit on how often a way through can be used. */
@Composable
private fun CapControls(exit: DraftExit?, onChange: (DraftExit?) -> Unit) {
    val cap = exit?.cap
    Quiet("Usage limit")
    ChipRow {
        Chip("Unlimited", cap == null) { onChange(exit?.copy(cap = null)) }
        Chip("Limited", cap != null) { if (cap == null) onChange(exit?.copy(cap = defaultCap)) }
    }
    if (cap != null) {
        Stepper(cap.count.toInt(), 1..20, label = { if (it == 1) "Once" else "$it times" }) {
            onChange(exit.copy(cap = cap.copy(count = it.toUInt())))
        }
        ChipRow {
            Chip("per day", cap.per == CapPer.DAY) { onChange(exit.copy(cap = cap.copy(per = CapPer.DAY))) }
            Chip("per week", cap.per == CapPer.WEEK) { onChange(exit.copy(cap = cap.copy(per = CapPer.WEEK))) }
        }
    }
}

/** Calls [onTag] with the id of each NFC tag held to the phone while this is on screen. */
@Composable
fun TagReader(onTag: (String) -> Unit) {
    val activity = LocalActivity.current ?: return
    // The listener outlives any one composition, so it calls whichever [onTag] is current.
    val current by rememberUpdatedState(onTag)
    LifecycleResumeEffect(activity) {
        Tags.listen(activity) { current(it) }
        onPauseOrDispose { Tags.stop(activity) }
    }
}

/**
 * Chooses the tag a rule opens with. The tag is read twice: some cards give
 * a different id every time, and a rule made with one could never be opened.
 */
@Composable
private fun TagSetup(id: String, onId: (String) -> Unit) {
    val context = LocalContext.current
    var first by remember { mutableStateOf<String?>(null) }
    var changed by remember { mutableStateOf(false) }
    when {
        !Tags.available(context) -> Quiet("This phone doesn't support NFC.")
        id.isNotEmpty() -> {
            Text("NFC tag saved.", style = KilljoyType.body, color = colors.ink)
            TextAction("Change tag") {
                first = null
                onId("")
            }
        }
        !Tags.enabled(context) -> {
            Quiet("NFC is turned off.")
            TextAction("Enable NFC") { context.startActivity(Intent(Settings.ACTION_NFC_SETTINGS)) }
        }
        else -> {
            TagReader { read ->
                val earlier = first
                when {
                    earlier == null -> {
                        first = read
                        changed = false
                    }
                    earlier == read -> onId(read)
                    else -> {
                        first = null
                        changed = true
                    }
                }
            }
            Text(
                when {
                    first != null -> "Tag detected. Move it away, then tap it once more to verify."
                    changed -> "Tag ID changed between scans, so it can't be used. Some cards randomize their ID—try a different tag."
                    else -> "Hold this phone to an NFC tag or card."
                },
                style = KilljoyType.body,
                color = if (changed && first == null) colors.pink else colors.ink,
            )
        }
    }
}
