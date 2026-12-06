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
        Gap(20.dp)
        OutlinedTextField(
            value = deviceName,
            onValueChange = { deviceName = it.take(48); error = null },
            label = { Text("This phone's name") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words, imeAction = ImeAction.Next),
            modifier = Modifier.fillMaxWidth(),
        )

        Gap(12.dp)
        OutlinedTextField(
            value = relay,
            onValueChange = { relay = it.take(200); error = null },
            label = { Text("Relay address") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, imeAction = ImeAction.Next),
            modifier = Modifier.fillMaxWidth(),
        )

        Gap(12.dp)
        OutlinedTextField(
            value = signupToken,
            onValueChange = { signupToken = it.take(128); error = null },
            singleLine = true,
            label = { Text("Signup token") },
            placeholder = { Text("Token from your relay", color = colors.fog) },
            supportingText = { Text("Needed on relays that require an invite token to create a new account.") },
            visualTransformation = if (showToken) VisualTransformation.None else PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Done),
            modifier = Modifier.fillMaxWidth(),
        )
        TextAction(if (showToken) "Hide token" else "Show token", color = colors.fog) { showToken = !showToken }
    }
}

/**
 * Joins an existing account. As a device of someone already on it, this
 * phone shows a pairing code and waits for one of their devices to accept it.
 * As a new person ([asPerson]), it takes the invitation code a root device
 * showed and waits for that device to admit it. Either wait can be cancelled,
 * which leaves the phone as it was.
 */
@Composable
fun JoinAccountScreen(nav: Nav, asPerson: Boolean = false) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var deviceName by rememberSaveable { mutableStateOf(Mast.defaultDeviceName(context)) }
    var relay by rememberSaveable { mutableStateOf(Mast.DEFAULT_RELAY) }
    var invitation by rememberSaveable { mutableStateOf("") }
    var pairing by remember { mutableStateOf<PairingStateView>(PairingStateView.None) }
    // A removed phone rejoins through the relay its account is on, under the name it had.
    LaunchedEffect(Unit) {
        val status = withContext(Dispatchers.IO) { runCatching { Mast.device.status() }.getOrNull() }
        val known = status?.account ?: return@LaunchedEffect
        if (relay == Mast.DEFAULT_RELAY) relay = known.relay
        if (deviceName == Mast.defaultDeviceName(context)) deviceName = status.deviceName
    }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<String?>(null) }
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

    fun start() {
        busy = true
        error = null
        notice = null
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    if (asPerson) {
                        Mast.device.joinAsPerson(relay.trim(), AccountWords.cleanPairingCode(invitation), deviceName.trim())
                    } else {
                        Mast.device.startPairing(relay.trim(), deviceName.trim())
                    }
                }
            }
            busy = false
            result.onSuccess { started ->
                pairing = PairingStateView.Waiting(started.code, started.expiresAt)
            }.onFailure { problem ->
                error = AccountWords.friendlyError(problem.message)
            }
        }
    }

    fun cancel() {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { Mast.device.cancelPairing() } }
            busy = false
            result.onSuccess { cancelled ->
                pairing = PairingStateView.None
                notice = AccountWords.cancelledWords(cancelled.withdrawn)
            }.onFailure { problem ->
                if (problem is DeviceException.NotFound) {
                    // It had already ended (expired, or failed); show the form again.
                    pairing = PairingStateView.None
                } else {
                    error = AccountWords.friendlyError(problem.message)
                }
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
            title = if (asPerson) "Waiting to be admitted" else "Enter this code",
            onBack = nav::back,
            footer = {
                error?.let {
                    Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
                }
                TextAction(if (asPerson) "Cancel joining" else "Cancel pairing", color = colors.fog) { if (!busy) cancel() }
            },
        ) {
            val left = (state.expiresAt - now).coerceAtLeast(0L)
            if (asPerson) {
                Text(
                    "This phone has answered the invitation. Ask the person who gave you the code to admit you: on their device, they choose \"Add a person\" and then \"Admit them\" (or run mast person admit).",
                    style = MastType.body,
                    color = colors.fog,
                )
                Gap(16.dp)
                Text(
                    if (left > 0L) "Waiting to be admitted… the invitation expires in ${timeLeft(left)}." else "This invitation has expired.",
                    style = MastType.strong,
                    color = if (left > 0L) colors.tide else colors.flare,
                )
            } else {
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
                Text(
                    if (left > 0L) "Waiting for the other device… expires in ${timeLeft(left)}." else "This code has expired.",
                    style = MastType.strong,
                    color = if (left > 0L) colors.tide else colors.flare,
                )
            }
            Gap(20.dp)
            Quiet("Relay: ${AccountWords.relayHost(relay)}")
            if (left == 0L && !asPerson) {
                Gap(16.dp)
                PrimaryButton("Get a new code", enabled = !busy, onClick = ::start)
            }
        }

        else -> Page(
            title = if (asPerson) "Join as a new person" else "Join an account",
            onBack = nav::back,
            footer = {
                val failure = error ?: (state as? PairingStateView.Failed)?.reason?.let(AccountWords::friendlyError)
                failure?.let {
                    Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
                }
                val ready = !busy && deviceName.isNotBlank() && relay.isNotBlank() &&
                    (!asPerson || AccountWords.isCompletePairingCode(invitation))
                PrimaryButton(
                    when {
                        busy && asPerson -> "Answering…"
                        busy -> "Requesting code…"
                        asPerson -> "Join"
                        else -> "Get pairing code"
                    },
                    enabled = ready,
                    onClick = ::start,
                )
            },
        ) {
            Text(
                if (asPerson) {
                    "Joins someone's account as a new person, with this phone as your first device. They show an invitation code on their device; enter it here, then they admit you. Your rules and usage are your own."
                } else {
                    "Links this phone to an account you already set up on another device. You'll get a short code to enter there."
                },
                style = MastType.body,
                color = colors.fog,
            )
            notice?.let {
                Gap(12.dp)
                Text(it, style = MastType.small, color = colors.ink)
            }
            if (asPerson) {
                Gap(20.dp)
                OutlinedTextField(
                    value = invitation,
                    onValueChange = { invitation = it.take(24); error = null },
                    label = { Text("Invitation code") },
                    placeholder = { Text("xxxx-xxxx-xxxx-xxxx", color = colors.fog) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false, imeAction = ImeAction.Next),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            Gap(if (asPerson) 12.dp else 20.dp)
            OutlinedTextField(
                value = deviceName,
                onValueChange = { deviceName = it.take(48); error = null },
                label = { Text("This phone's name") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words, imeAction = ImeAction.Next),
                modifier = Modifier.fillMaxWidth(),
            )
            Gap(12.dp)
            OutlinedTextField(
                value = relay,
                onValueChange = { relay = it.take(200); error = null },
                label = { Text("Relay address") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, imeAction = ImeAction.Done),
                modifier = Modifier.fillMaxWidth(),
            )
            if (asPerson) Quiet("The same relay as the account you're joining.", Modifier.padding(top = 6.dp))
        }
    }
}

