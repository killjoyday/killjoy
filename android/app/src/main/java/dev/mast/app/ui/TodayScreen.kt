package dev.mast.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.unit.dp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Apps
import dev.mast.app.platform.Requirement
import uniffi.mast_ffi.DayStats
import uniffi.mast_ffi.DayTotal
import uniffi.mast_ffi.Limit
import uniffi.mast_ffi.RuleView

/** Everything the Today screen shows, read from the core in one go. */
private class TodayData(val day: DayStats, val week: List<DayTotal>, val rules: List<RuleView>, val isToday: Boolean)

@Composable
fun TodayScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Mast.revision.collectAsState()
    // A past day someone picked from the week, as a time inside it; null is today.
    var picked by rememberSaveable { mutableStateOf<Long?>(null) }
    val data = rememberPolled(5_000, revision, picked) { now ->
        val device = Mast.device
        val week = device.dailyTotals(null, 7u, now)
        val at = picked?.takeIf { it < (week.lastOrNull()?.start ?: 0) }
        TodayData(device.day(at ?: now), week, device.rules(now), at == null)
    }
    val now = rememberNow(30_000)
    val words = remember { RuleWords { Apps.label(context, it) } }

    Page {
        if (data == null) return@Page
        val day = data.day
        Gap(20.dp)
        Quiet(if (data.isToday) longDate(dateOf(day.start)) else longDate(dateOf(day.start)))
        TotalFigure(day.totalSeconds.toLong())
        Text(daySentence(day, data.isToday), style = MastType.body, color = colors.ink)
        Gap(24.dp)
        DayLine(day, if (data.isToday) bands(data.rules, day.start, day.end) else emptyList(), now.takeIf { data.isToday })
        Gap(20.dp)
        WeekBars(data.week, selected = day.start) { total ->
            picked = if (total.start == data.week.last().start) null else total.start + 60_000
        }
        if (!data.isToday) {
            TextAction("Back to today") { picked = null }
        }

        if (data.isToday) {
            val missing = remember(now) { Requirement.missing(context) }
            if (Requirement.Accessibility in missing) {
                Notice(
                    "Rules aren't being enforced",
                    "The accessibility service is off, so Mast can't see which app is open or step in.",
                    "Turn it on",
                ) { context.startActivity(Requirement.Accessibility.settingsIntent(context)) }
            }
            TodayRules(nav, data.rules, words, now)
        }

        if (day.apps.isNotEmpty()) {
            Heading(if (data.isToday) "Most used today" else "Most used")
            var all by rememberSaveable(day.start) { mutableStateOf(false) }
            val most = day.apps.first().seconds.toFloat().coerceAtLeast(1f)
            for (stats in if (all) day.apps else day.apps.take(5)) {
                val detail = listOfNotNull(
                    stats.opens.takeIf { it > 0u }?.let { if (it == 1u) "1 open" else "$it opens" },
                    stats.notifications.takeIf { it > 0u }?.let { if (it == 1u) "1 notification" else "$it notifications" },
                ).joinToString(", ").ifEmpty { null }
                Column(Modifier.clip(RoundedCornerShape(12.dp)).clickable(role = Role.Button) { nav.go(Route.App(stats.app)) }) {
                    AppRow(stats.app, detail = detail) {
                        Text(duration(stats.seconds.toLong()), style = MastType.number, color = colors.ink)
                    }
                    ShareBar(stats.seconds.toFloat() / most, Modifier.padding(start = 50.dp, bottom = 6.dp))
                }
            }
            if (day.apps.size > 5 && !all) TextAction("All ${day.apps.size} apps") { all = true }
        } else if (data.isToday) {
            Heading("Nothing counted yet")
            Text(
                if (Requirement.UsageAccess.isGranted(context)) {
                    "Usage shows here as you use the phone. Earlier days are filled in from Android's own records within a minute."
                } else {
                    "Usage shows here as you use the phone."
                },
                style = MastType.body,
                color = colors.fog,
            )
        }
    }
}

/** The day's total, set large and condensed: "2 h 14 min". */
@Composable
private fun TotalFigure(seconds: Long) {
    val hours = seconds / 3600
    val minutes = seconds % 3600 / 60
    val spoken = duration(seconds)
    Row(
        Modifier.padding(top = 2.dp, bottom = 4.dp).clearAndSetSemantics {
            contentDescription = spoken
            heading()
        },
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.Bottom,
    ) {
        if (hours > 0) {
            Text("$hours", style = MastType.figure, color = colors.ink, modifier = Modifier.alignByBaseline())
            Text("h", style = MastType.figureUnit, color = colors.fog, modifier = Modifier.alignByBaseline().padding(end = 8.dp))
        }
        Text("$minutes", style = MastType.figure, color = colors.ink, modifier = Modifier.alignByBaseline())
        Text("min", style = MastType.figureUnit, color = colors.fog, modifier = Modifier.alignByBaseline())
    }
}

