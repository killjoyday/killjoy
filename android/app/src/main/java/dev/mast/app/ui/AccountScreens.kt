package dev.mast.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.mast.app.core.Mast
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.mast_ffi.DeviceException
import uniffi.mast_ffi.DeviceInfoView
import uniffi.mast_ffi.DeviceStatus
import uniffi.mast_ffi.PairingStateView

private class DevicesData(val status: DeviceStatus, val devices: List<DeviceInfoView>)

/** The account's devices, their last heartbeat, what each can enforce, and sync state. */
@Composable
fun DevicesScreen(nav: Nav) {
    val revision by Mast.revision.collectAsState()
    val data = rememberPolled(4_000, revision) {
        DevicesData(Mast.device.status(), Mast.device.devices())
    }
    val now = rememberNow(15_000)

    Page(
        title = "Devices",
        onBack = nav::back,
        footer = data?.takeIf { it.status.account != null && !it.status.removed }?.let {
            { PrimaryButton("Link another device") { nav.go(Route.AdmitDevice) } }
        },
    ) {
        if (data == null) return@Page
        val status = data.status
        val account = status.account

        if (account == null) {
            Text(
                "Only this phone is here. Link an account so your rules and daily limits count across all of your devices.",
                style = MastType.body,
                color = colors.fog,
            )
            Gap(20.dp)
            PrimaryButton("Join an existing account") { nav.go(Route.JoinAccount) }
            Gap(6.dp)
            TextAction("Create a new account") { nav.go(Route.CreateAccount) }
            return@Page
        }

        if (status.removed) {
            RemovedDeviceNotice()
            Gap(20.dp)
        } else {
            val (syncLabel, tone) = AccountWords.syncState(status, now)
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
                Gap(4.dp)
                Text(AccountWords.friendlyError(status.relayError), style = MastType.small, color = colors.flare)
            }
            Gap(8.dp)
            Divider()
        }

        val active = data.devices.filter { it.valid }
        val removed = data.devices.filter { !it.valid }

        if (active.isNotEmpty()) {
            Heading(if (active.size == 1) "1 device" else "${active.size} devices")
            for (device in active) {
                DeviceRow(device, now) { nav.go(Route.DeviceDetail(device.id)) }
            }
        } else {
            Heading("No active devices")
            Quiet("No active devices are listed on this account.")
        }

        if (removed.isNotEmpty()) {
            Heading("Removed")
            for (device in removed) {
                DeviceRow(device, now) { nav.go(Route.DeviceDetail(device.id)) }
            }
        }
    }
}

@Composable
private fun DeviceRow(device: DeviceInfoView, now: Long, onClick: () -> Unit) {
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                device.name.ifBlank { device.id },
                style = MastType.strong,
                color = if (device.valid) colors.ink else colors.fog,
                modifier = Modifier.weight(1f),
            )
            val tag = when {
                !device.valid -> "Removed"
                device.thisDevice -> "This phone"
                device.kind != "device" -> device.kind.replaceFirstChar(Char::uppercase)
                else -> AccountWords.lastSeen(device.lastHeartbeat, now)
            }
            Text(
                tag,
                style = MastType.small,
                color = when {
                    !device.valid -> colors.flare
                    device.thisDevice -> colors.tide
                    else -> colors.fog
                },
            )
        }
        Quiet(AccountWords.capabilitiesLine(device.capabilities))
        if (device.thisDevice && device.lastHeartbeat != null) {
            Quiet("Last heartbeat ${AccountWords.lastSeen(device.lastHeartbeat, now).lowercase()}")
        }
    }
}

