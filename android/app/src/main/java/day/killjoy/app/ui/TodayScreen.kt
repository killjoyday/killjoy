package day.killjoy.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Apps
import day.killjoy.app.platform.Requirement
import uniffi.killjoy_ffi.ClockStatusView
import uniffi.killjoy_ffi.DayStats
import uniffi.killjoy_ffi.DayTotal
import uniffi.killjoy_ffi.DeviceInfoView
import uniffi.killjoy_ffi.DeviceStatus
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.ExitHow
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.MissingRulesView
import uniffi.killjoy_ffi.RuleView

/** Everything the Today screen shows, read from the core in one go. */
private class TodayData(
    val day: DayStats,
    val week: List<DayTotal>,
    val rules: List<RuleView>,
    val status: DeviceStatus,
    val clock: ClockStatusView?,
    val devices: List<DeviceInfoView>,
    val isToday: Boolean,
    val missing: List<MissingRulesView>,
)

@Composable
fun TodayScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    val banner by Killjoy.banner.collectAsState()
    // A past day someone picked from the week, as a time inside it; null is today.
    var picked by rememberSaveable { mutableStateOf<Long?>(null) }
    // A single device filter when linked to more than one device; null means all devices.
    var selectedDevice by rememberSaveable { mutableStateOf<String?>(null) }
    val data = rememberPolled(5_000, revision, picked, selectedDevice) { now ->
        val device = Killjoy.device
        val week = device.dailyTotalsForDevice(null, selectedDevice, 7u, now)
        val at = picked?.takeIf { it < (week.lastOrNull()?.start ?: 0) }
        TodayData(
            day = device.dayForDevice(selectedDevice, at ?: now),
            week = week,
            // Today is this person's day: rules about someone else don't apply to it.
            rules = device.rules(now).filter { it.subjectId == null },
            status = device.status(),
            clock = runCatching { device.clockStatus() }.getOrNull(),
            devices = device.devices(),
            isToday = at == null,
            missing = device.releases().missing.filter { it.blocking },
        )
    }
    val now = rememberNow(30_000)
    val words = remember { RuleWords { Apps.label(context, it) } }
    var disclosure by remember { mutableStateOf<Requirement?>(null) }

    disclosure?.let { permission ->
        DisclosureDialog(
            requirement = permission,
            onAgree = {
                disclosure = null
                openSettings(context, permission)
            },
            onDecline = { disclosure = null },
        )
    }

    Page {
        if (data == null) {
            Quiet("Loading today’s activity…", Modifier.padding(top = 20.dp))
            return@Page
        }
        val day = data.day
        // This person's devices: another person's time isn't part of this day.
        val activeDevices = People.groups(data.status.personId, data.devices).firstOrNull { it.you }?.devices.orEmpty()
        val multiDevice = activeDevices.size > 1 || day.devices.size > 1
        val activeFilter = selectedDevice?.takeIf { id -> activeDevices.any { it.id == id } }
        val filteredInfo = activeFilter?.let { id -> activeDevices.firstOrNull { it.id == id } }

        banner?.let { msg ->
            Row(
                Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(msg, style = KilljoyType.small, color = colors.ink, modifier = Modifier.weight(1f))
                TextAction("Dismiss", color = colors.soft) { Killjoy.clearBanner() }
            }
            Divider()
        }

        Gap(20.dp)
        Quiet(longDate(dateOf(day.start)))
        TotalFigure(day.totalSeconds.toLong())
        Text(
            daySentence(day, data.isToday, multiDevice, activeDevices.size, filteredInfo),
            style = KilljoyType.body,
            color = colors.ink,
        )
        if (multiDevice && activeDevices.size > 1) {
            Gap(14.dp)
            ChipRow {
                Chip("All devices", activeFilter == null) { selectedDevice = null }
                for (dev in activeDevices) {
                    val label = if (dev.thisDevice) "This phone" else dev.name.ifBlank { dev.id }
                    Chip(label, activeFilter == dev.id) { selectedDevice = dev.id }
                }
            }
        }
        val missingPerms = remember(now) { Requirement.missing(context) }
        val accessibilityMissing = Requirement.Accessibility in missingPerms
        val hasPinkNotice = data.isToday && (data.status.removed || data.missing.isNotEmpty() || accessibilityMissing)
        Gap(24.dp)
        DayLine(
            day,
            if (data.isToday) bands(data.rules, day.start, day.end) else emptyList(),
            now.takeIf { data.isToday },
            highlightNow = !hasPinkNotice,
        )
        Gap(20.dp)
        WeekBars(data.week, selected = day.start) { total ->
            picked = if (total.start == data.week.last().start) null else total.start + 60_000
        }
        if (!data.isToday) {
            TextAction("Back to today") { picked = null }
        }

        if (data.isToday) {
            val account = data.status.account
            // A removed phone says so in the banner every screen carries.
            if (!data.status.removed && account != null && !account.connected && data.status.relayError != null) {
                Notice(
                    "Not syncing",
                    AccountWords.friendlyError(data.status.relayError),
                    "View devices",
                    color = colors.ink,
                ) { nav.go(Route.Devices) }
            }
            data.clock?.takeIf(ClockWords::needsWarning)?.let { clock ->
                Notice("Killjoy's clock is behind", ClockWords.warning(clock), "Fix clock", color = colors.ink) {
                    nav.go(Route.Settings)
                }
            }
            var pinkUsed = data.status.removed
            for (m in data.missing) {
                Notice(
                    "Everything is blocked",
                    "Missing rules from ${ReleaseWords.name(m.name)}.",
                    "View details",
                    color = if (!pinkUsed) colors.pink else colors.ink,
                ) { nav.go(Route.MissingRules) }
                pinkUsed = true
            }
            if (accessibilityMissing) {
                Notice(
                    "Rules aren't active",
                    "Turn on the accessibility service so Killjoy can detect open apps and enforce rules.",
                    "Turn on",
                    color = if (!pinkUsed) colors.pink else colors.ink,
                ) { disclosure = Requirement.Accessibility }
            }
            TodayRules(nav, data.rules, words, now)
        }

        if (multiDevice && activeFilter == null && day.devices.size > 1) {
            Heading("By device")
            val mostDev = day.devices.first().seconds.toFloat().coerceAtLeast(1f)
            for (dev in day.devices) {
                val label = if (dev.thisDevice) "${dev.deviceName} (this phone)" else dev.deviceName
                Column(
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .clickable(role = Role.Button) { selectedDevice = dev.deviceId }
                        .padding(vertical = 8.dp),
                ) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                        Text(label, style = KilljoyType.body, color = colors.ink)
                        Text(duration(dev.seconds.toLong()), style = KilljoyType.number, color = colors.ink)
                    }
                    Gap(6.dp)
                    ShareBar(dev.seconds.toFloat() / mostDev)
                }
            }
        }

        if (day.apps.isNotEmpty()) {
            Heading(if (data.isToday) "Most used today" else "Most used")
            var all by rememberSaveable(day.start, activeFilter) { mutableStateOf(false) }
            val most = day.apps.first().seconds.toFloat().coerceAtLeast(1f)
            for (stats in if (all) day.apps else day.apps.take(5)) {
                val where = if (multiDevice && activeFilter == null && stats.byDevice.isNotEmpty()) {
                    when {
                        stats.byDevice.size > 1 -> AccountWords.deviceBreakdown(stats.byDevice)
                        !stats.byDevice[0].thisDevice -> "On ${stats.byDevice[0].deviceName}"
                        else -> null
                    }
                } else {
                    null
                }
                val detail = listOfNotNull(
                    stats.opens.takeIf { it > 0u }?.let { if (it == 1u) "1 open" else "$it opens" },
                    stats.notifications.takeIf { it > 0u }?.let { if (it == 1u) "1 notification" else "$it notifications" },
                    where,
                ).joinToString(" · ").ifEmpty { null }
                Column(Modifier.clip(RoundedCornerShape(12.dp)).clickable(role = Role.Button) { nav.go(Route.App(stats.app)) }) {
                    AppRow(stats.app, detail = detail) {
                        Text(duration(stats.seconds.toLong()), style = KilljoyType.number, color = colors.ink)
                    }
                    ShareBar(stats.seconds.toFloat() / most, Modifier.padding(start = 50.dp, bottom = 6.dp))
                }
                // Where a browser's time went: the few sites with the most of it, and the rest on its own page.
                val sites = stats.sites.filter { it.seconds >= 60u }
                for (site in sites.take(3)) SiteRow(site, quiet = true) { nav.go(Route.Site(site.domain)) }
                if (sites.size > 3) {
                    val more = sites.size - 3
                    Text(
                        if (more == 1) "1 more site" else "$more more sites",
                        style = KilljoyType.small,
                        color = colors.soft,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .clickable(role = Role.Button) { nav.go(Route.App(stats.app)) }
                            .padding(start = 50.dp, top = 7.dp, bottom = 7.dp),
                    )
                }
            }
            if (day.apps.size > 5 && !all) TextAction("All ${day.apps.size} apps") { all = true }
        } else if (data.isToday) {
            Heading("No usage yet")
            Text(
                if (filteredInfo != null && !filteredInfo.thisDevice) {
                    "No usage from ${filteredInfo.name} today."
                } else if (Requirement.UsageAccess.isGranted(context)) {
                    "Usage appears here as you use your phone. Earlier days import from Android within a minute."
                } else {
                    "Usage appears here as you use your phone."
                },
                style = KilljoyType.body,
                color = colors.soft,
            )
            if (filteredInfo?.thisDevice != false && !Requirement.UsageAccess.isGranted(context)) {
                TextAction("Import the past week from Android") { disclosure = Requirement.UsageAccess }
            }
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
            Text("$hours", style = KilljoyType.figure, color = colors.ink, modifier = Modifier.alignByBaseline())
            Text("h", style = KilljoyType.figureUnit, color = colors.soft, modifier = Modifier.alignByBaseline().padding(end = 8.dp))
        }
        Text("$minutes", style = KilljoyType.figure, color = colors.ink, modifier = Modifier.alignByBaseline())
        Text("min", style = KilljoyType.figureUnit, color = colors.soft, modifier = Modifier.alignByBaseline())
    }
}

