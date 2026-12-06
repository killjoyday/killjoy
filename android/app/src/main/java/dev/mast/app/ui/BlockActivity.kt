package dev.mast.app.ui

import android.content.Context
import android.content.Intent
import android.graphics.Color as AndroidColor
import android.os.Bundle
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Apps
import dev.mast.app.platform.Stop
import kotlinx.coroutines.delay
import uniffi.mast_ffi.Limit
import uniffi.mast_ffi.ReceiptOutcome
import uniffi.mast_ffi.RuleView

/**
 * What someone sees in place of an app a rule is holding. A block or a lock
 * offers only the way home (and the apps a lock leaves open): there is no
 * way through. A pause or a question lets the app open once it is done.
 */
class BlockActivity : ComponentActivity() {
    private var app by mutableStateOf("")

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Always the night colours, whatever the phone's theme: this screen should feel like a different place.
        enableEdgeToEdge(SystemBarStyle.dark(AndroidColor.TRANSPARENT), SystemBarStyle.dark(AndroidColor.TRANSPARENT))
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = goHome()
        })
        app = intent.getStringExtra(EXTRA_APP).orEmpty()
        setContent {
            MastTheme(dark = true) {
                BlockScreen(app, onHome = ::goHome, onOpen = ::openApp, onRule = ::showRule)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        app = intent.getStringExtra(EXTRA_APP).orEmpty()
    }

    private fun goHome() {
        startActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        finish()
    }

    private fun openApp(app: String) {
        packageManager.getLaunchIntentForPackage(app)?.let { startActivity(it) }
        finish()
    }

    private fun showRule(ruleId: String) {
        startActivity(MainActivity.showRule(this, ruleId))
        finish()
    }

    companion object {
        private const val EXTRA_APP = "app"

        /** The screen works out for itself what is stopping [app], so it is never out of date. */
        fun intent(context: Context, app: String): Intent =
            Intent(context, BlockActivity::class.java).putExtra(EXTRA_APP, app)
    }
}

private class Held(val stop: Stop?, val rule: RuleView?, val multiDevice: Boolean)

@Composable
private fun BlockScreen(app: String, onHome: () -> Unit, onOpen: (String) -> Unit, onRule: (String) -> Unit) {
    val context = LocalContext.current
    val name = remember(app) { Apps.label(context, app) }
    val words = remember { RuleWords { Apps.label(context, it) } }
    val now = rememberNow(1_000)
    // Looked up again every few seconds: a limit resets, a lock ends.
    val held by produceState<Held?>(null, app) {
        while (true) {
            val at = System.currentTimeMillis()
            val stop = MastApp.enforcer.stopFor(app, at)
            val rule = stop?.let { found -> Mast.device.rules(at).firstOrNull { it.id == found.restriction.ruleId } }
            val multiDevice = Mast.device.devices().count { it.valid && it.kind == "device" } > 1
            value = Held(stop, rule, multiDevice)
            delay(3_000)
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
        val sentence = rule?.takeIf { !it.custom }?.let { words.sentence(it.draft, now) }
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
            Gap(72.dp)
            when (stop) {
                null -> {
                    AppIcon(app, 56.dp)
                    Gap(20.dp)
                    Text("$name is open again", style = MastType.headline, color = colors.ink)
                    Gap(12.dp)
                    Text("Nothing is holding it now.", style = MastType.body, color = colors.fog)
                }

                is Stop.Lock -> {
                    val until = stop.restriction.until
                    Text("This phone is locked", style = MastType.headline, color = colors.ink)
                    if (until != null) {
                        Gap(8.dp)
                        Countdown(until - now)
                        Text("Until ${dayAndClock(until, now)}.", style = MastType.strong, color = colors.brass)
                    }
                    if (until == null && sentence != null) {
                        Gap(16.dp)
                        Text(sentence, style = MastType.body, color = colors.fog)
                    }
                    // Calls, what the lock leaves open, and anything an older "always open" rule covers.
                    val open = remember(stop) {
                        val at = System.currentTimeMillis()
                        val standing = Mast.device.rules(at).filter { it.draft.allow }.flatMap { it.draft.apps }
                        (listOfNotNull(MastApp.enforcer.dialer) + stop.action.allow + standing).distinct()
                            .filter { context.packageManager.getLaunchIntentForPackage(it) != null }
                            .filter { MastApp.enforcer.stopFor(it, at) == null }
                    }
                    if (open.isNotEmpty()) {
                        Heading("Still open")
                        for (allowed in open) AppRow(allowed, onClick = { onOpen(allowed) })
                    }
                }

                is Stop.Block -> {
                    AppIcon(app, 56.dp)
                    Gap(20.dp)
                    Text("$name is blocked", style = MastType.headline, color = colors.ink)
                    Gap(12.dp)
                    Text(blockReason(stop, rule, current.multiDevice, now), style = MastType.strong, color = colors.brass)
                    if (rule != null && rule.shared && rule.contributions.size > 1) {
                        Gap(8.dp)
                        Text(AccountWords.deviceBreakdown(rule.contributions) + ".", style = MastType.small, color = colors.fog)
                    }
                    if (sentence != null) {
                        Gap(12.dp)
                        Text(sentence, style = MastType.body, color = colors.fog)
                    }
                    if (rule != null && !rule.fromThisDevice && !rule.senderName.isNullOrBlank()) {
                        Gap(8.dp)
                        Quiet("Set on ${rule.senderName}.")
                    }
                }

                is Stop.Friction -> Friction(app, name, stop, sentence, onOpen)
            }
        }
        Column(Modifier.padding(top = 12.dp, bottom = 16.dp)) {
            when (stop) {
                null -> {
                    PrimaryButton("Open $name") { onOpen(app) }
                    TextAction("Go home", color = colors.fog, onClick = onHome)
                }
                is Stop.Friction -> TextAction("Not now, go home", color = colors.fog, onClick = onHome)
                else -> {
                    PrimaryButton("Go home", onClick = onHome)
                    Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                        TextAction("See this rule", color = colors.fog) { onRule(stop.restriction.ruleId) }
                    }
                }
            }
        }
    }
}

