package day.killjoy.app.ui

import android.content.Context
import android.content.Intent
import android.graphics.Color as AndroidColor
import android.net.Uri
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Apps
import day.killjoy.app.platform.Browsers
import day.killjoy.app.platform.Stop
import day.killjoy.app.platform.Tags
import kotlinx.coroutines.delay
import uniffi.killjoy_ffi.CapPer
import uniffi.killjoy_ffi.DeviceException
import uniffi.killjoy_ffi.ExitHow
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.ReceiptOutcome
import uniffi.killjoy_ffi.RuleView
import uniffi.killjoy_ffi.UnlockDecisionView
import uniffi.killjoy_ffi.UnlockRequestStatusView

/**
 * What someone sees in place of an app a rule is holding, or of a site in a
 * browser. A block or a lock offers the way home (and the apps a lock leaves
 * open), and the way through if the rule was made with one. A pause or a
 * question lets the app or the site open once it is done.
 */
class BlockActivity : ComponentActivity() {
    private var app by mutableStateOf("")

    /** The site the rule holds, when [app] is a browser that was showing it. */
    private var site by mutableStateOf<String?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Always the night colours, whatever the phone's theme: this screen should feel like a different place.
        enableEdgeToEdge(SystemBarStyle.dark(AndroidColor.TRANSPARENT), SystemBarStyle.dark(AndroidColor.TRANSPARENT))
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = goHome()
        })
        read(intent)
        setContent {
            KilljoyTheme(dark = true) {
                BlockScreen(
                    app, site,
                    onHome = ::goHome, onOpen = ::openApp, onOpenSite = ::openSite, onLeaveSite = ::leaveSite, onRule = ::showRule,
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        read(intent)
    }

    private fun read(intent: Intent) {
        app = intent.getStringExtra(EXTRA_APP).orEmpty()
        site = intent.getStringExtra(EXTRA_SITE)
    }

    private fun goHome() {
        startActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        finish()
    }

    private fun openApp(app: String) {
        packageManager.getLaunchIntentForPackage(app)?.let { startActivity(it) }
        finish()
    }

    /** Opens the site again, once nothing holds it. */
    private fun openSite(site: String) {
        if (!Browsers.openSite(this, app, site)) return openApp(app)
        finish()
    }

    /**
     * Turning down a pause or a question on a site: the browser goes to an
     * empty page, so that it can be used for something else. Otherwise it
     * would open on the same page and ask again.
     */
    private fun leaveSite() {
        if (!Browsers.leaveSite(this, app)) return goHome()
        finish()
    }

    private fun showRule(ruleId: String) {
        startActivity(MainActivity.showRule(this, ruleId))
        finish()
    }

    companion object {
        private const val EXTRA_APP = "app"
        private const val EXTRA_SITE = "site"

        /**
         * The screen works out for itself what is stopping [app], or [site]
         * in it, so it is never out of date.
         */
        fun intent(context: Context, app: String, site: String? = null): Intent =
            Intent(context, BlockActivity::class.java).putExtra(EXTRA_APP, app).putExtra(EXTRA_SITE, site)
    }
}

private class Held(val stop: Stop?, val rule: RuleView?, val multiDevice: Boolean, val names: Names)

@Composable
private fun BlockScreen(
    app: String,
    site: String?,
    onHome: () -> Unit,
    onOpen: (String) -> Unit,
    onOpenSite: (String) -> Unit,
    onLeaveSite: () -> Unit,
    onRule: (String) -> Unit,
) {
    val context = LocalContext.current
    // A site goes by its own name, under the icon of the browser it was in.
    val name = remember(app, site) { site ?: Apps.label(context, app) }
    val words = remember { RuleWords { Apps.label(context, it) } }
    val now = rememberNow(1_000)
    // Counts the ways through used here, so the screen looks again at once after one.
    var used by remember(app, site) { mutableIntStateOf(0) }
    // Looked up again every few seconds: a limit resets, a lock ends.
    val held by produceState<Held?>(null, app, site, used) {
        // The rule that was holding the app, so that once it opens the screen can say for how long.
        var holder = value?.rule?.id
        while (true) {
            val at = System.currentTimeMillis()
            val stop = KilljoyApp.enforcer.stopFor(app, at, site)
            val rules = Killjoy.device.rules(at)
            if (stop != null) holder = stop.restriction.ruleId
            val rule = rules.firstOrNull { it.id == holder }?.takeIf { stop != null || it.lifted }
            val multiDevice = Killjoy.device.devices().count { it.valid && it.kind == "device" } > 1
            value = Held(stop, rule, multiDevice, Names.read())
            // Sooner after a way through is used: the rule opens within a moment.
            delay(if (stop != null && used > 0) 1_000 else 3_000)
        }
    }
    Column(
        Modifier
            .fillMaxSize()
            .background(colors.page)
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(horizontal = 28.dp),
    ) {
        val current = held ?: return@Column
        val stop = current.stop
        val rule = current.rule
        // The way through has its own section below, so the sentence leaves it out.
        val sentence = when {
            rule?.missingFrom != null -> ReleaseWords.SENTENCE
            else -> rule?.takeIf { !it.custom }?.let { words.sentence(it.draft.copy(exit = null), now) }
        }
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
            Gap(56.dp)
            when (stop) {
                null -> {
                    AppIcon(app, 56.dp)
                    Gap(20.dp)
                    Text("$name is open", style = KilljoyType.headline, color = colors.ink)
                    Gap(12.dp)
                    val until = rule?.liftedUntil
                    if (until != null) {
                        Text("Open until ${dayAndClock(until, now)}, then the rule resumes.", style = KilljoyType.body, color = colors.ink)
                    } else {
                        Text("No active rules apply.", style = KilljoyType.body, color = colors.soft)
                    }
                }

                is Stop.Lock -> {
                    val until = stop.restriction.until
                    Stamp(64.dp)
                    Gap(20.dp)
                    Text(
                        if (until != null) "This phone is locked until ${dayAndClock(until, now)}." else "This phone is locked.",
                        style = KilljoyType.headline,
                        color = colors.ink,
                    )
                    if (until != null) {
                        Gap(8.dp)
                        Countdown(until - now)
                    }
                    rule?.let { ruleOriginLine(it, current.names, now) }?.let { origin ->
                        Gap(10.dp)
                        Text(origin, style = KilljoyType.body, color = colors.soft)
                    }
                    if (rule != null) {
                        Gap(16.dp)
                        Divider()
                        Gap(12.dp)
                        Text(words.title(rule, now), style = KilljoyType.strong, color = colors.ink)
                        if (sentence != null) {
                            Gap(4.dp)
                            Text(sentence, style = KilljoyType.small, color = colors.soft)
                        }
                    }
                    // Calls, what the lock leaves open, and anything an older "always open" rule covers.
                    val open = remember(stop) {
                        val at = System.currentTimeMillis()
                        val standing = Killjoy.device.rules(at).filter { it.draft.allow }.flatMap { it.draft.apps }
                        (listOfNotNull(KilljoyApp.enforcer.dialer) + stop.action.allow + standing).distinct()
                            .filter { context.packageManager.getLaunchIntentForPackage(it) != null }
                            .filter { KilljoyApp.enforcer.stopFor(it, at) == null }
                    }
                    if (open.isNotEmpty()) {
                        Heading("Allowed apps")
                        for (allowed in open) AppRow(allowed, onClick = { onOpen(allowed) })
                    }
                    if (rule != null) WayThrough(rule, words, now) { used++ }
                }

                is Stop.Block -> {
                    val until = stop.restriction.until
                    Stamp(64.dp)
                    Gap(20.dp)
                    Text(
                        if (until != null) "$name is blocked until ${dayAndClock(until, now)}." else "$name is blocked.",
                        style = KilljoyType.headline,
                        color = colors.ink,
                    )
                    rule?.let { ruleOriginLine(it, current.names, now) }?.let { origin ->
                        Gap(10.dp)
                        Text(origin, style = KilljoyType.body, color = colors.soft)
                    }
                    blockDetail(rule, current.multiDevice)?.let { detail ->
                        Gap(8.dp)
                        Text(detail, style = KilljoyType.small, color = colors.ink)
                    }
                    if (rule != null && rule.shared && rule.contributions.size > 1) {
                        Gap(6.dp)
                        Text(AccountWords.deviceBreakdown(rule.contributions) + ".", style = KilljoyType.small, color = colors.soft)
                    }
                    if (rule != null) {
                        Gap(16.dp)
                        Divider()
                        Gap(12.dp)
                        Text(words.title(rule, now), style = KilljoyType.strong, color = colors.ink)
                        if (sentence != null) {
                            Gap(4.dp)
                            Text(sentence, style = KilljoyType.small, color = colors.soft)
                        }
                        WayThrough(rule, words, now) { used++ }
                    }
                }

                // The page is still where it was, so opening the browser opens it.
                is Stop.Friction -> Friction(app, site, name, stop, sentence, onOpen)
            }
        }
        Column(Modifier.padding(top = 12.dp, bottom = 16.dp)) {
            when (stop) {
                null -> {
                    PrimaryButton("Open $name") { if (site != null) onOpenSite(site) else onOpen(app) }
                    TextAction("Go home", color = colors.soft, onClick = onHome)
                }
                is Stop.Friction -> when (site) {
                    null -> TextAction("Go home", color = colors.soft, onClick = onHome)
                    else -> TextAction("Leave $name", color = colors.soft, onClick = onLeaveSite)
                }
                else -> {
                    PrimaryButton("Go home", onClick = onHome)
                    Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                        TextAction("View rule", color = colors.soft) { onRule(stop.restriction.ruleId) }
                    }
                }
            }
        }
    }
}

