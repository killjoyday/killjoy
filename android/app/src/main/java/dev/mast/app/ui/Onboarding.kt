package dev.mast.app.ui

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
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Requirement
import uniffi.mast_ffi.DeviceException

/** What the walk-through says about each permission: what to do, and what happens without it. */
private class Ask(val requirement: Requirement, val title: String, val body: String, val how: String, val without: String)

private val asks = listOf(
    Ask(
        Requirement.Accessibility,
        "Let Mast see which app is open",
        "This is how Mast counts your time and steps in when a rule says to. It sees which app is in front, or playing in a floating mini viewer, and which site a browser is showing. Nothing else that is on the screen.",
        "On the next screen, open Mast and turn it on.",
        "Without it, rules can't be enforced.",
    ),
    Ask(
        Requirement.UsageAccess,
        "Bring in your last week",
        "Android keeps its own record of which apps you used. With this, Mast starts with the past week filled in and covers any time its own tracking wasn't running.",
        "On the next screen, allow usage access for Mast.",
        "Without it, your history starts today.",
    ),
    Ask(
        Requirement.NotificationAccess,
        "Count notifications",
        "Mast counts how many notifications each app sends and notices when one pulls you in. It doesn't keep what they say.",
        "On the next screen, allow notification access for Mast.",
        "Without it, notifications aren't counted.",
    ),
    Ask(
        Requirement.Notifications,
        "Keep Mast running",
        "Android only lets an app keep working in the background if it shows a notification. Mast's is silent and stays out of the way.",
        "Allow notifications when Android asks.",
        "Without it, Android may stop Mast without telling you.",
    ),
    Ask(
        Requirement.Battery,
        "Don't let Android put it to sleep",
        "Battery saving stops apps that work in the background, which would quietly switch your rules off.",
        "Allow Mast to run without battery restrictions.",
        "Without it, rules can stop working after the phone has been idle.",
    ),
    Ask(
        Requirement.DeviceAdmin,
        "Make it hard to get rid of",
        "A rule you can delete in two taps doesn't hold. As a device admin, Mast can't be uninstalled until that is turned off again, and it can lock the screen.",
        "Activate Mast as a device admin on the next screen.",
        "Without it, uninstalling Mast removes every rule at once.",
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

/** The first run: what Mast is, each permission with its reason, and the apps that must always work. */
@Composable
fun Onboarding(nav: Nav) {
    val context = LocalContext.current
    var step by rememberSaveable { mutableIntStateOf(0) }
    val steps = asks.size + 2
    val now = rememberNow(1_000)

    fun finish(alwaysOpen: List<String>) {
        if (alwaysOpen.isNotEmpty()) {
            try {
                Mast.device.addRule(blankDraft().copy(allow = true, apps = alwaysOpen), System.currentTimeMillis())
                Mast.rulesChanged()
                MastApp.enforcer.recheck()
            } catch (_: DeviceException) {
                // The apps can be added again from Rules.
            }
        }
        Setup.finish(context)
        nav.reset(Route.Today)
    }

    BackHandler(enabled = step > 0) { step -= 1 }

    when {
        step == 0 -> Page(footer = { PrimaryButton("Set up Mast") { step = 1 } }) {
            Gap(56.dp)
            Text("Mast", style = MastType.figure, color = colors.ink)
            Gap(16.dp)
            Text(
                "Decide how you want to use your phone while you're thinking clearly. Mast holds you to it when you're not.",
                style = MastType.sentence,
                color = colors.ink,
            )
            Gap(20.dp)
            Text(
                "A rule starts the moment you add it, and takes as long to remove as you said it should. Everything stays on this phone until you link your other devices.",
                style = MastType.body,
                color = colors.fog,
            )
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
                        TextAction("Not now", color = colors.fog) { step += 1 }
                    }
                },
            ) {
                Quiet("Step $step of ${steps - 1}", Modifier.padding(top = 4.dp, bottom = 12.dp))
                Text(ask.title, style = MastType.headline, color = colors.ink)
                Gap(16.dp)
                Text(ask.body, style = MastType.body, color = colors.ink)
                Gap(20.dp)
                if (granted) {
                    Text("Done. This is on.", style = MastType.strong, color = colors.tide)
                } else {
                    Text(ask.how, style = MastType.body, color = colors.fog)
                    Gap(8.dp)
                    Text(ask.without, style = MastType.small, color = colors.fog)
                }
            }
        }

        else -> AppPicker(
            title = "What must always work?",
            note = "Calls always work. Pick anything else you need to be able to reach whatever you block later: maps, your bank, the app your family messages you on. " +
                "Apps you choose now stay open through every rule you add afterwards.",
            apps = emptyList(),
            categories = null,
            done = "Finish",
            onBack = { step -= 1 },
            onDone = { apps, _, _ -> finish(apps) },
        )
    }
}