/**
 * Shown when another device removed this phone from the account: what that
 * means, and how to come back. [onRejoin] opens the pairing screen, and
 * [onJoinAsPerson] the invitation screen, for a phone that was its person's
 * only device and so has no device of its own person to let it back in.
 */
@Composable
fun RemovedDeviceNotice(onRejoin: (() -> Unit)? = null, onJoinAsPerson: (() -> Unit)? = null) {
    Column(Modifier.padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text("This phone was removed from your account", style = MastType.strong, color = colors.flare)
        Text(
            "Another device took this phone off your account. The rules it already had still apply here, and its usage still counts on this phone, but nothing syncs with your other devices.",
            style = MastType.small,
            color = colors.ink,
        )
        Text(
            "To rejoin, get a pairing code on this phone and enter it on a device that is still on the account. This phone joins as a new device and keeps its rules.",
            style = MastType.small,
            color = colors.fog,
        )
        if (onRejoin != null) {
            TextAction("Rejoin the account", onClick = onRejoin)
        }
        if (onJoinAsPerson != null) {
            Text(
                "If this phone was your only device on the account, no device of yours is left to let it back in. Ask the person who runs the account for an invitation and join as a new person.",
                style = MastType.small,
                color = colors.fog,
            )
            TextAction("Join as a new person", onClick = onJoinAsPerson)
        }
    }
}

/** The one line every screen shows while this phone is off its account. */
@Composable
fun RemovedBanner(onOpen: () -> Unit) {
    Column {
        Text(
            "Removed from your account. Rules still apply. Tap to rejoin.",
            style = MastType.small,
            color = colors.flare,
            modifier = Modifier
                .fillMaxWidth()
                .clickable(onClickLabel = "Rejoin the account", role = Role.Button, onClick = onOpen)
                .padding(horizontal = Gutter, vertical = 12.dp),
        )
        Divider()
    }
}