/**
 * The way through the rule was made with, where it stands, and the means to
 * use it. Nothing is shown for a rule without one: there is no other way.
 */
@Composable
private fun WayThrough(rule: RuleView, words: RuleWords, now: Long, onUsed: () -> Unit) {
    val exit = rule.draft.exit
    val state = rule.exit
    val hasBuiltIn = exit != null && state != null
    val customLabel = if (exit?.how is ExitHow.Approval) null else rule.exitLabel?.takeIf { it.isNotBlank() }
    val customUrl = rule.exitUrl?.takeIf { it.startsWith("https://") }
    if (!hasBuiltIn && customLabel == null && customUrl == null) return
    val context = LocalContext.current
    var error by remember(rule.id) { mutableStateOf<String?>(null) }
    var unlockNote by remember(rule.id) { mutableStateOf("") }

    Heading("Way through")
    if (hasBuiltIn) {
        val opens = spoken(exit.opensMinutes.toLong() * 60_000)
        val cap = exit.cap
        val left = state.used?.let { used -> cap?.let { (it.count.toInt() - used.toInt()).coerceAtLeast(0) } }
        val window = if (cap?.per == CapPer.DAY) "today" else "this week"
        fun attempt(act: (Long) -> Unit) {
            try {
                act(System.currentTimeMillis())
                error = null
                onUsed()
            } catch (problem: DeviceException) {
                error = problem.message
            }
        }

        val relayWait = state.waitingForRelay
        if (relayWait != null) {
            // Asking again now would only start a wait over, so nothing is offered.
            Text(words.waitingForRelay(exit, relayWait), style = KilljoyType.body, color = colors.ink)
            Quiet("The relay timestamps requests so changing the phone's clock can't bypass the wait.", Modifier.padding(top = 4.dp))
        } else when (val how = exit.how) {
            is ExitHow.Ask -> {
                val asked = state.opensAt
                val passes = how.waitMinutes == 0u
                when {
                    asked != null -> {
                        Text("Ask sent; opens ${atTime(asked, now)} for $opens.", style = KilljoyType.body, color = colors.ink)
                        Quiet("${timeLeft(asked - now).replaceFirstChar(Char::uppercase)} left.", Modifier.padding(top = 4.dp))
                    }
                    left == 0 -> Text(
                        if (passes) "No passes left $window." else "No asks left $window.",
                        style = KilljoyType.body,
                        color = colors.soft,
                    )
                    passes -> {
                        Text(
                            "$left of ${cap?.count} ${if (cap?.count == 1u) "pass" else "passes"} left $window, and using one opens it for $opens.",
                            style = KilljoyType.body,
                            color = colors.ink,
                        )
                        Gap(16.dp)
                        HoldButton("Hold to use a pass") { attempt { Killjoy.device.askExit(rule.id, it) } }
                    }
                    else -> {
                        val wait = how.waitMinutes.toLong() * 60_000
                        val leftNote = left?.let { " ($it left $window)" }.orEmpty()
                        Text("Asking opens it ${atTime(now + wait, now)} for $opens$leftNote.", style = KilljoyType.body, color = colors.ink)
                        TextAction("Ask to open") { attempt { Killjoy.device.askExit(rule.id, it) } }
                    }
                }
            }

            is ExitHow.Tag -> when {
                !Tags.available(context) -> Text("This rule unlocks with an NFC tag, which this phone doesn't support.", style = KilljoyType.body, color = colors.soft)
                left == 0 -> Text("NFC tag limit reached for $window.", style = KilljoyType.body, color = colors.soft)
                !Tags.enabled(context) -> {
                    Text("Turn on NFC to unlock for $opens with your tag.", style = KilljoyType.body, color = colors.ink)
                    TextAction("Enable NFC") { context.startActivity(Intent(Settings.ACTION_NFC_SETTINGS)) }
                }
                else -> {
                    TagReader { read -> attempt { Killjoy.device.scanTag(rule.id, read, it) } }
                    val leftNote = left?.let { " ($it left $window)" }.orEmpty()
                    Text("Hold this phone to your NFC tag to unlock for $opens$leftNote.", style = KilljoyType.body, color = colors.ink)
                }
            }

            is ExitHow.Earn -> {
                val needed = how.minutes.toLong() * 60
                val earned = (state.earnedSeconds ?: 0u).toLong()
                when {
                    (state.used ?: 0u) > 0u -> Text("Today's earned time has already been used.", style = KilljoyType.body, color = colors.soft)
                    earned >= needed -> {
                        // Earned time waits here until it's wanted; it doesn't start by itself.
                        Text("You've earned $opens of access today.", style = KilljoyType.body, color = colors.ink)
                        Gap(16.dp)
                        HoldButton("Hold to use earned time") { attempt { Killjoy.device.askExit(rule.id, it) } }
                    }
                    else -> {
                        Text(words.exit(exit), style = KilljoyType.body, color = colors.ink)
                        Gap(8.dp)
                        Meter((earned.toFloat() / needed).coerceIn(0f, 1f))
                        Quiet("${duration(earned / 60 * 60)} earned today.", Modifier.padding(top = 6.dp))
                    }
                }
                if (state.arrivedLate) {
                    Quiet("This claim reached the relay too late to count for the day it was earned.", Modifier.padding(top = 6.dp))
                }
            }

            is ExitHow.Approval -> {
                how.condition?.takeIf { it.isNotBlank() }?.let { cond ->
                    Text("Condition: $cond", style = KilljoyType.body, color = colors.ink)
                    Gap(8.dp)
                }
                val openReq = state.openRequest
                val lastAns = state.lastAnswer
                val retryAt = state.retryAfter
                when {
                    state.approverValid == false -> {
                        Text("The approver on this rule no longer has access.", style = KilljoyType.body, color = colors.soft)
                    }
                    openReq != null -> {
                        val who = openReq.approverName?.takeIf { it.isNotBlank() } ?: "your approver"
                        if (openReq.status == UnlockRequestStatusView.PENDING_SYNC) {
                            Text("Ask recorded, waiting to sync with the relay.", style = KilljoyType.body, color = colors.ink)
                        } else {
                            Text("Waiting for $who to respond.", style = KilljoyType.body, color = colors.ink)
                            Quiet("Expires ${atTime(openReq.expiresAt, now)}.", Modifier.padding(top = 4.dp))
                        }
                    }
                    retryAt != null && retryAt > now -> {
                        if (lastAns?.decision == UnlockDecisionView.DECLINE) {
                            val noteText = lastAns.note?.takeIf { it.isNotBlank() }?.let { ": “$it”" }.orEmpty()
                            Text("Last ask was declined$noteText.", style = KilljoyType.body, color = colors.soft)
                        }
                        Quiet("You can ask again ${atTime(retryAt, now)}.", Modifier.padding(top = 4.dp))
                    }
                    left == 0 -> {
                        Text("No asks left $window.", style = KilljoyType.body, color = colors.soft)
                    }
                    else -> {
                        if (lastAns?.decision == UnlockDecisionView.DECLINE) {
                            val noteText = lastAns.note?.takeIf { it.isNotBlank() }?.let { ": “$it”" }.orEmpty()
                            Quiet("Last ask was declined$noteText.", Modifier.padding(bottom = 8.dp))
                        }
                        val leftNote = left?.let { " ($it left $window)" }.orEmpty()
                        Text("Ask for $opens of access$leftNote.", style = KilljoyType.body, color = colors.ink)
                        Gap(8.dp)
                        OutlinedTextField(
                            value = unlockNote,
                            onValueChange = { unlockNote = it.take(500) },
                            placeholder = { Text("Optional note for your approver", style = KilljoyType.small, color = colors.soft) },
                            modifier = Modifier.fillMaxWidth(),
                            singleLine = true,
                        )
                        Gap(8.dp)
                        TextAction("Ask to open") {
                            attempt {
                                val note = unlockNote.trim().ifEmpty { null }
                                Killjoy.device.requestUnlock(rule.id, note, null)
                                unlockNote = ""
                            }
                        }
                    }
                }
            }
        }
    }
    if (customLabel != null || customUrl != null) {
        if (hasBuiltIn) Gap(12.dp)
        if (customLabel != null) {
            Text(customLabel, style = KilljoyType.body, color = colors.ink)
        } else if (customUrl != null) {
            Text("External unlock available at ${AccountWords.relayHost(customUrl)}.", style = KilljoyType.body, color = colors.ink)
        }
        if (customUrl != null) {
            TextAction("Open ${AccountWords.relayHost(customUrl)}") {
                runCatching {
                    context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(customUrl)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                }.onFailure { error = "Couldn't open link." }
            }
        }
    }
    error?.let { ErrorText(it, Modifier.padding(top = 8.dp)) }
}

