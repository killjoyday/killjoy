package day.killjoy.app.ui

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Context
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import day.killjoy.app.BuildCapabilities
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Requirement
import uniffi.killjoy_ffi.DeviceException
import uniffi.killjoy_ffi.RuleDraft

/** What the walk-through says about each permission: title, one sentence, and what happens if skipped. */
private class Ask(val requirement: Requirement, val title: String, val body: String, val skipped: String)

private val asks = listOf(
    Ask(
        Requirement.Accessibility,
        "See which app is open",
        "Lets Killjoy see the active app and browser site so it can enforce your rules, without reading anything else on screen.",
        skipped = "Killjoy can’t detect or block apps until you enable this.",
    ),
    Ask(
        Requirement.Notifications,
        "Allow notifications",
        "Keeps Killjoy running in the background and alerts you to requests.",
        skipped = "You may miss requests and alerts.",
    ),
    Ask(
        Requirement.Battery,
        "Disable battery restrictions",
        "Let Killjoy keep running in the background.",
        skipped = "Android may pause blocking when your phone is idle.",
    ),
)

fun openSettings(context: Context, requirement: Requirement) {
    try {
        context.startActivity(requirement.settingsIntent(context))
    } catch (_: ActivityNotFoundException) {
        // Some phones leave a settings screen out; the app's own settings page is always there.
        context.startActivity(
            android.content.Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                .setData(android.net.Uri.fromParts("package", context.packageName, null)),
        )
    }
}

/** Leave setup open on failure so the picker retains the selected apps. */
internal fun saveAllowedApps(apps: List<String>, save: (RuleDraft) -> Unit): String? {
    if (apps.isEmpty()) return null
    return try {
        save(blankDraft().copy(allow = true, apps = apps))
        null
    } catch (_: DeviceException) {
        "Couldn’t save your allowed apps. Try again or clear the selection to continue without them."
    }
}

/** The first run: what Killjoy is, each permission with its reason, and the apps that must always work. */
@Composable
fun Onboarding(nav: Nav, firstRule: Boolean = false) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    var step by rememberSaveable { mutableIntStateOf(if (firstRule) 1 else 0) }
    val activeAsks = remember { asks.filter { it.requirement in Requirement.available } }
    val steps = activeAsks.size + 2
    val now = rememberNow(1_000)
    val accountLinked = rememberPolled(5_000, revision) {
        runCatching {
            val status = Killjoy.device.status()
            status.account != null && !status.removed
        }.getOrDefault(false)
    } ?: false

    var saveError by remember { mutableStateOf<String?>(null) }

    fun finish(alwaysOpen: List<String>) {
        saveError = saveAllowedApps(alwaysOpen) { Killjoy.device.addRule(it, System.currentTimeMillis()) }
        if (saveError != null) return
        if (alwaysOpen.isNotEmpty()) {
            Killjoy.rulesChanged()
            KilljoyApp.enforcer.recheck()
        }
        Setup.finish(context)
        if (firstRule) nav.reset(Route.Today, Route.NewRule) else nav.reset(Route.Today)
    }

    BackHandler(enabled = step > 0) { step -= 1 }

    when {
        step == 0 -> if (accountLinked) {
            Page(footer = { PrimaryButton("Set up Killjoy") { step = 1 } }) {
                Gap(56.dp)
                Text("killjoy", style = KilljoyType.wordmark, color = colors.ink)
                Gap(16.dp)
                Text(
                    "You tell it when to stop you, and it does, however you feel about that at the time.",
                    style = KilljoyType.sentence,
                    color = colors.ink,
                )
            }
        } else {
            Page(
                footer = {
                    // Signing in joins an existing account, or starts a new one if none exists yet.
                    PrimaryButton("Get started") { nav.go(Route.AccountLink(AccountLinkMode.SignIn)) }
                    TextAction("Pair with another device") { nav.go(Route.JoinAccount) }
                    TextAction("Use on this phone only", color = colors.soft) { step = 1 }
                },
            ) {
                Gap(40.dp)
                Text("killjoy", style = KilljoyType.wordmark, color = colors.ink)
                Gap(14.dp)
                Text(
                    "You tell it when to stop you, and it does, however you feel about that at the time.",
                    style = KilljoyType.sentence,
                    color = colors.ink,
                )
                Gap(20.dp)
                Text("Sign in or create a free account to sync rules and screen time across devices.", style = KilljoyType.body, color = colors.ink)
                Gap(12.dp)
                SignInPrivacyNote()
            }
        }

        step <= activeAsks.size -> {
            val ask = activeAsks[step - 1]
            val disclosure = disclosureFor(ask.requirement)
            val granted = remember(now, step) { ask.requirement.isGranted(context) }
            var notificationDeclined by rememberSaveable { mutableStateOf(false) }
            val askPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
                if (!allowed) notificationDeclined = true
            }
            val requestHere = ask.requirement == Requirement.Notifications &&
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && !notificationDeclined
            val openLabel = when {
                requestHere -> "Allow notifications"
                disclosure != null -> "Agree and open settings"
                else -> "Open settings"
            }
            val skipLabel = if (disclosure != null) "Decline" else "Not now"
            Page(
                onBack = { step -= 1 },
                footer = {
                    if (granted) {
                        PrimaryButton("Continue") { step += 1 }
                    } else {
                        PrimaryButton(openLabel) {
                            if (requestHere) {
                                askPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
                            } else {
                                openSettings(context, ask.requirement)
                            }
                        }
                        TextAction(skipLabel, color = colors.soft) { step += 1 }
                    }
                },
            ) {
                Quiet("Step $step of ${steps - 1}", Modifier.padding(top = 4.dp, bottom = 12.dp))
                Text(ask.title, style = KilljoyType.headline, color = colors.ink)
                Gap(12.dp)
                if (disclosure != null && !granted) {
                    for ((index, paragraph) in disclosure.paragraphs.withIndex()) {
                        if (index > 0) Gap(10.dp)
                        Text(paragraph, style = KilljoyType.body, color = colors.ink)
                    }
                } else {
                    Text(ask.body, style = KilljoyType.body, color = colors.ink)
                    if (ask.requirement == Requirement.Battery && !BuildCapabilities.directBatteryExemption && !granted) {
                        Gap(8.dp)
                        Quiet("In battery settings, find Killjoy and set it to Unrestricted.")
                    }
                }
                Gap(14.dp)
                if (granted) {
                    Text("Enabled", style = KilljoyType.strong, color = colors.ink)
                } else {
                    Text(
                        ask.skipped,
                        style = KilljoyType.small,
                        color = colors.soft,
                    )
                }
            }
        }

        else -> AppPicker(
            title = "Always allowed apps",
            error = saveError,
            note = "Phone calls are always allowed. Choose any other apps that should stay open regardless of future rules, such as maps, banking, or family messaging.",
            apps = emptyList(),
            categories = null,
            done = if (firstRule) "Make your first rule" else "Finish",
            onBack = {
                saveError = null
                step -= 1
            },
            onDone = { apps, _, _ -> finish(apps) },
        )
    }
}
