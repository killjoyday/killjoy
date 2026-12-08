package day.killjoy.app.ui

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Apps
import uniffi.killjoy_ffi.CapPer
import uniffi.killjoy_ffi.DeviceException
import uniffi.killjoy_ffi.ExitHow
import uniffi.killjoy_ffi.PlaceZoneInput
import uniffi.killjoy_ffi.RuleView

/** One rule: what it says, where it stands, and the only two things that can be done to it. */
@Composable
fun RuleDetail(nav: Nav, id: String) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    // An empty list means the rule has gone; null means not read yet.
    val read = rememberPolled(2_000, revision, id) { now ->
        val rules = Killjoy.device.rules(now).filter { it.id == id }
        val names = Names.read()
        val devices = runCatching { Killjoy.device.devices() }.getOrDefault(emptyList())
        val places = runCatching { Killjoy.device.places() }.getOrDefault(emptyList())
        RuleDetailData(rules, names, devices, places)
    }
    val found = read?.rules
    val names = read?.names ?: Names.nobody
    val devices = read?.devices.orEmpty()
    val places = read?.places.orEmpty()
    val now = rememberNow(1_000)
    val words = remember(devices) {
        val byId = devices.associate { it.id to it.name.ifBlank { it.id.take(10) } }
        val meId = devices.firstOrNull { it.thisDevice }?.id
        RuleWords(deviceName = { byId[it] }, thisDeviceId = meId) { Apps.label(context, it) }
    }
    var removing by rememberSaveable { mutableStateOf(false) }
    var accepting by rememberSaveable { mutableStateOf(false) }
    var showJson by rememberSaveable { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    fun change(act: (Long) -> Unit) {
        try {
            val at = System.currentTimeMillis()
            act(at)
            Killjoy.rulesChanged()
            KilljoyApp.enforcer.recheck(at)
            error = null
        } catch (problem: DeviceException) {
            error = problem.message
        }
    }

    Page(onBack = nav::back) {
        if (found == null) return@Page
        val rule: RuleView? = found.firstOrNull()
        if (rule == null) {
            Text("Rule ended", style = KilljoyType.headline, color = colors.ink, modifier = Modifier.padding(top = 4.dp, bottom = 12.dp))
            Text("This rule is no longer active.", style = KilljoyType.body, color = colors.soft)
            return@Page
        }
        val missingFrom = rule.missingFrom
        if (missingFrom != null) {
            MissingRulesBlock(nav, missingFrom)
            return@Page
        }
        val draft = rule.draft
        val (status, holding) = ruleStatus(rule, now, names)
        Text(words.title(draft, now), style = KilljoyType.headline, color = colors.ink, modifier = Modifier.padding(top = 4.dp, bottom = 12.dp))
        Text(
            when {
                rule.unreadable -> "This rule uses features from a newer version of Killjoy and is enforced strictly until you update."
                rule.custom -> "This rule uses options not shown in the visual editor. See the JSON below for the full definition."
                else -> words.sentence(draft, now)
            },
            style = KilljoyType.sentence,
            color = colors.ink,
        )
        Gap(20.dp)
        if (holding && status.isNotEmpty()) {
            HoldingTag(status, style = KilljoyType.strong)
        } else {
            Text(status.ifEmpty { "Always allowed" }, style = KilljoyType.strong, color = colors.soft)
        }
        rule.progress?.let { progress ->
            Meter((progress.value / progress.limit).toFloat(), Modifier.padding(top = 10.dp), color = if (rule.inForce) colors.sun else colors.ink)
        }

        Gap(20.dp)
        Divider()
        Gap(8.dp)
        Fact(if (rule.awaitingAcceptance) "Created" else "Started", dayAndDate(rule.addedAt, now))
        if (rule.ownerId != null) Fact("Created by", names.start(rule.ownerId))
        if (rule.subjectId != null) Fact("Applies to", names.start(rule.subjectId))
        if (!rule.fromThisDevice || rule.senderName != null) {
            Fact("Added from", if (rule.fromThisDevice) "This phone" else rule.senderName ?: "Another device")
        }
        if (rule.pendingSync) {
            Fact("Sync", "Waiting to sync", colors.ink)
        }
        if (rule.shared && rule.contributions.size > 1) {
            Fact("Shared across", AccountWords.deviceBreakdown(rule.contributions))
        }
        draft.onlyDevice?.let { dev ->
            Fact("Applies to", words.deviceWords(dev).replaceFirstChar(Char::uppercase))
        }
        draft.onlyPlace?.let { place ->
            val matched = places.firstOrNull { it.name.equals(place.name, ignoreCase = true) }
            val stateNote = when {
                matched == null -> " (not defined yet)"
                matched.inside -> " (here now)"
                else -> " (away)"
            }
            val scopeNote = if (place.shared) " · any device" else ""
            Fact(
                "Place",
                "${if (place.away) "Away from" else "At"} ${place.name}$scopeNote$stateNote",
                if (matched?.inside == true) colors.ink else colors.soft,
            )
            val detailCircles = matched?.zones.orEmpty().mapNotNull { z ->
                val c = z.zone as? PlaceZoneInput.Circle ?: return@mapNotNull null
                MapCircle(c.lat, c.lon, c.radiusM, matched = z.matched, pendingRemove = z.removingAt != null)
            }
            if (detailCircles.isNotEmpty()) {
                val previewCam = remember(detailCircles) {
                    MapProjection.fitCircles(detailCircles, widthDp = 320.0, heightDp = 140.0, paddingDp = 22.0)
                }
                Gap(6.dp)
                PlaceMap(
                    camera = previewCam,
                    circles = detailCircles,
                    height = 140.dp,
                    interactive = false,
                    modifier = Modifier.clickable(onClickLabel = "Manage places", role = Role.Button) { nav.go(Route.Places) },
                )
                Gap(4.dp)
            }
            TextAction("Manage places") { nav.go(Route.Places) }
        }
        draft.onlyNetwork?.let { net ->
            Fact("Wi-Fi", if (net.away) "Away from ${net.ssid}" else net.ssid)
        }
        draft.onlyFocus?.let { focus ->
            Fact("Focus mode", words.focusWords(focus).replaceFirstChar(Char::uppercase))
        }
        if (!draft.allow) {
            Fact(
                "Removal",
                when {
                    draft.until != null -> "Ends automatically"
                    draft.retireDelayMs == 0uL -> "Immediate"
                    Acceptance.mine(rule) -> "${spoken(draft.retireDelayMs.toLong())} delay"
                    else -> "${spoken(draft.retireDelayMs.toLong())} after ${names.of(rule.ownerId)} requests removal"
                },
            )
            draft.keepUntil?.let { Fact("Earliest removal", dayOfYear(it, now)) }
            rule.retireOrEvent?.let { Fact("Early removal", retireEventWords(it)) }
            if (draft.dayStarts.toInt() != DAY_STARTS) Fact("Day resets at", minuteOfDay(draft.dayStarts.toInt()))
            val exit = draft.exit
            val cap = exit?.cap
            val used = rule.exit?.used
            if (cap != null && used != null) {
                val left = (cap.count.toInt() - used.toInt()).coerceAtLeast(0)
                Fact(
                    if ((exit.how as? ExitHow.Ask)?.waitMinutes == 0u) "Passes left" else "Uses left",
                    "$left of ${cap.count} ${if (cap.per == CapPer.DAY) "today" else "this week"}",
                )
            }
            rule.exit?.earnedSeconds?.let { earned ->
                val needed = (exit?.how as? ExitHow.Earn)?.minutes?.toLong() ?: return@let
                Fact(
                    "Earned today",
                    when {
                        (used ?: 0u) > 0u -> "Used"
                        earned.toLong() >= needed * 60 -> "Ready to use"
                        else -> "${duration(earned.toLong() / 60 * 60)} of ${duration(needed * 60)}"
                    },
                )
            }
            val customLabel = if (exit?.how is ExitHow.Approval) null else rule.exitLabel?.takeIf { it.isNotBlank() }
            val customUrl = rule.exitUrl?.takeIf { it.startsWith("https://") }
            if (exit?.how is ExitHow.Approval) {
                val approval = exit.how as ExitHow.Approval
                approval.condition?.takeIf { it.isNotBlank() }?.let { Fact("Condition", it) }
                if (rule.exit?.approverValid == false) {
                    Fact("Approver", "No longer has access")
                }
                rule.exit?.openRequest?.let { req ->
                    Fact("Unlock request", "Waiting (expires ${atTime(req.expiresAt, now)})")
                }
            }
            if (customLabel != null || customUrl != null) {
                Fact("Temporary access", customLabel ?: AccountWords.relayHost(customUrl!!))
                if (customUrl != null) {
                    TextAction("Open ${AccountWords.relayHost(customUrl)}") {
                        runCatching {
                            context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(customUrl)))
                        }.onFailure { error = "Couldn't open link." }
                    }
                }
            }
        }
        Gap(8.dp)
        Divider()

        if (rule.awaitingAcceptance) {
            Heading(if (rule.awaitingYou) "Awaiting your acceptance" else "Awaiting acceptance")
            Text(Acceptance.explain(rule, names), style = KilljoyType.body, color = colors.ink)
            if (rule.awaitingYou && !accepting) {
                Gap(16.dp)
                PrimaryButton("Review and accept") {
                    error = null
                    accepting = true
                }
            } else if (rule.awaitingYou) {
                Heading("Before you accept")
                for (line in Acceptance.ifAccepted(rule, names)) {
                    Text(line, style = KilljoyType.body, color = colors.ink, modifier = Modifier.padding(bottom = 8.dp))
                }
                Gap(8.dp)
                PrimaryButton("Accept rule") {
                    change { Killjoy.device.acceptRule(id) }
                    if (error == null) accepting = false
                }
                TextAction("Cancel", color = colors.soft) { accepting = false }
            }
            Gap(8.dp)
        }

        val retiring = rule.retiringAt
        val until = draft.until
        when {
            // Only the person who made a rule can remove it.
            // While it waits for you, the step above already says who can remove it.
            !Acceptance.mine(rule) && rule.awaitingYou -> {}
            !Acceptance.mine(rule) -> {
                Gap(20.dp)
                Text(
                    "Only ${names.of(rule.ownerId)} can remove this rule.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
            }
            retiring != null -> {
                Heading("Removal scheduled")
                Text(
                    "Stays active until ${dayAndClock(retiring, now)} (${timeLeft(retiring - now)} left). You can cancel removal before then.",
                    style = KilljoyType.body,
                    color = colors.ink,
                )
                Gap(16.dp)
                PrimaryButton("Cancel removal") { change { Killjoy.device.keepRule(id, it) } }
            }
            rule.retiringPendingSync || rule.retiringNeedsApproval -> {
                Heading("Removal pending")
                Text(
                    if (rule.retiringNeedsApproval) {
                        "Removal requested and waiting for approval. The rule stays active until then."
                    } else {
                        "Removal requested and waiting to sync with the relay. The delay starts once the relay receives it."
                    },
                    style = KilljoyType.body,
                    color = colors.ink,
                )
                Gap(16.dp)
                PrimaryButton("Cancel removal") { change { Killjoy.device.keepRule(id, it) } }
            }
            until != null && !draft.allow -> {
                Gap(20.dp)
                val orEvent = rule.retireOrEvent
                Text(
                    if (orEvent != null) {
                        "Ends automatically at ${dayAndClock(until, now)}, or immediately on ${retireEventWords(orEvent)}."
                    } else {
                        "Ends automatically at ${dayAndClock(until, now)} and can't be removed early."
                    },
                    style = KilljoyType.body,
                    color = colors.soft,
                )
            }
            !removing -> {
                Gap(12.dp)
                TextAction("Remove rule", color = if (error == null) colors.pink else colors.ink) { removing = true }
            }
            else -> {
                val delay = draft.retireDelayMs.toLong()
                Heading("Remove this rule?")
                if (draft.allow || delay == 0L) {
                    Text("Stops applying immediately.", style = KilljoyType.body, color = colors.ink)
                    Gap(16.dp)
                    PrimaryButton("Remove rule") {
                        change { Killjoy.device.retireRule(id, it) }
                        // It is gone; there is nothing left here to look at.
                        if (error == null) nav.back()
                    }
                } else {
                    Text(
                        "Stays active for ${spoken(delay)}, until ${dayAndClock(now + delay, now)}. You can cancel removal before then.",
                        style = KilljoyType.body,
                        color = colors.ink,
                    )
                    Gap(16.dp)
                    HoldButton("Hold to request removal") {
                        change { Killjoy.device.retireRule(id, it) }
                        removing = false
                    }
                }
                TextAction("Cancel", color = colors.soft) { removing = false }
            }
        }
        error?.let { ErrorText(it, Modifier.padding(top = 8.dp)) }

        Gap(20.dp)
        Quiet("Rules can't be edited once active. Duplicate it to make changes, then remove this one.")
        if (!rule.custom) {
            TextAction("Duplicate rule") {
                // A one-off rule's copy starts again with the same length.
                val length = draft.until?.let { ((it - rule.addedAt) / 60_000L).toInt().coerceAtLeast(5) }
                // A date that has gone by can't be the new rule's earliest removal.
                val keep = draft.keepUntil?.takeIf { it > now }
                nav.go(Route.Editor("New rule", draft.copy(until = null, keepUntil = keep), forMinutes = length))
            }
        }
        TextAction(if (showJson) "Hide JSON" else "Show JSON") { showJson = !showJson }
        if (showJson) {
            Column {
                Text(
                    rule.json,
                    style = KilljoyType.small.copy(fontFamily = FontFamily.Monospace, fontSize = 12.sp, lineHeight = 17.sp),
                    color = colors.soft,
                )
            }
        }
    }
}

/**
 * The page of the block that stands for another device's missing rules. Nobody
 * made it, so it has no dates, removal or copy: only what it is and the way to
 * the screen that can end it.
 */
@Composable
private fun MissingRulesBlock(nav: Nav, device: String) {
    Text(ReleaseWords.title(device), style = KilljoyType.headline, color = colors.ink, modifier = Modifier.semantics { heading() }.padding(top = 4.dp, bottom = 12.dp))
    Text(ReleaseWords.SENTENCE, style = KilljoyType.sentence, color = colors.ink)
    Gap(20.dp)
    HoldingTag("Active", style = KilljoyType.strong)
    Gap(20.dp)
    Divider()
    Gap(12.dp)
    Text(ReleaseWords.standsFor(device), style = KilljoyType.body, color = colors.ink)
    Gap(8.dp)
    TextAction("View details") { nav.go(Route.MissingRules) }
}

private class RuleDetailData(
    val rules: List<RuleView>,
    val names: Names,
    val devices: List<uniffi.killjoy_ffi.DeviceInfoView>,
    val places: List<uniffi.killjoy_ffi.PlaceView>,
)
