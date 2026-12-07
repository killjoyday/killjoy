package dev.mast.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Apps
import uniffi.mast_ffi.AppUsageSummary
import uniffi.mast_ffi.DraftAction
import uniffi.mast_ffi.Limit
import uniffi.mast_ffi.Per
import uniffi.mast_ffi.Restriction
import uniffi.mast_ffi.RuleDraft
import uniffi.mast_ffi.RuleView

private class AppData(
    val usage: AppUsageSummary,
    val multiDevice: Boolean,
    val rules: List<RuleView>,
    val stopping: List<Restriction>,
)

/** Whether a rule's target names this app. Only for listing rules beside an app; the core decides what applies. */
private fun covers(draft: RuleDraft, app: String, category: String?): Boolean {
    val named = app in draft.apps || (category != null && category in draft.categories)
    return if (draft.everythingExcept) !named else named
}

/** One app: how much it is used across devices and per device, which rules cover it, and quick ways to add one. */
@Composable
fun AppDetail(nav: Nav, app: String) {
    val context = LocalContext.current
    val revision by Mast.revision.collectAsState()
    val data = rememberPolled(5_000, revision, app) { now ->
        val device = Mast.device
        val usage = device.appUsage(app, 7u, now)
        // This person's devices: another person's use isn't counted here.
        val devices = People.groups(device.status().personId, device.devices()).firstOrNull { it.you }?.devices.orEmpty()
        AppData(
            usage = usage,
            multiDevice = devices.size > 1 || usage.byDevice.size > 1,
            // Rules about someone else cover their use of the app, not this phone's.
            rules = device.rules(now).filter { it.subjectId == null && covers(it.draft, app, usage.category) },
            stopping = device.decide(app, null, now),
        )
    }
    val now = rememberNow(30_000)
    val words = remember { RuleWords { Apps.label(context, it) } }
    val name = Apps.label(context, app)

    Page(onBack = nav::back) {
        Row(Modifier.padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            AppIcon(app, 44.dp)
            Column {
                Text(name, style = MastType.headline, color = colors.ink)
                data?.usage?.category?.let { Quiet(categoryName(it).replaceFirstChar(Char::uppercase)) }
            }
        }
        if (data == null) return@Page
        val usage = data.usage
        val exempt = dev.mast.app.MastApp.enforcer.isExempt(app)
        // The rules holding it now, by the names the rows below use.
        val holding = data.stopping.map { stop ->
            data.rules.firstOrNull { it.id == stop.ruleId }?.let { words.title(it, now) } ?: stop.ruleName.ifBlank { "a rule" }
        }
        Gap(20.dp)
        Text(
            when {
                exempt -> "Always open. Mast never blocks this."
                holding.isNotEmpty() -> "Held now by ${joined(holding)}."
                else -> "Open now."
            },
            style = MastType.strong,
            color = if (holding.isNotEmpty() && !exempt) colors.brass else colors.fog,
        )
        Gap(12.dp)
        Fact(
            if (data.multiDevice) "Today (all devices)" else "Today",
            duration(usage.todaySeconds.toLong()),
            colors.ink,
        )
        if (data.multiDevice && usage.byDevice.isNotEmpty()) {
            for (dev in usage.byDevice) {
                val label = if (dev.thisDevice) "  This phone" else "  ${dev.deviceName}"
                Fact(label, duration(dev.seconds.toLong()))
            }
        }
        Fact("Opened", "${usage.opens} times")
        Fact("Notifications", "${usage.notifications}")
        val weekSeconds = usage.week.sumOf { it.seconds.toLong() }
        Fact("Last 7 days", duration(weekSeconds))
        Gap(16.dp)
        WeekBars(usage.week, selected = usage.week.lastOrNull()?.start)

        if (data.rules.isNotEmpty()) {
            Heading("Rules that cover it")
            for (rule in data.rules) RuleRow(rule, words, now, showSentence = true) { nav.go(Route.Rule(rule.id)) }
        }

        if (!exempt) {
            Heading("Add a rule for $name")
            val base = blankDraft().copy(apps = listOf(app))
            // A limit a little under what a usual day has been, so it bites without being a wall.
            val usual = (weekSeconds / 7 / 60).toInt()
            val suggested = when {
                usual >= 90 -> usual / 2 / 15 * 15
                usual >= 30 -> 30
                else -> 15
            }
            QuickRule("Limit to ${duration(suggested * 60L)} a day") {
                nav.go(Route.Editor("Daily limit", base.copy(limit = Limit.Time(suggested.toUInt(), Per.Day), retireDelayMs = 86_400_000uL)))
            }
            QuickRule("Pause before it opens") {
                nav.go(Route.Editor("Pause before opening", base.copy(action = DraftAction.Wait(15u), retireDelayMs = 3_600_000uL)))
            }
            QuickRule("Block it for the next hour") { nav.go(Route.Editor("Focus session", base, forMinutes = 60)) }
            QuickRule("Keep it always open") { nav.go(Route.Editor("Always open", base.copy(allow = true))) }
        }
    }
}

@Composable
private fun QuickRule(text: String, onClick: () -> Unit) {
    TextAction(text, onClick = onClick)
}
