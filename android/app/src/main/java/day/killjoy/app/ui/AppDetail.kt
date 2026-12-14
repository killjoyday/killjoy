package day.killjoy.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Apps
import day.killjoy.app.platform.Requirement
import uniffi.killjoy_ffi.AppUsageSummary
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.Per
import uniffi.killjoy_ffi.Restriction
import uniffi.killjoy_ffi.RuleDraft
import uniffi.killjoy_ffi.RuleView

private class AppData(
    val usage: AppUsageSummary,
    val multiDevice: Boolean,
    val rules: List<RuleView>,
    val stopping: List<Restriction>,
)

/**
 * Whether a rule's target names this app, or this site. Only for listing
 * rules beside it; the core decides what applies.
 */
private fun covers(draft: RuleDraft, subject: String, site: Boolean, category: String?): Boolean {
    val named = when {
        // A rule about a site covers what is under it: wikipedia.org covers en.wikipedia.org.
        site -> draft.sites.any { subject == it || subject.endsWith(".$it") }
        else -> subject in draft.apps
    } || (category != null && category in draft.categories)
    return if (draft.everythingExcept) !named else named
}

/** One app: how much it is used across devices and per device, which rules cover it, and quick ways to add one. */
@Composable
fun AppDetail(nav: Nav, app: String) = UsagePage(nav, app, site = false)

/** The same for one site, in whichever browsers it was open in. */
@Composable
fun SiteDetail(nav: Nav, site: String) = UsagePage(nav, site, site = true)

/** [subject] is an app's package, or with [site] a site's address. */
@Composable
private fun UsagePage(nav: Nav, subject: String, site: Boolean) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    val data = rememberPolled(5_000, revision, subject, site) { now ->
        val device = Killjoy.device
        val usage = if (site) device.siteUsage(subject, 7u, now) else device.appUsage(subject, 7u, now)
        // This person's devices: another person's use isn't counted here.
        val devices = People.groups(device.status().personId, device.devices()).firstOrNull { it.you }?.devices.orEmpty()
        AppData(
            usage = usage,
            multiDevice = devices.size > 1 || usage.byDevice.size > 1,
            // Rules about someone else cover their use of it, not this phone's.
            rules = device.rules(now).filter { it.subjectId == null && covers(it.draft, subject, site, usage.category) },
            // A site is asked about on its own: a rule about one browser doesn't hold it in another.
            stopping = if (site) device.decide(null, subject, now) else device.decide(subject, null, now),
        )
    }
    val now = rememberNow(30_000)
    val words = remember { RuleWords { Apps.label(context, it) } }
    val name = if (site) subject else Apps.label(context, subject)

    var askNotifications by remember { mutableStateOf(false) }
    if (askNotifications) {
        DisclosureDialog(
            requirement = Requirement.NotificationAccess,
            onAgree = {
                askNotifications = false
                openSettings(context, Requirement.NotificationAccess)
            },
            onDecline = { askNotifications = false },
        )
    }

    Page(onBack = nav::back) {
        if (site) {
            Column(Modifier.padding(top = 4.dp)) {
                Text(name, style = KilljoyType.headline, color = colors.ink)
                Quiet(siteNote(subject))
            }
        } else {
            Row(Modifier.padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                AppIcon(subject, 44.dp)
                Column {
                    Text(name, style = KilljoyType.headline, color = colors.ink)
                    data?.usage?.category?.let { Quiet(categoryName(it).replaceFirstChar(Char::uppercase)) }
                }
            }
        }
        if (data == null) return@Page
        val usage = data.usage
        val exempt = !site && day.killjoy.app.KilljoyApp.enforcer.isExempt(subject)
        // The rules holding it now, by the names the rows below use.
        val holding = data.stopping.map { stop ->
            data.rules.firstOrNull { it.id == stop.ruleId }?.let { words.title(it, now) } ?: stop.ruleName.ifBlank { "a rule" }
        }
        Gap(20.dp)
        if (holding.isNotEmpty() && !exempt) {
            HoldingTag("Active rules: ${joined(holding)}", style = KilljoyType.strong)
        } else {
            Text(
                if (exempt) "Always allowed. Killjoy never blocks this app." else "Not restricted.",
                style = KilljoyType.strong,
                color = colors.soft,
            )
        }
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
        Fact("Opened", if (usage.opens == 1u) "once" else "${usage.opens} times")
        // A site's notifications come through its browser, and are counted as the browser's.
        if (!site) {
            val counting = Requirement.NotificationAccess.isGranted(context)
            if (counting || usage.notifications > 0u) Fact("Notifications", "${usage.notifications}")
            if (!counting) {
                Quiet("Notification counting is off on this phone.")
                TextAction("Count notifications") { askNotifications = true }
            }
        }
        val weekSeconds = usage.week.sumOf { it.seconds.toLong() }
        Fact("Last 7 days", duration(weekSeconds))
        Gap(16.dp)
        WeekBars(usage.week, selected = usage.week.lastOrNull()?.start)

        if (usage.sites.isNotEmpty()) {
            Heading("Sites today")
            var all by rememberSaveable(subject) { mutableStateOf(false) }
            for (visited in if (all) usage.sites else usage.sites.take(SITES_SHOWN)) {
                SiteRow(visited) { nav.go(Route.Site(visited.domain)) }
            }
            if (usage.sites.size > SITES_SHOWN && !all) TextAction("All ${usage.sites.size} sites") { all = true }
        }

        if (data.rules.isNotEmpty()) {
            Heading("Matching rules")
            for (rule in data.rules) RuleRow(rule, words, now, showSentence = true) { nav.go(Route.Rule(rule.id)) }
        }

        if (!exempt) {
            Heading("Add a rule for $name")
            val base = if (site) blankDraft().copy(sites = listOf(subject)) else blankDraft().copy(apps = listOf(subject))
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
            QuickRule("Pause before opening") {
                nav.go(Route.Editor("Pause before opening", base.copy(action = DraftAction.Wait(15u), retireDelayMs = 3_600_000uL)))
            }
            QuickRule("Block for 1 hour") { nav.go(Route.Editor("Focus session", base, forMinutes = 60)) }
            QuickRule("Always allow") { nav.go(Route.Editor("Always allowed", base.copy(allow = true))) }
        }
    }
}

/** How many of a browser's sites its page lists before asking. */
private const val SITES_SHOWN = 8

@Composable
private fun QuickRule(text: String, onClick: () -> Unit) {
    TextAction(text, onClick = onClick)
}
