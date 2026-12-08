package day.killjoy.app.ui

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
import day.killjoy.app.BuildCapabilities
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.AndroidPlatform
import day.killjoy.app.platform.Apps
import day.killjoy.app.platform.ContextObserver
import day.killjoy.app.platform.Requirement
import day.killjoy.app.platform.ServiceState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextDecoration
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.killjoy_ffi.AccountSignInStatusView
import uniffi.killjoy_ffi.ClockStatusView
import uniffi.killjoy_ffi.ContextStatusView
import uniffi.killjoy_ffi.DeviceException
import uniffi.killjoy_ffi.DeviceInfoView
import uniffi.killjoy_ffi.DeviceStatus
import uniffi.killjoy_ffi.PlaceView

private class SettingsAccountData(
    val status: DeviceStatus,
    val signIn: AccountSignInStatusView?,
    val clock: ClockStatusView,
    val devices: List<DeviceInfoView>,
    val places: List<PlaceView>,
    val contextStatus: ContextStatusView?,
    val hasBlocks: Boolean,
    val canInvite: Boolean,
)

@Composable
fun SettingsScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    val now = rememberNow(1_000)
    val granted = remember(now) { Requirement.available.associateWith { it.isGranted(context) } }
    var pendingDisclosure by remember { mutableStateOf<Requirement?>(null) }

    pendingDisclosure?.let { requirement ->
        DisclosureDialog(
            requirement = requirement,
            onAgree = {
                pendingDisclosure = null
                openSettings(context, requirement)
            },
            onDecline = { pendingDisclosure = null },
        )
    }
    val accountData = rememberPolled(4_000, revision) { at ->
        SettingsAccountData(
            status = Killjoy.device.status(),
            signIn = runCatching { Killjoy.device.accountSignInStatus() }.getOrNull(),
            clock = Killjoy.device.clockStatus(),
            devices = Killjoy.device.devices(),
            places = runCatching { Killjoy.device.places() }.getOrDefault(emptyList()),
            contextStatus = runCatching { Killjoy.device.contextStatus() }.getOrNull(),
            hasBlocks = Killjoy.device.rules(at).any { !it.draft.allow },
            canInvite = Killjoy.device.canInvitePerson(),
        )
    }

    Page(title = "Settings") {
        Text("Account and devices", style = KilljoyType.title, color = colors.ink, modifier = Modifier.padding(bottom = 10.dp))
        val status = accountData?.status
        val account = status?.account
        var pinkUsed = false
        when {
            status == null -> Quiet("Loading…")
            account == null -> {
                Text(
                    "This phone isn't signed in to an account.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                if (accountData.hasBlocks) {
                    Gap(8.dp)
                    Quiet("Remove active local rules before signing in.")
                }
                Gap(8.dp)
                TextAction("Account") { nav.go(Route.Account) }
                TextAction("Use another device to sign in") { nav.go(Route.JoinAccount) }
                TextAction("Join someone else's account") { nav.go(Route.JoinAsPerson) }
            }
            status.removed -> {
                pinkUsed = true
                RemovedDeviceNotice(
                    onSignIn = { nav.go(Route.AccountLink(AccountLinkMode.SignIn)) },
                    onRejoin = { nav.go(Route.JoinAccount) },
                    onJoinAsPerson = { nav.go(Route.JoinAsPerson) },
                )
            }
            else -> {
                val activeCount = accountData.devices.count { it.valid && it.kind == "device" }
                val (syncLabel, tone) = AccountWords.syncState(status, now)
                if (tone == SyncTone.Alert) pinkUsed = true
                accountData.signIn?.let { signIn ->
                    Fact(
                        "Account",
                        if (signIn.signedIn) "Signed in" else "Pairing only",
                        if (signIn.signedIn) colors.ink else colors.soft,
                    )
                }
                Fact(
                    "Devices",
                    if (activeCount == 1) "1 device" else "$activeCount linked",
                    colors.ink,
                )
                Fact(
                    "Sync",
                    syncLabel,
                    when (tone) {
                        SyncTone.Quiet -> colors.soft
                        SyncTone.Active -> colors.ink
                        SyncTone.Warn -> colors.ink
                        SyncTone.Alert -> colors.pink
                    },
                )
                Fact("Relay", AccountWords.relayHost(account.relay))
                if (!account.connected && status.relayError != null) {
                    Quiet(AccountWords.friendlyError(status.relayError))
                }
                Gap(4.dp)
                TextAction("Account") { nav.go(Route.Account) }
                TextAction("Devices, apps, and agents") { nav.go(Route.Devices) }
                TextAction("Link device, app, or agent") { nav.go(Route.AdmitDevice) }
                if (accountData.canInvite) TextAction("Add a person") { nav.go(Route.InvitePerson) }
            }
        }

        Heading("Places and sensors")
        val placesList = accountData?.places.orEmpty()
        val ctx = accountData?.contextStatus
        val insideNow = ctx?.insidePlaces.orEmpty()
        Fact(
            "Saved places",
            when {
                insideNow.isNotEmpty() -> "${placesList.size} (at ${joined(insideNow, limit = 2)})"
                placesList.isEmpty() -> "None yet"
                placesList.size == 1 -> "1 place"
                else -> "${placesList.size} places"
            },
            if (insideNow.isNotEmpty()) colors.ink else colors.soft,
        )
        val wifiNow = ctx?.entries?.firstOrNull { it.key == "network" }?.value ?: ServiceState.currentWifi
        Fact(
            "Wi-Fi",
            when {
                !BuildCapabilities.location -> "Unavailable in this build"
                wifiNow == null && !ContextObserver.hasFineLocationPermission(context) -> "Location needed"
                wifiNow.isNullOrBlank() -> "Not connected"
                else -> wifiNow
            },
        )
        val focusNow = ctx?.entries?.firstOrNull { it.key == "focus_mode" }?.value ?: ServiceState.currentFocus
        Fact(
            "Focus mode",
            if (focusNow == "dnd") "Do Not Disturb on" else "Off",
            if (focusNow == "dnd") colors.ink else colors.soft,
        )
        TextAction("Manage places and sensors") { nav.go(Route.Places) }

        Heading("Permissions")
        for (requirement in Requirement.available) {
            val on = granted[requirement] == true
            Row(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .clickable(onClickLabel = if (on) "Open settings" else "Turn on", role = Role.Button) {
                        if (!on && disclosureFor(requirement) != null) {
                            pendingDisclosure = requirement
                        } else {
                            openSettings(context, requirement)
                        }
                    }
                    .padding(vertical = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(requirement.title, style = KilljoyType.strong, color = colors.ink)
                    Quiet(requirement.why)
                }
                Text(
                    if (on) "On" else "Turn on",
                    style = KilljoyType.label,
                    color = if (on) colors.soft else colors.ink,
                    textDecoration = if (on) null else TextDecoration.Underline,
                )
            }
        }

        Heading("This phone")
        status?.let { Fact("Name", it.deviceName) }
        val enforcing = KilljoyApp.enforcer.enforceable.isNotEmpty()
        val enforcementPink = !enforcing && !pinkUsed
        if (enforcementPink) pinkUsed = true
        Fact("Rule enforcement", if (enforcing) "Active" else "Off", if (enforcementPink) colors.pink else colors.soft)
        Fact("Usage tracking", if (ServiceState.foregroundServiceRunning) "Active" else "Off")
        Fact("Day resets at", minuteOfDay(DAY_STARTS))
        KilljoyApp.enforcer.dialer?.let { Fact("Always allowed", Apps.label(context, it)) }

        if (accountData != null) ClockSection(accountData.clock, hasAccount = accountData.status.account != null, now) { Killjoy.rulesChanged() }

        Heading("About")
        val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty() }
        Fact("Killjoy", version)
        Fact("Rule model", "Version ${Killjoy.modelVersion}")
        ServiceState.lastTamper?.let { Fact("Last interference", it, if (!pinkUsed) colors.pink else colors.ink) }
        Gap(8.dp)
        TextAction("Run setup again") { nav.go(Route.Onboarding) }
        TextAction("Privacy policy", color = colors.soft) { openCustomTab(context, Killjoy.PRIVACY_URL) }
    }
}

