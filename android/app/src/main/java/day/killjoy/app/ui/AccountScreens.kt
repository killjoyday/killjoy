package day.killjoy.app.ui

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
import day.killjoy.app.core.Killjoy
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.killjoy_ffi.DeviceException
import uniffi.killjoy_ffi.DeviceInfoView
import uniffi.killjoy_ffi.DeviceStatus
import uniffi.killjoy_ffi.PairingStateView

/** Creates a new account on a relay with this phone as its first device. */
@Composable
fun CreateAccountScreen(nav: Nav) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var deviceName by rememberSaveable { mutableStateOf(Killjoy.defaultDeviceName(context)) }
    var relay by rememberSaveable { mutableStateOf(Killjoy.DEFAULT_RELAY) }
    var signupToken by rememberSaveable { mutableStateOf("") }
    var showToken by rememberSaveable { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    val canSubmit = !busy && deviceName.isNotBlank() && relay.isNotBlank()

    Page(
        title = "Create account",
        onBack = nav::back,
        footer = {
            error?.let {
                Text(it, style = KilljoyType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
            }
            PrimaryButton(if (busy) "Creating account…" else "Create account", enabled = canSubmit) {
                busy = true
                error = null
                scope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching {
                            Killjoy.device.createAccount(relay.trim(), signupToken.trim(), deviceName.trim())
                        }
                    }
                    busy = false
                    result.onSuccess {
                        Killjoy.rulesChanged()
                        nav.reset(Route.Settings, Route.Devices)
                    }.onFailure { problem ->
                        error = AccountWords.friendlyError(problem.message)
                    }
                }
            }
        },
    ) {
        Text(
            "Creates a new account on a relay with this phone as the first device. All synced data is encrypted on this phone first.",
            style = KilljoyType.body,
            color = colors.fog,
        )
        Gap(20.dp)
        OutlinedTextField(
            value = deviceName,
            onValueChange = { deviceName = it.take(48); error = null },
            label = { Text("Device name") },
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
            supportingText = { Text("Required if your relay uses invite-only signups.") },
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
    var deviceName by rememberSaveable { mutableStateOf(Killjoy.defaultDeviceName(context)) }
    var relay by rememberSaveable { mutableStateOf(Killjoy.DEFAULT_RELAY) }
    var invitation by rememberSaveable { mutableStateOf("") }
    var pairing by remember { mutableStateOf<PairingStateView>(PairingStateView.None) }
    // A removed phone rejoins through the relay its account is on, under the name it had.
    LaunchedEffect(Unit) {
        val status = withContext(Dispatchers.IO) { runCatching { Killjoy.device.status() }.getOrNull() }
        val known = status?.account ?: return@LaunchedEffect
        if (relay == Killjoy.DEFAULT_RELAY) relay = known.relay
        if (deviceName == Killjoy.defaultDeviceName(context)) deviceName = status.deviceName
    }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<String?>(null) }
    val now = rememberNow(1_000)

    // Poll the node's pairing state on open and while waiting.
    LaunchedEffect(Unit) {
        while (true) {
            val state = withContext(Dispatchers.IO) {
                runCatching { Killjoy.device.pairingState() }.getOrElse { PairingStateView.None }
            }
            pairing = state
            if (state is PairingStateView.Done) {
                Killjoy.rulesChanged()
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
                        Killjoy.device.joinAsPerson(relay.trim(), AccountWords.cleanPairingCode(invitation), deviceName.trim())
                    } else {
                        Killjoy.device.startPairing(relay.trim(), deviceName.trim())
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
            val result = withContext(Dispatchers.IO) { runCatching { Killjoy.device.cancelPairing() } }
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
            title = "Phone linked",
            footer = {
                PrimaryButton("View devices") {
                    Setup.finish(context)
                    nav.reset(Route.Settings, Route.Devices)
                }
                TextAction("Go to Today", color = colors.fog) {
                    Setup.finish(context)
                    nav.reset(Route.Today)
                }
            },
        ) {
            Text(
                "Rules, limits, and usage are now syncing with your account.",
                style = KilljoyType.sentence,
                color = colors.ink,
            )
            Gap(16.dp)
            Quiet("Account ${state.accountId.take(12)}…")
        }

        is PairingStateView.Waiting -> Page(
            title = if (asPerson) "Waiting for admission" else "Pairing code",
            onBack = nav::back,
            footer = {
                error?.let {
                    Text(it, style = KilljoyType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
                }
                TextAction(if (asPerson) "Cancel" else "Cancel pairing", color = colors.fog) { if (!busy) cancel() }
            },
        ) {
            val left = (state.expiresAt - now).coerceAtLeast(0L)
            if (asPerson) {
                Text(
                    "Invitation sent. Ask the person who invited you to open \"Add a person\" and tap \"Admit person\" (or run killjoy person admit).",
                    style = KilljoyType.body,
                    color = colors.fog,
                )
                Gap(16.dp)
                Text(
                    if (left > 0L) "Waiting to be admitted. Expires in ${timeLeft(left)}." else "Invitation expired.",
                    style = KilljoyType.strong,
                    color = if (left > 0L) colors.tide else colors.flare,
                )
            } else {
                Text(
                    "On a device already on your account, open \"Link device, app, or agent\" (or run killjoy pair accept) and enter this code:",
                    style = KilljoyType.body,
                    color = colors.fog,
                )
                Gap(28.dp)
                Text(
                    AccountWords.formatPairingCode(state.code),
                    style = KilljoyType.headline.copy(fontSize = 34.sp, lineHeight = 42.sp, letterSpacing = 1.sp),
                    color = colors.ink,
                )
                Gap(16.dp)
                Text(
                    if (left > 0L) "Waiting for the other device. Expires in ${timeLeft(left)}." else "Code expired.",
                    style = KilljoyType.strong,
                    color = if (left > 0L) colors.tide else colors.flare,
                )
            }
            Gap(20.dp)
            Quiet("Relay: ${AccountWords.relayHost(relay)}")
            if (left == 0L && !asPerson) {
                Gap(16.dp)
                PrimaryButton("Get new code", enabled = !busy, onClick = ::start)
            }
        }

        else -> Page(
            title = if (asPerson) "Join as a new person" else "Join account",
            onBack = nav::back,
            footer = {
                val failure = error ?: (state as? PairingStateView.Failed)?.reason?.let(AccountWords::friendlyError)
                failure?.let {
                    Text(it, style = KilljoyType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
                }
                val ready = !busy && deviceName.isNotBlank() && relay.isNotBlank() &&
                    (!asPerson || AccountWords.isCompletePairingCode(invitation))
                PrimaryButton(
                    when {
                        busy && asPerson -> "Joining…"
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
                    "Join someone's account as a separate person with your own rules and usage. Enter their invitation code below, then they'll admit this phone."
                } else {
                    "Link this phone to an existing Killjoy account. You'll get a code to enter on another linked device."
                },
                style = KilljoyType.body,
                color = colors.fog,
            )
            notice?.let {
                Gap(12.dp)
                Text(it, style = KilljoyType.small, color = colors.ink)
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
                label = { Text("Device name") },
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
            if (asPerson) Quiet("Must match the relay of the account you're joining.", Modifier.padding(top = 6.dp))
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
fun RemovedDeviceNotice(
    onSignIn: (() -> Unit)? = null,
    onRejoin: (() -> Unit)? = null,
    onJoinAsPerson: (() -> Unit)? = null,
) {
    Column(Modifier.padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text("This phone was removed from your account", style = KilljoyType.strong, color = colors.flare)
        Text(
            "Existing rules still apply and usage is still tracked locally, but syncing is stopped.",
            style = KilljoyType.small,
            color = colors.ink,
        )
        Text(
            if (onSignIn != null) {
                "To rejoin, sign in or generate a pairing code here and enter it on another device on the account."
            } else {
                "To rejoin, generate a pairing code here and enter it on another device on the account."
            },
            style = KilljoyType.small,
            color = colors.fog,
        )
        if (onSignIn != null) {
            TextAction("Sign in to rejoin", onClick = onSignIn)
            SignInPrivacyNote()
        }
        if (onRejoin != null) {
            TextAction("Rejoin with pairing code", onClick = onRejoin)
        }
        if (onJoinAsPerson != null) {
            Text(
                "If this was your only device, ask the account admin for a new invitation to join as a new person.",
                style = KilljoyType.small,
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
            "Removed from account. Rules still apply. Tap to rejoin.",
            style = KilljoyType.small,
            color = colors.flare,
            modifier = Modifier
                .fillMaxWidth()
                .clickable(onClickLabel = "Rejoin account", role = Role.Button, onClick = onOpen)
                .padding(horizontal = Gutter, vertical = 12.dp),
        )
        Divider()
    }
}