/** One device's full details and hold-to-commit removal for other devices. */
@Composable
fun DeviceDetailScreen(nav: Nav, deviceId: String) {
    val revision by Mast.revision.collectAsState()
    val data = rememberPolled(4_000, revision, deviceId) {
        DevicesData(Mast.device.status(), Mast.device.devices())
    }
    val now = rememberNow(15_000)
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    Page(onBack = nav::back) {
        if (data == null) return@Page
        val device = data.devices.firstOrNull { it.id == deviceId }
        if (device == null) {
            Text("Device not found", style = MastType.headline, color = colors.ink, modifier = Modifier.padding(top = 4.dp, bottom = 12.dp))
            Quiet("This device isn't on the account.")
            return@Page
        }
        val status = data.status
        Text(
            device.name.ifBlank { device.id },
            style = MastType.headline,
            color = colors.ink,
            modifier = Modifier.padding(top = 4.dp, bottom = 6.dp),
        )
        Text(
            when {
                !device.valid -> "Removed from this account."
                device.thisDevice -> "This phone."
                else -> "Linked ${device.kind} on your account."
            },
            style = MastType.body,
            color = if (!device.valid) colors.flare else colors.fog,
        )

        Gap(20.dp)
        Divider()
        Gap(8.dp)
        Fact("Status", if (device.valid) "Active" else "Removed", if (device.valid) colors.fog else colors.flare)
        Fact("Last seen", AccountWords.lastSeen(device.lastHeartbeat, now))
        device.capabilities?.let { caps ->
            Fact("Platform", AccountWords.platformName(caps.platform))
            Fact(
                "Observes",
                if (caps.observe.isEmpty()) "Nothing" else AccountWords.observeWords(caps.observe).replaceFirstChar(Char::uppercase),
            )
            Fact(
                "Enforces",
                if (caps.enforce.isEmpty()) "Nothing" else AccountWords.actionWords(caps.enforce).replaceFirstChar(Char::uppercase),
            )
        }
        Fact("Device id", device.id.take(12) + "…")
        Gap(8.dp)
        Divider()

        if (!device.thisDevice && device.valid && status.account != null && !status.removed) {
            Heading("Remove this device")
            Text(
                "Removing ${device.name} revokes its access at once. The relay stops accepting its events, stream keys are rotated for your remaining devices, and it will stop syncing.",
                style = MastType.body,
                color = colors.ink,
            )
            error?.let {
                Gap(10.dp)
                Text(it, style = MastType.small, color = colors.flare)
            }
            Gap(16.dp)
            HoldButton(
                text = if (busy) "Removing…" else "Hold to remove device",
                enabled = !busy,
            ) {
                busy = true
                error = null
                scope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching { Mast.device.revokeDevice(device.id) }
                    }
                    busy = false
                    result.onSuccess {
                        Mast.rulesChanged()
                        nav.back()
                    }.onFailure { problem ->
                        error = AccountWords.friendlyError(problem.message)
                    }
                }
            }
        } else if (device.thisDevice && device.valid && status.account != null && !status.removed) {
            Gap(20.dp)
            Quiet("A device can't remove itself. To remove this phone from the account, remove it from another linked device.")
        }
    }
}

/** Creates a new account on a relay with this phone as its first device. */
@Composable
fun CreateAccountScreen(nav: Nav) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var deviceName by rememberSaveable { mutableStateOf(Mast.defaultDeviceName(context)) }
    var relay by rememberSaveable { mutableStateOf(Mast.DEFAULT_RELAY) }
    var signupToken by rememberSaveable { mutableStateOf("") }
    var showToken by rememberSaveable { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    val canSubmit = !busy && deviceName.isNotBlank() && relay.isNotBlank()

    Page(
        title = "Create an account",
        onBack = nav::back,
        footer = {
            error?.let {
                Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
            }
            PrimaryButton(if (busy) "Creating account…" else "Create account", enabled = canSubmit) {
                busy = true
                error = null
                scope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching {
                            Mast.device.createAccount(relay.trim(), signupToken.trim(), deviceName.trim())
                        }
                    }
                    busy = false
                    result.onSuccess {
                        Mast.rulesChanged()
                        nav.reset(Route.Settings, Route.Devices)
                    }.onFailure { problem ->
                        error = AccountWords.friendlyError(problem.message)
                    }
                }
            }
        },
    ) {
        Text(
            "Starts a new account on a relay with this phone as its first device. Everything sent to the relay is encrypted on this phone first.",
            style = MastType.body,
            color = colors.fog,
        )
        Heading("This phone's name")
        OutlinedTextField(
            value = deviceName,
            onValueChange = { deviceName = it.take(48); error = null },
            singleLine = true,
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words, imeAction = ImeAction.Next),
            modifier = Modifier.fillMaxWidth(),
        )

        Heading("Relay address")
        OutlinedTextField(
            value = relay,
            onValueChange = { relay = it.take(200); error = null },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, imeAction = ImeAction.Next),
            modifier = Modifier.fillMaxWidth(),
        )

        Heading("Signup token")
        Quiet("Needed on relays that require an invite token to create a new account.", Modifier.padding(bottom = 10.dp))
        OutlinedTextField(
            value = signupToken,
            onValueChange = { signupToken = it.take(128); error = null },
            singleLine = true,
            placeholder = { Text("Token from your relay", color = colors.fog) },
            visualTransformation = if (showToken) VisualTransformation.None else PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Done),
            modifier = Modifier.fillMaxWidth(),
        )
        TextAction(if (showToken) "Hide token" else "Show token", color = colors.fog) { showToken = !showToken }
    }
}

