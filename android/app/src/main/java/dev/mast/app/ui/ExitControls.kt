package dev.mast.app.ui

import android.content.Intent
import android.provider.Settings
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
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
import dev.mast.app.platform.Tags
import uniffi.mast_ffi.CapPer
import uniffi.mast_ffi.DraftExit
import uniffi.mast_ffi.ExitCap
import uniffi.mast_ffi.ExitHow

/**
 * The ways through the editor offers. Passes and a wait are the same thing
 * in the rule, an ask on the block screen: a pass opens at once and is
 * counted, a wait opens later.
 */
private enum class Way { None, Passes, Wait, Tag, Earn }

private fun wayOf(exit: DraftExit?): Way = when (val how = exit?.how) {
    null -> Way.None
    is ExitHow.Ask -> if (how.waitMinutes == 0u) Way.Passes else Way.Wait
    is ExitHow.Tag -> Way.Tag
    is ExitHow.Earn -> Way.Earn
}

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

    Heading("A way through")
    Text(
        "A block holds until it's removed. A way through opens it for a short while without removing it, on terms you set now and can't change later.",
        style = MastType.small,
        color = colors.fog,
    )
    Gap(4.dp)
    Option("None", "It holds, whatever you want in the moment.", way == Way.None, { choose(Way.None) { null } })
    Option("Passes", "A few times a day or a week, it opens when you ask.", way == Way.Passes, {
        choose(Way.Passes) { DraftExit(ExitHow.Ask(0u), opens, defaultCap) }
    }) {
        Controls {
            val cap = exit?.cap ?: defaultCap
            Stepper(cap.count.toInt(), 1..20, label = { if (it == 1) "1 pass" else "$it passes" }) {
                onChange(exit?.copy(cap = cap.copy(count = it.toUInt())))
            }
            ChipRow {
                Chip("a day", cap.per == CapPer.DAY) { onChange(exit?.copy(cap = cap.copy(per = CapPer.DAY))) }
                Chip("a week", cap.per == CapPer.WEEK) { onChange(exit?.copy(cap = cap.copy(per = CapPer.WEEK))) }
            }
            OpensFor(exit, onChange)
        }
    }
    Option("Ask, then wait", "It opens a while after you ask, so there's time to change your mind.", way == Way.Wait, {
        choose(Way.Wait) { DraftExit(ExitHow.Ask(20u), opens, null) }
    }) {
        Controls {
            val wait = (exit?.how as? ExitHow.Ask)?.waitMinutes?.toInt() ?: 20
            Quiet("The wait")
            ChipRow {
                for (minutes in listOf(5, 10, 20, 30, 60, 120)) {
                    Chip(duration(minutes * 60L), wait == minutes) { onChange(exit?.copy(how = ExitHow.Ask(minutes.toUInt()))) }
                }
            }
            OpensFor(exit, onChange)
            CapControls(exit, onChange)
        }
    }
    Option("Scan a tag", "It opens when you hold the phone to an NFC tag or card you keep somewhere out of the way.", way == Way.Tag, {
        choose(Way.Tag) { DraftExit(ExitHow.Tag(""), opens, null) }
    }) {
        Controls {
            TagSetup((exit?.how as? ExitHow.Tag)?.id.orEmpty()) { onChange(exit?.copy(how = ExitHow.Tag(it))) }
            Quiet("A tag slows you down; it doesn't lock you out. Anyone can copy it onto a writable tag, so what it adds is the walk to where you keep it.")
            OpensFor(exit, onChange)
            CapControls(exit, onChange)
        }
    }
    Option("Earn it", "Time in an app you choose, such as a reading app, earns time here, to use when you want it.", way == Way.Earn, {
        choose(Way.Earn) { DraftExit(ExitHow.Earn(emptyList(), emptyList(), 30u), opens, null) }
    }) {
        Controls {
            val how = exit?.how as? ExitHow.Earn ?: return@Controls
            Column {
                for (category in how.categories) {
                    Text(categoryName(category).replaceFirstChar(Char::uppercase), style = MastType.body, color = colors.ink, modifier = Modifier.padding(vertical = 8.dp))
                }
                for (app in how.apps) AppRow(app)
                val empty = how.apps.isEmpty() && how.categories.isEmpty()
                if (empty) Quiet("Nothing chosen yet.", Modifier.padding(vertical = 6.dp))
                TextAction(if (empty) "Choose what earns it" else "Change", onClick = onPickEarners)
            }
            Quiet("Time it takes")
            Stepper(
                value = how.minutes.toInt(),
                range = 5..600,
                step = { if (it < 60) 5 else 15 },
                label = { duration(it * 60L) },
            ) { onChange(exit.copy(how = how.copy(minutes = it.toUInt()))) }
            OpensFor(exit, onChange)
            Quiet("Once a day. With more than one chosen, any one of them reaching the time earns it.")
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
    Quiet("Opens for")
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
    Quiet("How often")
    ChipRow {
        Chip("As often as you like", cap == null) { onChange(exit?.copy(cap = null)) }
        Chip("Capped", cap != null) { if (cap == null) onChange(exit?.copy(cap = defaultCap)) }
    }
    if (cap != null) {
        Stepper(cap.count.toInt(), 1..20, label = { if (it == 1) "Once" else "$it times" }) {
            onChange(exit.copy(cap = cap.copy(count = it.toUInt())))
        }
        ChipRow {
            Chip("a day", cap.per == CapPer.DAY) { onChange(exit.copy(cap = cap.copy(per = CapPer.DAY))) }
            Chip("a week", cap.per == CapPer.WEEK) { onChange(exit.copy(cap = cap.copy(per = CapPer.WEEK))) }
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
        !Tags.available(context) -> Quiet("This phone can't read NFC tags.")
        id.isNotEmpty() -> {
            Text("Tag saved.", style = MastType.body, color = colors.ink)
            TextAction("Use a different tag") {
                first = null
                onId("")
            }
        }
        !Tags.enabled(context) -> {
            Quiet("NFC is off.")
            TextAction("Turn it on") { context.startActivity(Intent(Settings.ACTION_NFC_SETTINGS)) }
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
                    first != null -> "Got it. Take it away, then hold it there once more to check."
                    changed -> "That gave a different answer the second time, so it can't be used: some cards change theirs every time. Try another tag."
                    else -> "Hold the phone to the tag now. Any NFC tag or card will do."
                },
                style = MastType.body,
                color = if (changed && first == null) colors.flare else colors.ink,
            )
        }
    }
}