/**
 * Killjoy's clock against this phone's, and what keeps it right. With no
 * account that is the time the phone gets from the network, where Android
 * offers it. Keeping time with a relay can be turned on here instead while
 * nothing else keeps the clock right; it is off until someone turns it on.
 */
@Composable
private fun ClockSection(clock: ClockStatusView, hasAccount: Boolean, now: Long, onChanged: () -> Unit) {
    var relay by rememberSaveable { mutableStateOf(Killjoy.DEFAULT_RELAY) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    fun set(address: String?) {
        busy = true
        error = null
        scope.launch {
            try {
                withContext(Dispatchers.IO) { Killjoy.device.setTimeRelay(address) }
                onChanged()
            } catch (problem: DeviceException) {
                error = problem.message
            } finally {
                busy = false
            }
        }
    }

    Heading("Time")
    Text(ClockWords.compared(clock, hasAccount), style = KilljoyType.body, color = colors.ink)
    if (ClockWords.needsAdvice(clock)) {
        Gap(6.dp)
        Quiet(ClockWords.advice(hasAccount, AndroidPlatform.HAS_NETWORK_TIME))
    }
    if (hasAccount) return
    if (ClockWords.keptByNetworkTime(clock, hasAccount)) {
        Gap(6.dp)
        Quiet(ClockWords.NETWORK_TIME)
        return
    }
    Gap(8.dp)
    val asking = clock.timeRelay
    if (asking != null) {
        Quiet(ClockWords.lastAnswer(clock, now))
        TextAction("Stop syncing time with relay", color = colors.soft) { if (!busy) set(null) }
    } else {
        Gap(4.dp)
        Text("Time relay", style = KilljoyType.strong, color = colors.ink)
        Quiet("Off. Sync time with a relay so time spent powered off doesn't cause drift.")
        Gap(4.dp)
        Quiet(ClockWords.WHAT_IT_SENDS)
        Gap(10.dp)
        OutlinedTextField(
            value = relay,
            onValueChange = { relay = it.take(200); error = null },
            label = { Text("Relay address") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, imeAction = ImeAction.Done),
            modifier = Modifier.fillMaxWidth(),
        )
        TextAction(if (busy) "Enabling…" else "Use this time relay") {
            if (!busy && relay.isNotBlank()) set(relay.trim())
        }
    }
    error?.let { ErrorText(AccountWords.friendlyError(it), Modifier.padding(top = 8.dp)) }
}