/** Why a block is holding, with its numbers: the limit used, and when it lifts. */
private fun blockReason(stop: Stop.Block, rule: RuleView?, multiDevice: Boolean, now: Long): String {
    val until = stop.restriction.until
    val lifts = until?.let { "Opens again ${atTime(it, now)}." }
    val progress = rule?.progress
    val across = if (rule?.shared == true && (multiDevice || rule.contributions.size > 1)) " across your devices" else ""
    val used = when (val limit = rule?.draft?.limit) {
        null -> null
        is Limit.Time -> progress?.let { "You've used ${duration(it.value.toLong())} of ${duration(it.limit.toLong())}$across." }
        is Limit.Opens -> "You've opened it ${limit.count} times$across."
    }
    return listOfNotNull(used, lifts).joinToString(" ").ifEmpty { "A rule you set is holding it." }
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
            Text(number, style = MastType.figure, color = colors.ink, modifier = Modifier.alignByBaseline())
            Text(unit, style = MastType.figureUnit, color = colors.fog, modifier = Modifier.alignByBaseline().padding(end = 8.dp))
        }
    }
}

/** A pause, a question, or both, before [app] opens. */
@Composable
private fun Friction(app: String, name: String, stop: Stop.Friction, sentence: String?, onOpen: (String) -> Unit) {
    // Counted from when this screen came up; leaving it starts the wait again.
    val started = remember(app) { System.currentTimeMillis() }
    val now = rememberNow(250)
    val left = ((started + stop.seconds * 1000L - now + 999) / 1000).coerceAtLeast(0)
    var reason by remember(app) { mutableStateOf("") }
    val answered = !stop.askWhy || reason.trim().length >= 3

    AppIcon(app, 56.dp)
    Gap(20.dp)
    if (stop.seconds > 0) {
        Text(if (left > 0) "$name opens in" else "$name is ready", style = MastType.headline, color = colors.ink)
        if (left > 0) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.Bottom) {
                Text("$left", style = MastType.figure, color = colors.brass, modifier = Modifier.alignByBaseline())
                Text("s", style = MastType.figureUnit, color = colors.fog, modifier = Modifier.alignByBaseline())
            }
        } else {
            Gap(12.dp)
        }
    } else {
        Text("What are you opening $name for?", style = MastType.headline, color = colors.ink)
        Gap(12.dp)
    }
    // With only the question, the heading has already said everything the rule does.
    if (sentence != null && stop.seconds > 0) Text(sentence, style = MastType.body, color = colors.fog)
    if (stop.askWhy) {
        Gap(20.dp)
        if (stop.seconds > 0) {
            Text("What are you opening it for?", style = MastType.strong, color = colors.ink, modifier = Modifier.padding(bottom = 8.dp))
        }
        OutlinedTextField(
            value = reason,
            onValueChange = { reason = it.take(200) },
            placeholder = { Text("A few words", color = colors.fog) },
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
            modifier = Modifier.fillMaxWidth(),
        )
    }
    Gap(24.dp)
    PrimaryButton("Open $name", enabled = left == 0L && answered) {
        val at = System.currentTimeMillis()
        if (stop.askWhy) Mast.device.statedIntent(app, reason.trim(), at)
        Mast.device.receipt(ReceiptOutcome.ENFORCED, stop.restriction.ruleId, if (stop.askWhy) "intent" else "wait", app, null, at)
        MastApp.enforcer.passFriction(app, stop.rules)
        onOpen(app)
    }
}
