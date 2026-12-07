package dev.mast.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Apps
import uniffi.mast_ffi.DeviceException
import uniffi.mast_ffi.DraftAction
import uniffi.mast_ffi.CapPer
import uniffi.mast_ffi.DraftExit
import uniffi.mast_ffi.DraftSchedule
import uniffi.mast_ffi.ExitCap
import uniffi.mast_ffi.ExitHow
import uniffi.mast_ffi.Limit
import uniffi.mast_ffi.Per
import uniffi.mast_ffi.RuleDraft

@Composable
fun RulesScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Mast.revision.collectAsState()
    val read = rememberPolled(5_000, revision) { now -> Mast.device.rules(now) to Names.read() }
    val list = read?.first
    val names = read?.second ?: Names.nobody
    val now = rememberNow(30_000)
    val words = remember { RuleWords { Apps.label(context, it) } }
    Page(
        title = "Rules",
        footer = { PrimaryButton("New rule") { nav.go(Route.NewRule) } },
    ) {
        if (list == null) return@Page
        if (list.isEmpty()) {
            Text(
                "Nothing is limited yet. A rule starts the moment you add it, and is deliberately slower to take away.",
                style = MastType.body,
                color = colors.fog,
            )
            return@Page
        }
        // A rule waiting to be accepted doesn't count yet, wherever else it would go; yours to accept come first.
        val accepting = list.filter { it.awaitingAcceptance }.sortedByDescending { it.awaitingYou }
        val counted = list.filter { !it.awaitingAcceptance && it.subjectId == null }
        // Rules about someone else hold or not for them, not for this phone.
        val others = list.filter { !it.awaitingAcceptance && it.subjectId != null }
        val leaving = counted.filter { it.retiringAt != null || it.retiringPendingSync || it.retiringNeedsApproval }
        val staying = counted.filter { it.retiringAt == null && !it.retiringPendingSync && !it.retiringNeedsApproval }
        val groups = listOf(
            "Waiting to be accepted" to accepting,
            "Holding now" to staying.filter { !it.draft.allow && it.inForce },
            "Not holding now" to staying.filter { !it.draft.allow && !it.inForce },
            "Always open" to staying.filter { it.draft.allow },
            "Being removed" to leaving,
            "About someone else" to others,
        )
        var first = true
        for ((name, group) in groups) {
            if (group.isEmpty()) continue
            if (first) Text(name, style = MastType.title, color = colors.ink, modifier = Modifier.padding(bottom = 10.dp)) else Heading(name)
            first = false
            for (rule in group) RuleRow(rule, words, now, showSentence = true, names = names) { nav.go(Route.Rule(rule.id)) }
        }
    }
}

private const val DAY_MS = 86_400_000uL
private const val HOUR_MS = 3_600_000uL

/** A rule with nothing chosen yet. */
fun blankDraft() = RuleDraft(
    name = "", allow = false, apps = emptyList(), categories = emptyList(), sites = emptyList(), everythingExcept = false,
    limit = null, limitHereOnly = false, schedules = emptyList(), until = null, action = DraftAction.Block(close = false),
    retireDelayMs = 0uL, keepUntil = null, dayStarts = DAY_STARTS.toUShort(), exit = null,
)

fun everyDay(start: Int, end: Int) = DraftSchedule(byteArrayOf(), start.toUShort(), end.toUShort())

private val weekdays = byteArrayOf(1, 2, 3, 4, 5)

/** A way to start a rule: a name, what it is for, and the choices it begins with. */
private class Template(val title: String, val detail: String, val route: () -> Route)

private val distractions = listOf("social", "video", "games", "news", "shopping")

