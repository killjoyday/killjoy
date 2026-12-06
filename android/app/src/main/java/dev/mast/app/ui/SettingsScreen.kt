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
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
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
import uniffi.mast_ffi.DeviceInfoView
import uniffi.mast_ffi.DeviceStatus

private class SettingsAccountData(
    val status: DeviceStatus,
    val devices: List<DeviceInfoView>,
    val hasBlocks: Boolean,
    val canInvite: Boolean,
)

@Composable
fun SettingsScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Mast.revision.collectAsState()
    val now = rememberNow(1_000)
    val granted = remember(now) { Requirement.entries.associateWith { it.isGranted(context) } }
    val accountData = rememberPolled(4_000, revision) { at ->
        SettingsAccountData(
            status = Mast.device.status(),
            devices = Mast.device.devices(),
            hasBlocks = Mast.device.rules(at).any { !it.draft.allow },
            canInvite = Mast.device.canInvitePerson(),
        )
    }

    Page(title = "Settings") {
        Text("Account and devices", style = MastType.title, color = colors.ink, modifier = Modifier.padding(bottom = 10.dp))
        val status = accountData?.status
        val account = status?.account
        when {
            status == null -> Quiet("Loading…")
            account == null -> {
                Text(
                    "This phone is running on its own. Link an account so rules and daily limits work across your phone and computers.",
                    style = MastType.body,
                    color = colors.fog,
                )
                if (accountData.hasBlocks) {
                    Gap(8.dp)
                    Quiet("Remove active standalone rules before linking an account, so none are left behind.")
                }
                Gap(8.dp)
                TextAction("Join an existing account") { nav.go(Route.JoinAccount) }
                TextAction("Create a new account") { nav.go(Route.CreateAccount) }
                TextAction("Join someone's account as a new person") { nav.go(Route.JoinAsPerson) }
            }
            status.removed -> {
                RemovedDeviceNotice(onRejoin = { nav.go(Route.JoinAccount) }, onJoinAsPerson = { nav.go(Route.JoinAsPerson) })
            }
            else -> {
                val activeCount = accountData.devices.count { it.valid && it.kind == "device" }
                val (syncLabel, tone) = AccountWords.syncState(status, now)
                Fact(
                    "Devices",
                    if (activeCount == 1) "1 device" else "$activeCount linked",
                    colors.ink,
                )
                Fact(
                    "Sync",
                    syncLabel,
                    when (tone) {
                        SyncTone.Quiet -> colors.fog
                        SyncTone.Active -> colors.tide
                        SyncTone.Warn -> colors.brass
                        SyncTone.Alert -> colors.flare
                    },
                )
                Fact("Relay", AccountWords.relayHost(account.relay))
                if (!account.connected && status.relayError != null) {
                    Quiet(AccountWords.friendlyError(status.relayError))
                }
                Gap(4.dp)
                TextAction("Devices, apps and agents") { nav.go(Route.Devices) }
                TextAction("Link a device, app or agent") { nav.go(Route.AdmitDevice) }
                if (accountData.canInvite) TextAction("Add a person") { nav.go(Route.InvitePerson) }
            }
        }

        Heading("Permissions")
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
        status?.let { Fact("Name", it.deviceName) }
        val enforcing = MastApp.enforcer.enforceable.isNotEmpty()
        Fact("Enforcing rules", if (enforcing) "Yes" else "No", if (enforcing) colors.fog else colors.flare)
        Fact("Counting usage", if (ServiceState.foregroundServiceRunning) "Yes" else "No")
        Fact("The day starts at", minuteOfDay(DAY_STARTS))
        MastApp.enforcer.dialer?.let { Fact("Always open", Apps.label(context, it)) }

        Heading("About")
        val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty() }
        Fact("Mast", version)
        Fact("Rule model", "Version ${Mast.modelVersion}")
        ServiceState.lastTamper?.let { Fact("Last interference", it, colors.flare) }
        Gap(8.dp)
        TextAction("Go through setup again") { nav.go(Route.Onboarding) }
    }
}
