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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Requirement
import uniffi.killjoy_ffi.DeviceException

/** What the walk-through says about each permission: what to do, and what happens without it. */
private class Ask(val requirement: Requirement, val title: String, val body: String, val how: String, val without: String)

private val asks = listOf(
    Ask(
        Requirement.Accessibility,
        "See which app is open",
        "Killjoy uses Android's accessibility service to track active apps, picture-in-picture windows, and browser URLs so it can enforce your rules. Nothing else on screen is read.",
        "Select Killjoy on the next screen and turn it on.",
        "Required to enforce rules.",
    ),
    Ask(
        Requirement.UsageAccess,
        "Import usage history",
        "Lets Killjoy load the past week of usage from Android and fill gaps if background tracking stops.",
        "Allow usage access for Killjoy on the next screen.",
        "Optional; without it history starts today.",
    ),
    Ask(
        Requirement.NotificationAccess,
        "Count notifications",
        "Counts notifications per app and sees when tapping one opens an app. Notification text isn't stored.",
        "Allow notification access for Killjoy on the next screen.",
        "Optional; without it notifications aren't counted.",
    ),
    Ask(
        Requirement.Notifications,
        "Allow notifications",
        "Required by Android to keep Killjoy running in the background with a silent notification, and to alert you to inbox items.",
        "Allow notifications when prompted.",
        "Without it, Android may stop Killjoy in the background.",
    ),
    Ask(
        Requirement.Battery,
        "Disable battery restrictions",
        "Battery optimization can pause background apps and interrupt active rules.",
        "Allow unrestricted battery use for Killjoy.",
        "Without it, rules may stop working when the phone is idle.",
    ),
    Ask(
        Requirement.DeviceAdmin,
        "Prevent easy uninstall",
        "Prevents Killjoy from being uninstalled without turning off device admin first, and allows rules to lock the screen.",
        "Activate Killjoy as a device admin on the next screen.",
        "Optional; without it Killjoy can be uninstalled at any time.",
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

/** The first run: what Killjoy is, each permission with its reason, and the apps that must always work. */
@Composable
fun Onboarding(nav: Nav) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    var step by rememberSaveable { mutableIntStateOf(0) }
    val steps = asks.size + 2
    val now = rememberNow(1_000)
    val accountLinked = rememberPolled(5_000, revision) {
        runCatching {
            val status = Killjoy.device.status()
            status.account != null && !status.removed
        }.getOrDefault(false)
    } ?: false

    fun finish(alwaysOpen: List<String>) {
        if (alwaysOpen.isNotEmpty()) {
            try {
                Killjoy.device.addRule(blankDraft().copy(allow = true, apps = alwaysOpen), System.currentTimeMillis())
                Killjoy.rulesChanged()
                KilljoyApp.enforcer.recheck()
            } catch (_: DeviceException) {
                // The apps can be added again from Rules.
            }
        }
        Setup.finish(context)
        nav.reset(Route.Today)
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
                Gap(20.dp)
                Text(
                    "Rules take effect at once and wait out the delay you chose before they can be removed.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
            }
        } else {
            Page(
                footer = {
                    // Signing in joins the person's account, or makes one if the sign-in has none.
                    PrimaryButton("Sign in") { nav.go(Route.AccountLink(AccountLinkMode.SignIn)) }
                    TextAction("Pair with a device") { nav.go(Route.JoinAccount) }
                    TextAction("Use on this phone only", color = colors.soft) { step = 1 }
                },
            ) {
                Gap(24.dp)
                Text("killjoy", style = KilljoyType.wordmark, color = colors.ink)
                Gap(12.dp)
                Text(
                    "You tell it when to stop you, and it does, however you feel about that at the time.",
                    style = KilljoyType.sentence,
                    color = colors.ink,
                )
                Gap(14.dp)
                Text(
                    "Rules take effect at once and wait out the delay you chose before they can be removed.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                Gap(20.dp)
                SignInPrivacyNote()
            }
        }

        step <= asks.size -> {
            val ask = asks[step - 1]
            val granted = remember(now, step) { ask.requirement.isGranted(context) }
            val askPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
                if (!allowed) openSettings(context, ask.requirement)
            }
            Page(
                onBack = { step -= 1 },
                footer = {
                    if (granted) {
                        PrimaryButton("Continue") { step += 1 }
                    } else {
                        PrimaryButton("Open settings") {
                            if (ask.requirement == Requirement.Notifications && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                askPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
                            } else {
                                openSettings(context, ask.requirement)
                            }
                        }
                        TextAction("Not now", color = colors.soft) { step += 1 }
                    }
                },
            ) {
                Quiet("Step $step of ${steps - 1}", Modifier.padding(top = 4.dp, bottom = 12.dp))
                Text(ask.title, style = KilljoyType.headline, color = colors.ink)
                Gap(16.dp)
                Text(ask.body, style = KilljoyType.body, color = colors.ink)
                Gap(20.dp)
                if (granted) {
                    Text("Enabled", style = KilljoyType.strong, color = colors.ink)
                } else {
                    Text(ask.how, style = KilljoyType.body, color = colors.soft)
                    Gap(8.dp)
                    Text(ask.without, style = KilljoyType.small, color = colors.soft)
                }
            }
        }

        else -> AppPicker(
            title = "Always allowed apps",
            note = "Phone calls are always allowed. Choose any other apps that should stay open regardless of future rules, such as maps, banking, or family messaging.",
            apps = emptyList(),
            categories = null,
            done = "Finish",
            onBack = { step -= 1 },
            onDone = { apps, _, _ -> finish(apps) },
        )
    }
}