private val templates = listOf(
    Template("Daily limit", "So much time a day on some apps, then they're blocked until tomorrow.") {
        Route.Editor(
            "Daily limit",
            blankDraft().copy(categories = listOf("social", "video"), limit = Limit.Time(45u, Per.Day), retireDelayMs = DAY_MS),
        )
    },
    Template("Bedtime", "The phone locks overnight, apart from the apps you pick.") {
        Route.Editor(
            "Bedtime",
            blankDraft().copy(
                name = "Bedtime", everythingExcept = true, schedules = listOf(everyDay(22 * 60 + 30, 6 * 60 + 30)),
                action = DraftAction.LockOut(allow = emptyList(), screenOff = true), retireDelayMs = DAY_MS,
            ),
        )
    },
    Template("Focus session", "Distractions off for the next while. It can't be ended early.") {
        Route.Editor("Focus session", blankDraft().copy(name = "Focus", categories = distractions), forMinutes = 50)
    },
    Template("Lock this phone", "Everything off until a time you choose.") {
        Route.Editor(
            "Lock this phone",
            blankDraft().copy(everythingExcept = true, action = DraftAction.LockOut(allow = emptyList(), screenOff = true)),
            forMinutes = 60,
        )
    },
    Template("Work hours", "Some apps blocked during set hours on set days.") {
        Route.Editor(
            "Work hours",
            blankDraft().copy(
                name = "Work hours", categories = distractions,
                schedules = listOf(DraftSchedule(weekdays, (9 * 60).toUShort(), (17 * 60).toUShort())), retireDelayMs = DAY_MS,
            ),
        )
    },
    Template("Fewer opens", "Only so many opens an hour or a day, to break the checking habit.") {
        Route.Editor("Fewer opens", blankDraft().copy(categories = listOf("social"), limit = Limit.Opens(5u, Per.Day), retireDelayMs = DAY_MS))
    },
    Template("Fewer pickups", "After so many pickups of this phone in a day, distractions are blocked.") {
        Route.Editor("Fewer pickups", blankDraft().copy(categories = distractions, limit = Limit.Unlocks(60u, Per.Day), retireDelayMs = DAY_MS))
    },
    Template("Earn it", "Blocked until you've spent time in an app you choose, such as a reading app.") {
        Route.Editor(
            "Earn it",
            blankDraft().copy(
                categories = listOf("social", "video"), retireDelayMs = DAY_MS,
                exit = DraftExit(ExitHow.Earn(apps = emptyList(), categories = emptyList(), minutes = 30u), opensMinutes = 30u, cap = null),
            ),
        )
    },
    Template("Block with passes", "Off all the time, with a few short passes a week for when you need it.") {
        Route.Editor(
            "Block with passes",
            blankDraft().copy(
                categories = listOf("social"), retireDelayMs = DAY_MS,
                exit = DraftExit(ExitHow.Ask(waitMinutes = 0u), opensMinutes = 15u, cap = ExitCap(3u, CapPer.WEEK)),
            ),
        )
    },
    Template("Pause before opening", "A short wait every time, long enough to change your mind.") {
        Route.Editor("Pause before opening", blankDraft().copy(categories = listOf("social"), action = DraftAction.Wait(15u), retireDelayMs = HOUR_MS))
    },
    Template("Ask what for", "You say why you're opening an app before it opens.") {
        Route.Editor("Ask what for", blankDraft().copy(categories = listOf("social"), action = DraftAction.Intent, retireDelayMs = HOUR_MS))
    },
    Template("Block", "Apps that are simply off, all the time.") {
        Route.Editor("Block", blankDraft().copy(retireDelayMs = DAY_MS))
    },
    Template("Always open", "Apps that stay open whatever else is blocked.") {
        Route.Editor("Always open", blankDraft().copy(allow = true))
    },
    Template("Start from nothing", "Every choice, set by you.") { Route.Editor("New rule", blankDraft()) },
    Template("Write it as JSON", "Anything the rule model can say, for rules these screens can't make.") { Route.Json },
)

@Composable
fun NewRuleScreen(nav: Nav) {
    Page(title = "New rule", onBack = nav::back) {
        Text("Start from one of these. Everything in it can be changed before the rule starts.", style = MastType.body, color = colors.fog)
        Gap(12.dp)
        for (template in templates) {
            Column(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .clickable(role = Role.Button) { nav.go(template.route()) }
                    .padding(vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(template.title, style = MastType.title, color = colors.ink)
                Quiet(template.detail)
            }
        }
    }
}

/** The fields the core fills in itself, left out of the starter. */
private val filledIn = listOf("id", "owner", "subject")

/** A real rule to start typing from: the core's own JSON for a small example. */
private fun starterJson(): String = try {
    Mast.device.preview(
        blankDraft().copy(
            name = "No video on weekday mornings", categories = listOf("video"),
            schedules = listOf(DraftSchedule(weekdays, (6 * 60).toUShort(), (12 * 60).toUShort())), retireDelayMs = HOUR_MS,
        ),
        System.currentTimeMillis(),
    ).lines().filterNot { line -> filledIn.any { line.trimStart().startsWith("\"$it\":") } }.joinToString("\n")
} catch (_: DeviceException) {
    "{}"
}

/** A rule typed as JSON. The core checks it and says what is wrong in its own words. */
@Composable
fun JsonRuleScreen(nav: Nav) {
    var text by rememberSaveable { mutableStateOf(starterJson()) }
    var error by remember { mutableStateOf<String?>(null) }
    Page(
        title = "Rule as JSON",
        onBack = nav::back,
        footer = {
            error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
            HoldButton("Hold to start") {
                try {
                    val id = Mast.device.addRuleJson(text, System.currentTimeMillis())
                    Mast.rulesChanged()
                    MastApp.enforcer.recheck()
                    nav.reset(Route.Rules, Route.Rule(id))
                } catch (problem: DeviceException) {
                    error = problem.message
                }
            }
        },
    ) {
        Text(
            "The format is in docs/protocol.md. The id and owner are filled in for you. Once started, a rule can't be edited, only removed on its own terms.",
            style = MastType.small,
            color = colors.fog,
        )
        Gap(16.dp)
        OutlinedTextField(
            value = text,
            onValueChange = {
                text = it
                error = null
            },
            label = { Text("The rule as JSON") },
            textStyle = MastType.small.copy(fontFamily = FontFamily.Monospace, fontSize = 13.sp),
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false),
            modifier = Modifier.fillMaxWidth().heightIn(min = 280.dp),
        )
    }
}