/** Who set the rule and when, e.g. "You set this rule on 3 December." */
internal fun ruleOriginLine(rule: RuleView, names: Names, now: Long): String? {
    if (rule.missingFrom != null) return null
    val whenText = when (dateOf(rule.addedAt)) {
        dateOf(now) -> "today"
        dateOf(now).minusDays(1) -> "yesterday"
        else -> "on ${dayOfYear(rule.addedAt, now)}"
    }
    val owner = rule.ownerId
    return when {
        owner != null -> "${names.start(owner)} set this rule $whenText."
        !rule.fromThisDevice && !rule.senderName.isNullOrBlank() -> "You set this rule on ${rule.senderName} $whenText."
        else -> "You set this rule $whenText."
    }
}

/** Extra detail about why a block is holding (the limit used, missing rules, or newer version). */
private fun blockDetail(rule: RuleView?, multiDevice: Boolean): String? {
    rule?.missingFrom?.let { return "Missing rules from ${ReleaseWords.name(it)}." }
    if (rule?.unreadable == true) return "This rule requires a newer version of Killjoy."
    val progress = rule?.progress
    val across = if (rule?.shared == true && (multiDevice || rule.contributions.size > 1)) " across your devices" else ""
    return when (val limit = rule?.draft?.limit) {
        null -> null
        is Limit.Time -> progress?.let { "Used ${duration(it.value.toLong())} of ${duration(it.limit.toLong())}$across." }
        // The count includes the open this screen stopped, as the rule list and the day's figures do.
        is Limit.Opens -> progress?.let { "Opened ${it.value.toLong()} of ${limit.count} times$across." }
            ?: "Reached ${limit.count} opens$across."
        is Limit.Unlocks -> "Reached ${limit.count} phone pickups."
    }
}