/** Joins an existing account by showing a pairing code and waiting for another device to accept. */
@Composable
fun JoinAccountScreen(nav: Nav) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var deviceName by rememberSaveable { mutableStateOf(Mast.defaultDeviceName(context)) }
    var relay by rememberSaveable { mutableStateOf(Mast.DEFAULT_RELAY) }
    var pairing by remember { mutableStateOf<PairingStateView>(PairingStateView.None) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val now = rememberNow(1_000)

    // Poll the node's pairing state on open and while waiting.
    LaunchedEffect(Unit) {
        while (true) {
            val state = withContext(Dispatchers.IO) {
                runCatching { Mast.device.pairingState() }.getOrElse { PairingStateView.None }
            }
            pairing = state
            if (state is PairingStateView.Done) {
                Mast.rulesChanged()
                break
            }
            delay(1_500)
        }
    }

    fun startPairing() {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { Mast.device.startPairing(relay.trim(), deviceName.trim()) }
            }
            busy = false
            result.onSuccess { started ->
                pairing = PairingStateView.Waiting(started.code, started.expiresAt)
            }.onFailure { problem ->
                error = AccountWords.friendlyError(problem.message)
            }
        }
    }

    when (val state = pairing) {
        is PairingStateView.Done -> Page(
            title = "This phone is linked",
            footer = {
                PrimaryButton("See devices") { nav.reset(Route.Settings, Route.Devices) }
                TextAction("Go to Today", color = colors.fog) { nav.reset(Route.Today) }
            },
        ) {
            Text(
                "Your rules, limits and usage are syncing with your account now.",
                style = MastType.sentence,
                color = colors.ink,
            )
            Gap(16.dp)
            Quiet("Account ${state.accountId.take(12)}…")
        }

        is PairingStateView.Waiting -> Page(
            title = "Enter this code",
            onBack = nav::back,
        ) {
            Text(
                "On a device already on your account, choose \"Link another device\" (or run mast pair accept) and enter this code:",
                style = MastType.body,
                color = colors.fog,
            )
            Gap(28.dp)
            Text(
                AccountWords.formatPairingCode(state.code),
                style = MastType.headline.copy(fontSize = 34.sp, lineHeight = 42.sp, letterSpacing = 1.sp),
                color = colors.ink,
            )
            Gap(16.dp)
            val left = (state.expiresAt - now).coerceAtLeast(0L)
            Text(
                if (left > 0L) "Waiting for the other device… expires in ${timeLeft(left)}." else "This code has expired.",
                style = MastType.strong,
                color = if (left > 0L) colors.tide else colors.flare,
            )
            Gap(20.dp)
            Quiet("Relay: ${AccountWords.relayHost(relay)}")
            if (left == 0L) {
                Gap(16.dp)
                PrimaryButton("Get a new code", enabled = !busy, onClick = ::startPairing)
            }
        }

        else -> Page(
            title = "Join an account",
            onBack = nav::back,
            footer = {
                val failure = error ?: (state as? PairingStateView.Failed)?.reason?.let(AccountWords::friendlyError)
                failure?.let {
                    Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
                }
                PrimaryButton(
                    if (busy) "Requesting code…" else "Get pairing code",
                    enabled = !busy && deviceName.isNotBlank() && relay.isNotBlank(),
                    onClick = ::startPairing,
                )
            },
        ) {
            Text(
                "Links this phone to an account you already set up on another device. You'll get a short code to enter there.",
                style = MastType.body,
                color = colors.fog,
            )
            Heading("This phone's name")
            OutlinedTextField(
                value = deviceName,
                onValueChange = { deviceName = it.take(48); error = null },
                singleLine = true,
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words, imeAction = ImeAction.Next),
                modifier = Modifier.fillMaxWidth(),
            )
            Heading("Relay address")
            OutlinedTextField(
                value = relay,
                onValueChange = { relay = it.take(200); error = null },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, imeAction = ImeAction.Done),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

/** Admits another device into this account by entering the pairing code it shows. */
@Composable
fun AdmitDeviceScreen(nav: Nav) {
    val scope = rememberCoroutineScope()
    var code by rememberSaveable { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var linkedName by rememberSaveable { mutableStateOf<String?>(null) }

    if (linkedName != null) {
        Page(
            title = "Device linked",
            footer = { PrimaryButton("Done") { nav.back() } },
        ) {
            Text(
                "$linkedName is now on your account.",
                style = MastType.sentence,
                color = colors.ink,
            )
            Gap(12.dp)
            Text(
                "Keys have been shared with it. Its rules and usage will appear here as soon as it finishes syncing.",
                style = MastType.body,
                color = colors.fog,
            )
        }
        return
    }

    val cleaned = AccountWords.cleanPairingCode(code)
    val canSubmit = !busy && AccountWords.isCompletePairingCode(cleaned)

    Page(
        title = "Link another device",
        onBack = nav::back,
        footer = {
            error?.let {
                Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
            }
            PrimaryButton(if (busy) "Linking…" else "Link this device", enabled = canSubmit) {
                busy = true
                error = null
                scope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching { Mast.device.acceptPairing(cleaned) }
                    }
                    busy = false
                    result.onSuccess { accepted ->
                        Mast.rulesChanged()
                        linkedName = accepted.name.ifBlank { accepted.deviceId }
                    }.onFailure { problem ->
                        error = AccountWords.friendlyError(problem.message)
                    }
                }
            }
        },
    ) {
        Text(
            "Enter the code shown on the device you want to add.",
            style = MastType.body,
            color = colors.fog,
        )
        Gap(16.dp)
        OutlinedTextField(
            value = code,
            onValueChange = { code = it.take(24); error = null },
            placeholder = { Text("xxxx-xxxx-xxxx-xxxx", color = colors.fog) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(
                capitalization = KeyboardCapitalization.None,
                autoCorrectEnabled = false,
                imeAction = ImeAction.Done,
            ),
            modifier = Modifier.fillMaxWidth(),
        )

        Gap(24.dp)
        Divider()
        Heading("What this device will be able to do")
        Text(
            "Every device on your account is an equal. Once linked, it will be able to read your usage and rules, add new rules, ask to remove rules on their own terms, and link or remove other devices.",
            style = MastType.body,
            color = colors.ink,
        )
    }
}

/** Shown when the node reports that another device removed this phone from the account. */
@Composable
fun RemovedDeviceNotice(onAction: (() -> Unit)? = null) {
    Column(Modifier.padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text("This device was removed", style = MastType.strong, color = colors.flare)
        Text(
            "Another device removed this phone from your account. Rules and usage are no longer syncing with the relay.",
            style = MastType.small,
            color = colors.ink,
        )
        if (onAction != null) {
            TextAction("See devices", onClick = onAction)
        }
    }
}
