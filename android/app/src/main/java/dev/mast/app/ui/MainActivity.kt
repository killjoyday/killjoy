package dev.mast.app.ui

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
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import dev.mast.app.platform.MastService
import uniffi.mast_ffi.RuleDraft

/** A screen, and what it needs to know to show itself. */
sealed interface Route {
    data object Today : Route
    data object Rules : Route
    data object Settings : Route
    data object Onboarding : Route
    data object NewRule : Route
    data object Json : Route

    /** The editor, starting from [draft]. [forMinutes] makes it a one-off rule of that length. */
    data class Editor(val heading: String, val draft: RuleDraft, val forMinutes: Int? = null) : Route
    data class Rule(val id: String) : Route
    data class App(val app: String) : Route
    data object Devices : Route
    data class DeviceDetail(val id: String) : Route
    data object CreateAccount : Route
    data object JoinAccount : Route
    data object AdmitDevice : Route
}

private val tabs = listOf(Route.Today to "Today", Route.Rules to "Rules", Route.Settings to "Settings")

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
        MastService.start(this)
        nav = Nav(if (Setup.done(this)) Route.Today else Route.Onboarding)
        open(intent)
        setContent { MastTheme { Screens(nav) } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        open(intent)
    }

    /** The block screen links here to show the rule that stopped an app. */
    private fun open(intent: Intent) {
        val rule = intent.getStringExtra(EXTRA_RULE) ?: return
        if (nav.top != Route.Onboarding) nav.reset(Route.Rules, Route.Rule(rule))
    }

    companion object {
        private const val EXTRA_RULE = "rule"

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
    Column(
        Modifier
            .fillMaxSize()
            .background(colors.page)
            .windowInsetsPadding(WindowInsets.safeDrawing),
    ) {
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
                        Route.NewRule -> NewRuleScreen(nav)
                        Route.Json -> JsonRuleScreen(nav)
                        is Route.Editor -> RuleEditor(nav, route)
                        is Route.Rule -> RuleDetail(nav, route.id)
                        is Route.App -> AppDetail(nav, route.app)
                        Route.Devices -> DevicesScreen(nav)
                        is Route.DeviceDetail -> DeviceDetailScreen(nav, route.id)
                        Route.CreateAccount -> CreateAccountScreen(nav)
                        Route.JoinAccount -> JoinAccountScreen(nav)
                        Route.AdmitDevice -> AdmitDeviceScreen(nav)
                    }
                }
            }
        }
        if (nav.stack.size == 1 && tabs.any { it.first == nav.top }) TabBar(nav)
    }
}

@Composable
private fun TabBar(nav: Nav) {
    Column {
        Divider()
        Row(Modifier.fillMaxWidth().padding(horizontal = Gutter - 12.dp)) {
            for ((route, name) in tabs) {
                val selected = nav.top == route
                Column(
                    Modifier
                        .selectable(selected = selected, role = Role.Tab) { nav.reset(route) }
                        .padding(horizontal = 12.dp)
                        .padding(top = 14.dp, bottom = 12.dp),
                    horizontalAlignment = Alignment.Start,
                ) {
                    Text(name, style = MastType.strong, color = if (selected) colors.ink else colors.fog)
                    Box(
                        Modifier
                            .padding(top = 5.dp)
                            .width(18.dp)
                            .height(3.dp)
                            .background(if (selected) colors.brass else colors.page),
                    )
                }
            }
        }
    }
}