private fun daySentence(
    day: DayStats,
    today: Boolean,
    multiDevice: Boolean,
    deviceCount: Int,
    filtered: DeviceInfoView?,
): String {
    if (filtered != null && !filtered.thisDevice) {
        return "On ${filtered.name}${if (today) " today" else ""}."
    }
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
    val phonePart = when {
        picked != null && notified != null -> "$picked, $notified."
        picked != null -> "$picked."
        notified != null -> "${notified.replaceFirstChar(Char::uppercase)}."
        else -> null
    }
    if (multiDevice && filtered == null) {
        val count = maxOf(deviceCount, day.devices.size)
        val across = if (day.thisDeviceSeconds < day.totalSeconds && day.thisDeviceSeconds > 0u) {
            "Across $count devices · ${duration(day.thisDeviceSeconds.toLong())} on this phone."
        } else {
            "Across $count devices${if (today) " today" else ""}."
        }
        return if (phonePart != null) "$across $phonePart" else across
    }
    return phonePart ?: when {
        day.totalSeconds == 0u && today -> "No screen time yet today."
        else -> "Screen time${if (today) " today" else ""}."
    }
}

/** The rules as they stand right now: what is holding, how close limits are, what starts next. */
@Composable
private fun TodayRules(nav: Nav, rules: List<RuleView>, words: RuleWords, now: Long) {
    val blocks = rules.filter { !it.draft.allow }
    if (blocks.isEmpty()) {
        Heading("No rules yet")
        Text(
            "Nothing is blocked until you add a rule.",
            style = KilljoyType.body,
            color = colors.soft,
        )
        Gap(16.dp)
        PrimaryButton("Add a rule") { nav.go(Route.NewRule) }
        return
    }
    val holding = blocks.filter { it.inForce }
    val waiting = blocks.filter { !it.inForce }
    if (holding.isNotEmpty()) {
        Heading("Active now")
        for (rule in holding) RuleRow(rule, words, now) { nav.go(Route.Rule(rule.id)) }
    }
    if (waiting.isNotEmpty()) {
        Heading(if (holding.isEmpty()) "Rules" else "Inactive")
        for (rule in waiting) RuleRow(rule, words, now) { nav.go(Route.Rule(rule.id)) }
    }
}