/** Time left, large: hours and minutes, minutes and seconds near the end, then seconds alone. */
@Composable
private fun Countdown(ms: Long) {
    val seconds = (ms / 1000).coerceAtLeast(0)
    val parts = when {
        seconds >= 3600 -> listOf("${seconds / 3600}" to "h", "${seconds % 3600 / 60}" to "min")
        seconds >= 60 -> listOf("${seconds / 60}" to "min", "${seconds % 60}" to "s")
        else -> listOf("$seconds" to "s")
    }
    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        for ((number, unit) in parts) {
            Text(number, style = KilljoyType.figure, color = colors.ink, modifier = Modifier.alignByBaseline())
            Text(unit, style = KilljoyType.figureUnit, color = colors.soft, modifier = Modifier.alignByBaseline().padding(end = 8.dp))
        }
    }
}

/** A pause, a question, or both, before [app] opens, or the [site] it was showing. */
@Composable
private fun Friction(app: String, site: String?, name: String, stop: Stop.Friction, sentence: String?, onOpen: (String) -> Unit) {
    // Counted from when this screen came up; leaving it starts the wait again.
    val started = remember(app, site) { System.currentTimeMillis() }
    val now = rememberNow(250)
    val left = ((started + stop.seconds * 1000L - now + 999) / 1000).coerceAtLeast(0)
    var reason by remember(app, site) { mutableStateOf("") }
    val answered = !stop.askWhy || reason.trim().length >= 3

    AppIcon(app, 56.dp)
    Gap(20.dp)
    if (stop.seconds > 0) {
        Text(if (left > 0) "$name opens in" else "$name is ready", style = KilljoyType.headline, color = colors.ink)
        if (left > 0) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.Bottom) {
                Text("$left", style = KilljoyType.figure, color = colors.ink, modifier = Modifier.alignByBaseline())
                Text("s", style = KilljoyType.figureUnit, color = colors.soft, modifier = Modifier.alignByBaseline())
            }
        } else {
            Gap(12.dp)
        }
    } else {
        Text("Why are you opening $name?", style = KilljoyType.headline, color = colors.ink)
        Gap(12.dp)
    }
    // With only the question, the heading has already said everything the rule does.
    if (sentence != null && stop.seconds > 0) Text(sentence, style = KilljoyType.body, color = colors.soft)
    if (stop.askWhy) {
        Gap(20.dp)
        if (stop.seconds > 0) {
            Text("Why are you opening this?", style = KilljoyType.strong, color = colors.ink, modifier = Modifier.padding(bottom = 8.dp))
        }
        OutlinedTextField(
            value = reason,
            onValueChange = { reason = it.take(200) },
            label = { Text("Reason") },
            placeholder = { Text("At least 3 characters", color = colors.soft) },
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
            modifier = Modifier.fillMaxWidth(),
        )
    }
    Gap(24.dp)
    PrimaryButton("Open $name", enabled = left == 0L && answered) {
        val at = System.currentTimeMillis()
        if (stop.askWhy) Killjoy.device.statedIntent(app, reason.trim(), at)
        // For a site, the receipt says which: its app is only the browser.
        Killjoy.device.receipt(ReceiptOutcome.ENFORCED, stop.restriction.ruleId, if (stop.askWhy) "intent" else "wait", app, site, at)
        KilljoyApp.enforcer.passFriction(site ?: app, stop.rules)
        onOpen(app)
    }
}
