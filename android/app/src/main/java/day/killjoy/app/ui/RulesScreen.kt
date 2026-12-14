package day.killjoy.app.ui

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
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Apps
import uniffi.killjoy_ffi.CapPer
import uniffi.killjoy_ffi.DeviceException
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.DraftExit
import uniffi.killjoy_ffi.DraftFocus
import uniffi.killjoy_ffi.DraftPlace
import uniffi.killjoy_ffi.DraftSchedule
import uniffi.killjoy_ffi.ExitCap
import uniffi.killjoy_ffi.ExitHow
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.Per
import uniffi.killjoy_ffi.RuleDraft

@Composable
fun RulesScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    val read = rememberPolled(5_000, revision) { now ->
        val rules = Killjoy.device.rules(now)
        val names = Names.read()
        val devices = runCatching { Killjoy.device.devices() }.getOrDefault(emptyList())
        Triple(rules, names, devices)
    }
    val list = read?.first
    val names = read?.second ?: Names.nobody
    val devices = read?.third.orEmpty()
    val now = rememberNow(30_000)
    val words = remember(devices) {
        val byId = devices.associate { it.id to it.name.ifBlank { it.id.take(10) } }
        val meId = devices.firstOrNull { it.thisDevice }?.id
        RuleWords(deviceName = { byId[it] }, thisDeviceId = meId) { Apps.label(context, it) }
    }
    Page(
        title = "Rules",
        footer = { PrimaryButton("New rule") { nav.go(Route.NewRule) } },
    ) {
        if (list == null) {
            Quiet("Loading rules…")
            return@Page
        }
        if (list.isEmpty()) {
            Stamp(48.dp)
            Gap(12.dp)
            Text(
                "No rules yet. Try a daily limit or a bedtime. You’ll see exactly when it can end before you start.",
                style = KilljoyType.body,
                color = colors.soft,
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
            "Awaiting acceptance" to accepting,
            "Active" to staying.filter { !it.draft.allow && it.inForce },
            "Inactive" to staying.filter { !it.draft.allow && !it.inForce },
            "Always allowed" to staying.filter { it.draft.allow },
            "Removing" to leaving,
            "For someone else" to others,
        )
        var first = true
        for ((name, group) in groups) {
            if (group.isEmpty()) continue
            if (first) Text(name, style = KilljoyType.title, color = colors.ink, modifier = Modifier.padding(bottom = 10.dp)) else Heading(name)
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
    Template("Daily limit", "Limit daily time for selected apps or sites.") {
        Route.Editor(
            "Daily limit",
            blankDraft().copy(categories = listOf("social", "video"), limit = Limit.Time(45u, Per.Day), retireDelayMs = DAY_MS),
        )
    },
    Template("Bedtime", "Lock the phone overnight except allowed apps.") {
        Route.Editor(
            "Bedtime",
            blankDraft().copy(
                name = "Bedtime", everythingExcept = true, schedules = listOf(everyDay(22 * 60 + 30, 6 * 60 + 30)),
                action = DraftAction.LockOut(allow = emptyList(), screenOff = true), retireDelayMs = DAY_MS,
            ),
        )
    },
    Template("Focus session", "Block distractions for a set time, with no early exit.") {
        Route.Editor("Focus session", blankDraft().copy(name = "Focus", categories = distractions), forMinutes = 50)
    },
    Template("Lock phone", "Lock the phone until a chosen time.") {
        Route.Editor(
            "Lock phone",
            blankDraft().copy(everythingExcept = true, action = DraftAction.LockOut(allow = emptyList(), screenOff = true)),
            forMinutes = 60,
        )
    },
    Template("Work hours", "Block selected apps during scheduled hours.") {
        Route.Editor(
            "Work hours",
            blankDraft().copy(
                name = "Work hours", categories = distractions,
                schedules = listOf(DraftSchedule(weekdays, (9 * 60).toUShort(), (17 * 60).toUShort())), retireDelayMs = DAY_MS,
            ),
        )
    },
    Template("Block at a place", "Block selected apps while at or away from a saved place.") {
        val firstPlace = runCatching { Killjoy.device.places().firstOrNull()?.name }.getOrNull().orEmpty()
        Route.Editor(
            "Block at a place",
            blankDraft().copy(
                categories = distractions,
                onlyPlace = DraftPlace(name = firstPlace, away = false, shared = false),
                retireDelayMs = DAY_MS,
            ),
        )
    },
    Template("Block during Do Not Disturb", "Block distractions automatically whenever Do Not Disturb is on.") {
        Route.Editor(
            "Do Not Disturb block",
            blankDraft().copy(
                name = "Do Not Disturb focus",
                categories = distractions,
                onlyFocus = DraftFocus.DND,
                retireDelayMs = HOUR_MS,
            ),
        )
    },
    Template("Limit opens", "Cap how many times selected apps can be opened per hour or day.") {
        Route.Editor("Limit opens", blankDraft().copy(categories = listOf("social"), limit = Limit.Opens(5u, Per.Day), retireDelayMs = DAY_MS))
    },
    Template("Limit pickups", "Block distractions after a set number of phone unlocks per day.") {
        Route.Editor("Limit pickups", blankDraft().copy(categories = distractions, limit = Limit.Unlocks(60u, Per.Day), retireDelayMs = DAY_MS))
    },
    Template("Earn time", "Unlock blocked apps after spending time in another app.") {
        Route.Editor(
            "Earn time",
            blankDraft().copy(
                categories = listOf("social", "video"), retireDelayMs = DAY_MS,
                exit = DraftExit(ExitHow.Earn(apps = emptyList(), categories = emptyList(), minutes = 30u), opensMinutes = 30u, cap = null),
            ),
        )
    },
    Template("Block with passes", "Block apps with a few short passes per week.") {
        Route.Editor(
            "Block with passes",
            blankDraft().copy(
                categories = listOf("social"), retireDelayMs = DAY_MS,
                exit = DraftExit(ExitHow.Ask(waitMinutes = 0u), opensMinutes = 15u, cap = ExitCap(3u, CapPer.WEEK)),
            ),
        )
    },
    Template("Pause before opening", "Add a short wait before selected apps open.") {
        Route.Editor("Pause before opening", blankDraft().copy(categories = listOf("social"), action = DraftAction.Wait(15u), retireDelayMs = HOUR_MS))
    },
    Template("Ask for a reason", "Prompt for a reason before opening selected apps.") {
        Route.Editor("Ask for a reason", blankDraft().copy(categories = listOf("social"), action = DraftAction.Intent, retireDelayMs = HOUR_MS))
    },
    Template("Always block", "Block selected apps and sites all the time.") {
        Route.Editor("Always block", blankDraft().copy(retireDelayMs = DAY_MS))
    },
    Template("Always allowed", "Keep selected apps open regardless of other rules.") {
        Route.Editor("Always allowed", blankDraft().copy(allow = true))
    },
    Template("Custom rule", "Configure every option yourself.") { Route.Editor("New rule", blankDraft()) },
    Template("JSON rule", "Write a rule directly in JSON for options not in the editor.") { Route.Json },
)

@Composable
fun NewRuleScreen(nav: Nav) {
    Page(title = "New rule", onBack = nav::back) {
        Text("Choose a starting point, and change anything you like before it starts.", style = KilljoyType.body, color = colors.soft)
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
                Text(template.title, style = KilljoyType.title, color = colors.ink)
                Quiet(template.detail)
            }
        }
    }
}

