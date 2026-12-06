package dev.mast.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.platform.Apps
import dev.mast.app.platform.Requirement
import dev.mast.app.platform.ServiceState

@Composable
fun SettingsScreen(nav: Nav) {
    val context = LocalContext.current
    val now = rememberNow(1_000)
    val granted = remember(now) { Requirement.entries.associateWith { it.isGranted(context) } }
    Page(title = "Settings") {
        Text("Permissions", style = MastType.title, color = colors.ink, modifier = Modifier.padding(bottom = 10.dp))
        for (requirement in Requirement.entries) {
            val on = granted[requirement] == true
            Row(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .clickable(onClickLabel = if (on) "Open settings" else "Turn on", role = Role.Button) { openSettings(context, requirement) }
                    .padding(vertical = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(requirement.title, style = MastType.strong, color = colors.ink)
                    Quiet(requirement.why)
                }
                Text(if (on) "On" else "Turn on", style = MastType.label, color = if (on) colors.fog else colors.flare)
            }
        }

        Heading("This phone")
        val enforcing = MastApp.enforcer.enforceable.isNotEmpty()
        Fact("Enforcing rules", if (enforcing) "Yes" else "No", if (enforcing) colors.fog else colors.flare)
        Fact("Counting usage", if (ServiceState.foregroundServiceRunning) "Yes" else "No")
        Fact("The day starts at", minuteOfDay(DAY_STARTS))
        MastApp.enforcer.dialer?.let { Fact("Always open", Apps.label(context, it)) }
        Fact("Other devices", "Not linked")
        Gap(8.dp)
        Quiet("Everything Mast records stays on this phone. Linking your other devices, so one limit counts across all of them, comes later.")

        Heading("About")
        val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty() }
        Fact("Mast", version)
        Fact("Rule model", "Version ${Mast.modelVersion}")
        ServiceState.lastTamper?.let { Fact("Last interference", it, colors.flare) }
        Gap(8.dp)
        TextAction("Go through setup again") { nav.go(Route.Onboarding) }
    }
}