private fun daySentence(day: DayStats, today: Boolean): String {
    val unlocks = day.unlocks.toInt()
    val notifications = day.notifications.toInt()
    val picked = when (unlocks) {
        0 -> null
        1 -> "Picked up once"
        else -> "Picked up $unlocks times"
    }
    val notified = when (notifications) {
        0 -> null
        1 -> "1 notification"
        else -> "$notifications notifications"
    }
    return when {
        picked != null && notified != null -> "$picked, $notified."
        picked != null -> "$picked."
        notified != null -> "${notified.replaceFirstChar(Char::uppercase)}."
        day.totalSeconds == 0u && today -> "On the phone today, so far."
        else -> "On the phone${if (today) " today, so far" else ""}."
    }
}

/** The rules as they stand right now: what is holding, how close limits are, what starts next. */
@Composable
private fun TodayRules(nav: Nav, rules: List<RuleView>, words: RuleWords, now: Long) {
    val blocks = rules.filter { !it.draft.allow }
    if (blocks.isEmpty()) {
        Heading("No rules yet")
        Text(
            "A rule is a decision you make now and Mast holds you to later: a daily limit, a bedtime, an hour of focus.",
            style = MastType.body,
            color = colors.fog,
        )
        Gap(16.dp)
        PrimaryButton("Add your first rule") { nav.go(Route.NewRule) }
        return
    }
    val holding = blocks.filter { it.inForce }
    val waiting = blocks.filter { !it.inForce }
    if (holding.isNotEmpty()) {
        Heading("Holding now")
        for (rule in holding) RuleRow(rule, words, now) { nav.go(Route.Rule(rule.id)) }
    }
    if (waiting.isNotEmpty()) {
        Heading(if (holding.isEmpty()) "Your rules" else "Not holding")
        for (rule in waiting) RuleRow(rule, words, now) { nav.go(Route.Rule(rule.id)) }
    }
}

/** Where a rule stands, in a few words, and whether those words deserve the holding colour. */
fun ruleStatus(rule: RuleView, now: Long): Pair<String, Boolean> {
    val retiring = rule.retiringAt
    if (rule.draft.allow) return (retiring?.let { "Removed ${atTime(it, now)}" } ?: "") to false
    val progress = rule.progress
    val used = when (val limit = rule.draft.limit) {
        null -> null
        is Limit.Time -> progress?.let { "${duration(it.value.toLong())} of ${duration(it.limit.toLong())}" }
        is Limit.Opens -> progress?.let { "${it.value.toInt()} of ${it.limit.toInt()} opens" }
    }
    val until = rule.inForceUntil
    val next = rule.nextStart
    val ends = rule.draft.until
    val state = when {
        rule.inForce && ends != null -> "${timeLeft(ends - now)} left"
        retiring != null && rule.inForce -> "holding until it's removed ${atTime(retiring, now)}"
        retiring != null -> "removed ${atTime(retiring, now)}"
        rule.inForce && until != null -> "until ${dayAndClock(until, now)}"
        rule.inForce && used != null -> "limit reached"
        rule.inForce -> "holding"
        used != null -> null
        next != null -> "starts ${dayAndClock(next, now)}"
        else -> "not holding now"
    }
    return listOfNotNull(used, state).joinToString(", ").replaceFirstChar(Char::uppercase) to rule.inForce
}

@Composable
fun RuleRow(rule: RuleView, words: RuleWords, now: Long, showSentence: Boolean = false, onClick: () -> Unit) {
    val (status, holding) = ruleStatus(rule, now)
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(words.title(rule.draft, now), style = MastType.strong, color = colors.ink)
        if (showSentence) Quiet(words.sentence(rule.draft, now))
        if (status.isNotEmpty()) Text(status, style = MastType.small, color = if (holding) colors.brass else colors.fog)
        rule.progress?.let { progress ->
            Meter(
                (progress.value / progress.limit).toFloat(),
                Modifier.padding(top = 5.dp),
                color = if (rule.inForce) colors.brass else colors.tide,
            )
        }
    }
}

/** Something wrong that the person can fix, said once, with the way to fix it. */
@Composable
fun Notice(title: String, detail: String, action: String, color: Color = colors.flare, onClick: () -> Unit) {
    Column(Modifier.padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(title, style = MastType.strong, color = color)
        Text(detail, style = MastType.small, color = colors.ink)
        TextAction(action, onClick = onClick)
    }
}