/** The fields the core fills in itself, left out of the starter. */
private val filledIn = listOf("id", "owner", "subject")

/** A real rule to start typing from: the core's own JSON for a small example. */
private fun starterJson(): String = try {
    Killjoy.device.preview(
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
        title = "JSON rule",
        onBack = nav::back,
        footer = {
            error?.let { ErrorText(it, Modifier.padding(bottom = 12.dp)) }
            StartRuleButton {
                try {
                    val id = Killjoy.device.addRuleJson(text, System.currentTimeMillis())
                    Killjoy.rulesChanged()
                    KilljoyApp.enforcer.recheck()
                    val open = { nav.reset(Route.Rules, Route.Rule(id)) }
                    open
                } catch (problem: DeviceException) {
                    error = problem.message
                    null
                }
            }
        },
    ) {
        Text(
            "See docs/protocol.md for the schema. The id and owner fields are filled in automatically. Rules can't be edited after they start.",
            style = KilljoyType.small,
            color = colors.soft,
        )
        Gap(16.dp)
        OutlinedTextField(
            value = text,
            onValueChange = {
                text = it
                error = null
            },
            label = { Text("Rule JSON") },
            textStyle = KilljoyType.small.copy(fontFamily = FontFamily.Monospace, fontSize = 13.sp),
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false),
            modifier = Modifier.fillMaxWidth().heightIn(min = 280.dp),
        )
    }
}
