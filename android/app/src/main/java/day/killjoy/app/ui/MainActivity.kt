package day.killjoy.app.ui

import android.content.Context
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import day.killjoy.app.core.Killjoy
import androidx.compose.ui.unit.dp
import day.killjoy.app.platform.KilljoyService
import uniffi.killjoy_ffi.RuleDraft

/** A screen, and what it needs to know to show itself. */
sealed interface Route {
    data object Today : Route
    data object Rules : Route
    data object Settings : Route
    data object Onboarding : Route
    data object FirstRuleSetup : Route
    data object NewRule : Route
    data object Json : Route

    /** The editor, starting from [draft]. [forMinutes] makes it a one-off rule of that length. */
    class Editor(val heading: String, draft: RuleDraft, val forMinutes: Int? = null) : Route {
        // Lives as long as this editor is on the stack, including visits to Places.
        val currentDraft = androidx.compose.runtime.mutableStateOf(draft)
    }
    data class Rule(val id: String) : Route
    data class App(val app: String) : Route
    data class Site(val site: String) : Route
    data object Devices : Route
    data class DeviceDetail(val id: String) : Route
    data object Places : Route
    data object Account : Route
    data class AccountLink(
        val mode: AccountLinkMode,
        val sameDevice: Boolean = true,
        val attempt: Long = System.nanoTime(),
    ) : Route
    data object CreateAccount : Route
    data object JoinAccount : Route
    data object JoinAsPerson : Route
    data object InvitePerson : Route
    data object AdmitDevice : Route
    data object Proposals : Route
    data object MissingRules : Route
    data class Proposal(val id: String) : Route
}

private val tabs = listOf(Route.Today to "Today", Route.Rules to "Rules", Route.Proposals to "Inbox", Route.Settings to "Settings")

/**
 * What every screen needs to know: whether this phone is on an account and
 * still a member of it, whether it was removed, and how many proposals wait.
 */
private data class Frame(val linked: Boolean, val removed: Boolean, val waiting: Int)

/** Where the person is: a stack of screens, the last on top. */
class Nav(start: Route) {
    val stack = mutableStateListOf(start)
    val top: Route get() = stack.last()

    fun go(route: Route) {
        stack += route
    }

    fun back() {
        if (stack.size > 1) stack.removeAt(stack.lastIndex)
    }

    /** Leaves everything open and starts again from [route]. */
    fun reset(vararg route: Route) {
        stack.clear()
        stack.addAll(route)
    }
}

class MainActivity : ComponentActivity() {
    private lateinit var nav: Nav

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        KilljoyService.start(this)
        nav = Nav(if (Setup.done(this)) Route.Today else Route.Onboarding)
        open(intent)
        setContent { KilljoyTheme { Screens(nav) } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        open(intent)
    }

    /**
     * Handles incoming intents: the `/app/return` App Link (which closes the
     * sign-in Custom Tab and delivers the one-time return code), block screen
     * rule links, and proposal notifications.
     */
    private fun open(intent: Intent) {
        if (Killjoy.isDebuggable(this)) {
            if (intent.hasExtra(EXTRA_DEBUG_ACCOUNTS_URL)) {
                Killjoy.setDebugAccountsUrl(this, intent.getStringExtra(EXTRA_DEBUG_ACCOUNTS_URL))
            }
        }
        val data = intent.data
        if (intent.action == Intent.ACTION_VIEW && data != null && data.path == "/app/return") {
            val hostOk = data.host == "accounts.killjoy.day" ||
                (Killjoy.isDebuggable(this) && data.host == "127.0.0.1")
            val linkId = data.getQueryParameter("link")?.trim().orEmpty()
            val code = data.getQueryParameter("code")?.trim().orEmpty()
            if (hostOk && linkId.isNotEmpty() && code.isNotEmpty()) {
                Killjoy.deliverAccountReturn(linkId, code)
                return
            }
        }
        if (nav.top == Route.Onboarding) return
        intent.getStringExtra(EXTRA_RULE)?.let { nav.reset(Route.Rules, Route.Rule(it)) }
        if (intent.getBooleanExtra(EXTRA_PROPOSALS, false)) nav.reset(Route.Proposals)
    }

    companion object {
        private const val EXTRA_RULE = "rule"
        private const val EXTRA_PROPOSALS = "proposals"
        private const val EXTRA_DEBUG_ACCOUNTS_URL = "day.killjoy.DEBUG_ACCOUNTS_URL"

        fun showProposals(context: Context): Intent =
            Intent(context, MainActivity::class.java).putExtra(EXTRA_PROPOSALS, true).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

        fun showRule(context: Context, ruleId: String): Intent =
            Intent(context, MainActivity::class.java).putExtra(EXTRA_RULE, ruleId).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    }
}

/** Whether the first-run walk-through has been finished on this phone. */
object Setup {
    private fun prefs(context: Context) = context.getSharedPreferences("setup", Context.MODE_PRIVATE)

    fun done(context: Context): Boolean = prefs(context).getBoolean("done", false)