/** Where a rule stands, in a few words, and whether those words deserve the holding colour. */
fun ruleStatus(rule: RuleView, now: Long, names: Names = Names.nobody): Pair<String, Boolean> {
    // Until it is accepted nothing else about it is true yet: it doesn't count.
    if (rule.awaitingAcceptance) return Acceptance.waiting(rule, names) to false
    // This phone doesn't see the other person's use or hours, so it says no more than whether it holds for them.
    rule.subjectId?.let { subject ->
        return (if (rule.inForce) "Active for ${names.of(subject)}" else "Inactive for ${names.of(subject)}") to false
    }
    val retiring = rule.retiringAt
    if (rule.draft.allow) {
        val text = when {
            rule.pendingSync -> "Waiting to sync"
            retiring != null -> "Removed ${atTime(retiring, now)}"
            else -> ""
        }
        return text to false
    }
    val progress = rule.progress
    val across = if (rule.shared && rule.contributions.size > 1) " across devices" else ""
    val used = when (val limit = rule.draft.limit) {
        null -> null
        is Limit.Time -> progress?.let { "${duration(it.value.toLong())} of ${duration(it.limit.toLong())}$across" }
        is Limit.Opens -> progress?.let { "${it.value.toInt()} of ${it.limit.toInt()} opens$across" }
        is Limit.Unlocks -> progress?.let { "${it.value.toInt()} of ${it.limit.toInt()} pickups" }
    }
    val until = rule.inForceUntil
    val liftedUntil = rule.liftedUntil
    val asked = rule.exit?.opensAt
    val earn = rule.draft.exit?.how as? ExitHow.Earn
    val earnedReady = earn != null && rule.exit?.let { (it.used ?: 0u) == 0u && (it.earnedSeconds ?: 0u) >= earn.minutes * 60u } == true
    val next = rule.nextStart
    val ends = rule.draft.until
    val state = when {
        rule.inForce && ends != null -> "${timeLeft(ends - now)} left"
        rule.retiringNeedsApproval -> "waiting for approval to remove"
        rule.retiringPendingSync -> "removal waiting to sync"
        retiring != null && rule.inForce -> "active until removed ${atTime(retiring, now)}"
        retiring != null -> "removed ${atTime(retiring, now)}"
        rule.lifted && liftedUntil != null -> "open until ${dayAndClock(liftedUntil, now)}"
        rule.lifted -> "open for now"
        rule.inForce && rule.exit?.waitingForRelay != null -> "requested, opens once synced with the relay"
        rule.inForce && asked != null -> "requested, opens ${atTime(asked, now)}"
        rule.inForce && earnedReady -> "earned time ready"
        rule.inForce && until != null -> "until ${dayAndClock(until, now)}"
        rule.inForce && used != null -> "limit reached"
        // A rule that only notifies doesn't block anything.
        rule.inForce && rule.draft.action is DraftAction.Inform -> "notifying"
        rule.inForce && rule.unreadable -> "active (newer rule version)"
        rule.inForce -> "active"
        used != null -> null
        next != null -> "starts ${dayAndClock(next, now)}"
        else -> "inactive"
    }
    val syncNote = if (rule.pendingSync) "waiting to sync" else null
    return listOfNotNull(used, state, syncNote).joinToString(", ").replaceFirstChar(Char::uppercase) to rule.inForce
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun RuleRow(rule: RuleView, words: RuleWords, now: Long, showSentence: Boolean = false, names: Names = Names.nobody, onClick: () -> Unit) {
    val (status, holding) = ruleStatus(rule, now, names)
    val origin = Acceptance.origin(rule, names)
        ?: if (!rule.fromThisDevice && !rule.senderName.isNullOrBlank()) "From ${rule.senderName}" else null
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(words.title(rule, now), style = KilljoyType.strong, color = colors.ink)
        if (showSentence) Quiet(words.sentence(rule, now))
        if (holding && status.isNotEmpty()) {
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                HoldingTag(status)
                if (origin != null) Quiet(origin)
            }
        } else {
            val line = listOfNotNull(status.takeIf { it.isNotEmpty() }, origin).joinToString(" · ")
            if (line.isNotEmpty()) Quiet(line)
        }
        rule.progress?.let { progress ->
            Meter(
                (progress.value / progress.limit).toFloat(),
                Modifier.padding(top = 5.dp),
                color = if (rule.inForce) colors.sun else colors.ink,
            )
        }
    }
}

/** Something wrong that the person can fix, said once, with the way to fix it. */
@Composable
fun Notice(title: String, detail: String, action: String, color: Color = colors.pink, onClick: () -> Unit) {
    Column(Modifier.padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(title, style = KilljoyType.strong, color = color)
        Text(detail, style = KilljoyType.small, color = colors.ink)
        TextAction(action, onClick = onClick)
    }
}