    fun finish(context: Context) = prefs(context).edit().putBoolean("done", true).apply()
}

@Composable
private fun Screens(nav: Nav) {
    BackHandler(enabled = nav.stack.size > 1) { nav.back() }
    val holder = rememberSaveableStateHolder()
    val revision by Killjoy.revision.collectAsState()
    val frame = rememberPolled(5_000, revision) {
        runCatching {
            val status = Killjoy.device.status()
            // A removed phone can no longer act for the account, so it has no inbox.
            val member = status.account != null && !status.removed
            // The inbox counts proposals, rules about this person waiting to accept, and incoming unlock requests.
            Frame(
                member,
                status.removed,
                if (member) Killjoy.device.proposals().size + rulesAwaitingYou(System.currentTimeMillis()).size + unlockRequestsForYou().size else 0,
            )
        }.getOrNull()
    }
    Column(
        Modifier
            .fillMaxSize()
            .background(colors.page)
            .windowInsetsPadding(WindowInsets.safeDrawing),
    ) {
        // Settings and the devices list explain the removal at length, so the banner would say it twice.
        val explained = setOf(Route.Account, Route.JoinAccount, Route.Onboarding, Route.FirstRuleSetup, Route.Settings, Route.Devices)
        if (frame?.removed == true && nav.top !in explained && nav.top !is Route.AccountLink) {
            RemovedBanner { nav.go(Route.Account) }
        }
        AnimatedContent(
            targetState = nav.stack.size to nav.top,
            transitionSpec = { fadeIn(tween(160)) togetherWith fadeOut(tween(90)) },
            label = "screen",
            modifier = Modifier.weight(1f),
        ) { (depth, route) ->
            // Each place in the stack keeps its own scroll position and choices.
            holder.SaveableStateProvider("$depth:$route".hashCode()) {
                Box(Modifier.fillMaxSize()) {
                    when (route) {
                        Route.Today -> TodayScreen(nav)
                        Route.Rules -> RulesScreen(nav)
                        Route.Settings -> SettingsScreen(nav)
                        Route.Onboarding -> Onboarding(nav)
                        Route.FirstRuleSetup -> Onboarding(nav, firstRule = true)
                        Route.NewRule -> NewRuleScreen(nav)
                        Route.Json -> JsonRuleScreen(nav)
                        is Route.Editor -> RuleEditor(nav, route)
                        is Route.Rule -> RuleDetail(nav, route.id)
                        is Route.App -> AppDetail(nav, route.app)
                        is Route.Site -> SiteDetail(nav, route.site)
                        Route.Devices -> DevicesScreen(nav)
                        is Route.DeviceDetail -> DeviceDetailScreen(nav, route.id)
                        Route.Places -> PlacesScreen(nav)
                        Route.Account -> AccountScreen(nav)
                        is Route.AccountLink -> AccountLinkScreen(nav, route.mode, route.sameDevice)
                        Route.CreateAccount -> CreateAccountScreen(nav)
                        Route.JoinAccount -> JoinAccountScreen(nav)
                        Route.JoinAsPerson -> JoinAccountScreen(nav, asPerson = true)
                        Route.InvitePerson -> InvitePersonScreen(nav)
                        Route.AdmitDevice -> AdmitScreen(nav)
                        Route.Proposals -> ProposalsScreen(nav)
                        Route.MissingRules -> MissingRulesScreen(nav)
                        is Route.Proposal -> ProposalScreen(nav, route.id)
                    }
                }
            }
        }
        if (nav.stack.size == 1 && tabs.any { it.first == nav.top }) TabBar(nav, frame)
    }
}

@Composable
private fun TabBar(nav: Nav, frame: Frame?) {
    Column {
        Divider()
        // Scrolls sideways rather than clipping when the font is large.
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = Gutter - 12.dp)) {
            for ((route, label) in tabs) {
                // The inbox is for what other people, apps and agents ask of you; a phone on its own has none.
                if (route == Route.Proposals && frame?.linked != true && nav.top != Route.Proposals) continue
                val waiting = if (route == Route.Proposals) frame?.waiting ?: 0 else 0
                val name = if (waiting > 0) "$label $waiting" else label
                val selected = nav.top == route
                Column(
                    Modifier
                        .selectable(selected = selected, role = Role.Tab) { nav.reset(route) }
                        .padding(horizontal = 12.dp)
                        .padding(top = 14.dp, bottom = 12.dp),
                    horizontalAlignment = Alignment.Start,
                ) {
                    Text(
                        name,
                        style = KilljoyType.strong,
                        color = if (selected) colors.ink else colors.soft,
                        modifier = if (route == Route.Proposals) {
                            Modifier.semantics { contentDescription = if (waiting == 0) label else "$label, $waiting waiting" }
                        } else {
                            Modifier
                        },
                    )
                    Box(
                        Modifier
                            .padding(top = 5.dp)
                            .width(18.dp)
                            .height(3.dp)
                            .background(if (selected) colors.ink else colors.page),
                    )
                }
            }
        }
    }
}
