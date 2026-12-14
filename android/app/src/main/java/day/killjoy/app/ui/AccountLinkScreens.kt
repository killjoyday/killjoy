package day.killjoy.app.ui

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleResumeEffect
import day.killjoy.app.core.Killjoy
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.killjoy_ffi.AccountLinkPurposeView
import uniffi.killjoy_ffi.AccountLinkStateView
import uniffi.killjoy_ffi.AccountSignInStatusView
import uniffi.killjoy_ffi.DeviceStatus

/** Opens [url] in a Custom Tab, falling back to the default browser if none handles Custom Tabs. */
fun openCustomTab(context: Context, url: String) {
    val uri = Uri.parse(url)
    try {
        CustomTabsIntent.Builder()
            .setShowTitle(true)
            .build()
            .launchUrl(context, uri)
    } catch (_: ActivityNotFoundException) {
        try {
            context.startActivity(Intent(Intent.ACTION_VIEW, uri))
        } catch (_: ActivityNotFoundException) {
            // No browser installed.
        }
    }
}

/**
 * One-line disclosure shown before sign-in, with everything else behind
 * "How this works".
 */
@Composable
fun SignInPrivacyNote(modifier: Modifier = Modifier) {
    val context = LocalContext.current
    var expanded by rememberSaveable { mutableStateOf(false) }
    Column(modifier) {
        Quiet("By default, Killjoy stores a copy of your keys to connect new devices and can read your synced data.")
        TextAction(if (expanded) "Hide details" else "Privacy options", color = colors.soft) {
            expanded = !expanded
        }
        if (expanded) {
            Gap(6.dp)
            Quiet(
                "A passkey for sign-in doesn't lock your data. " +
                    "After signing in, you can lock your account with a passkey so Killjoy can't read it, or pair devices directly instead.",
            )
            TextAction("Privacy at killjoy.day/privacy", color = colors.soft) {
                openCustomTab(context, Killjoy.PRIVACY_URL)
            }
        }
    }
}

/**
 * Browser sign-in flow. By default ([sameDevice] = true) it opens the Custom
 * Tab straight away with no check-code screen and finishes automatically when
 * the `/app/return` App Link returns to the app. Switching to "Sign in on
 * another device instead" shows the address, QR code, and check code.
 */
@Composable
fun AccountLinkScreen(nav: Nav, mode: AccountLinkMode, sameDevice: Boolean = true) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val deviceName = remember { Killjoy.defaultDeviceName(context) }
    var useSameDevice by rememberSaveable { mutableStateOf(sameDevice) }
    var savedLinkId by rememberSaveable { mutableStateOf<String?>(null) }
    var launchedLinkId by rememberSaveable { mutableStateOf<String?>(null) }
    var copiedAddress by remember { mutableStateOf(false) }
    var cancelling by remember { mutableStateOf(false) }
    var navigatedDone by remember { mutableStateOf(false) }

    val controller = remember {
        AccountLinkController(
            api = DeviceAccountLinkApi(Killjoy.device),
            accountsUrl = Killjoy.debugAccountsUrl,
            initialLinkId = savedLinkId,
        )
    }
    val state by controller.state.collectAsState()
    val pendingReturn by Killjoy.pendingAccountReturn.collectAsState()
    val now = rememberNow(1_000)

    val title = when {
        !useSameDevice -> "Sign in on another device"
        mode == AccountLinkMode.Attach -> "Turn on sign-in"
        else -> "Sign in"
    }

    // Start sign-in on open, or adopt one that was already waiting across recreation.
    LaunchedEffect(Unit) {
        withContext(Dispatchers.IO) {
            val existing = controller.syncExisting()
            if (existing is LinkUiState.Idle) {
                val returnTo = if (useSameDevice) Killjoy.appReturnUrl() else null
                controller.start(mode, deviceName, returnTo)
            }
        }
    }

    // Deliver any one-time return code received from the /app/return App Link.
    LaunchedEffect(pendingReturn, state) {
        val ret = pendingReturn ?: return@LaunchedEffect
        val waiting = state as? LinkUiState.Waiting ?: return@LaunchedEffect
        if (waiting.id != ret.linkId) return@LaunchedEffect
        Killjoy.clearAccountReturn(ret.linkId)
        withContext(Dispatchers.IO) {
            controller.complete(ret.linkId, ret.code)
        }
    }

    // Open the Custom Tab immediately for same-device sign-in; auto-navigate on Done.
    LaunchedEffect(state) {
        savedLinkId = controller.activeLinkId
        when (val current = state) {
            is LinkUiState.Waiting -> {
                useSameDevice = current.checkCode == null
                if (current.checkCode == null && launchedLinkId != current.id) {
                    launchedLinkId = current.id
                    openCustomTab(context, current.url)
                }
            }
            is LinkUiState.Done -> {
                if (!navigatedDone) {
                    navigatedDone = true
                    Killjoy.rulesChanged()
                    if (mode == AccountLinkMode.Attach) {
                        Killjoy.showBanner("Signed in. New devices can join your account by signing in.")
                        nav.back()
                    } else if (current.purpose == AccountLinkPurposeView.ATTACH && !Setup.done(context)) {
                        Killjoy.showBanner("Account ready. Finish setting up this phone to make your first rule.")
                        nav.reset(Route.FirstRuleSetup)
                    } else {
                        val message = if (current.purpose == AccountLinkPurposeView.ATTACH) {
                            "Account ready. This phone is signed in."
                        } else {
                            "Signed in. Rules and usage are syncing with this phone."
                        }
                        Killjoy.showBanner(message)
                        Setup.finish(context)
                        nav.reset(Route.Today)
                    }
                }
            }
            else -> {}
        }
    }

    // Poll while waiting so completion, failure, or expiry updates promptly.
    val waiting = state as? LinkUiState.Waiting
    LaunchedEffect(waiting?.id) {
        if (waiting == null) return@LaunchedEffect
        withContext(Dispatchers.IO) {
            controller.pollUntilSettled(AccountLinkController.POLL_INTERVAL_MS)
        }
    }

    // Transition immediately when the local countdown hits zero.
    LaunchedEffect(waiting?.id, waiting != null && now >= waiting.expiresAt) {
        if (waiting != null && now >= waiting.expiresAt) {
            withContext(Dispatchers.IO) { controller.pollOnce() }
        }
    }

    // Re-check immediately when returning from the Custom Tab.
    LifecycleResumeEffect(Unit) {
        if (controller.state.value is LinkUiState.Waiting || controller.activeLinkId != null) {
            scope.launch {
                withContext(Dispatchers.IO) { controller.pollOnce() }
            }
        }
        onPauseOrDispose {}
    }

    fun retry() {
        if (cancelling) return
        val returnTo = if (useSameDevice) Killjoy.appReturnUrl() else null
        scope.launch {
            withContext(Dispatchers.IO) {
                controller.start(mode, deviceName, returnTo)
            }
        }
    }

    fun switchToOtherDevice() {
        if (cancelling) return
        useSameDevice = false
        copiedAddress = false
        scope.launch {
            withContext(Dispatchers.IO) {
                controller.switchToOtherDevice(mode, deviceName)
            }
        }
    }

    fun cancelAndBack() {
        if (cancelling) return
        val current = controller.state.value
        val needsCancel = current is LinkUiState.Waiting ||
            current is LinkUiState.Starting ||
            current is LinkUiState.Expired
        if (!needsCancel) {
            nav.back()
            return
        }
        cancelling = true
        scope.launch {
            withContext(Dispatchers.IO) { controller.cancel() }
            savedLinkId = null
            launchedLinkId = null
            cancelling = false
            nav.back()
        }
    }

    BackHandler(enabled = true) {
        if (state !is LinkUiState.Done) cancelAndBack()
    }

    when (val current = state) {
        LinkUiState.Idle,
        LinkUiState.Starting,
        is LinkUiState.Done,
        -> Page(title = title, onBack = ::cancelAndBack) {
            Quiet(if (state is LinkUiState.Done) "Finishing sign-in…" else "Opening sign-in…")
        }

        is LinkUiState.Waiting -> {
            val left = (current.expiresAt - now).coerceAtLeast(0L)
            val checkCode = current.checkCode
            if (checkCode == null) {
                // Same-device waiting screen: seen only if the person switches back
                // from the browser sheet early. Plain, with no code.
                Page(
                    title = title,
                    onBack = ::cancelAndBack,
                    footer = {
                        PrimaryButton("Open sign-in page") { openCustomTab(context, current.url) }
                        TextAction("Sign in on another device instead", color = colors.ink) {
                            switchToOtherDevice()
                        }
                        TextAction(if (cancelling) "Cancelling…" else "Cancel", color = colors.soft) {
                            if (!cancelling) cancelAndBack()
                        }
                    },
                ) {
                    Text(
                        "Finish signing in in your browser, and you will come back here automatically.",
                        style = KilljoyType.body,
                        color = colors.ink,
                    )
                    if (left == 0L) {
                        Gap(12.dp)
                        Text("Sign-in expired.", style = KilljoyType.strong, color = colors.pink)
                    }
                }
            } else {
                // Other-device path: address, QR code, and check code with one-sentence explanation.
                Page(
                    title = "Sign in on another device",
                    onBack = ::cancelAndBack,
                    footer = {
                        PrimaryButton(if (copiedAddress) "Address copied" else "Copy address") {
                            val clip = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            clip?.setPrimaryClip(ClipData.newPlainText("Killjoy sign-in", current.url))
                            copiedAddress = true
                        }
                        TextAction(if (cancelling) "Cancelling…" else "Cancel", color = colors.soft) {
                            if (!cancelling) cancelAndBack()
                        }
                    },
                ) {
                    Text(
                        "Scan this code or open the address on another device, then confirm the check code below.",
                        style = KilljoyType.body,
                        color = colors.soft,
                    )
                    Gap(16.dp)
                    QrCodeView(text = current.url)
                    Gap(12.dp)
                    Text(current.url, style = KilljoyType.small, color = colors.soft)
                    Gap(20.dp)
                    Text(
                        checkCode,
                        style = KilljoyType.headline.copy(
                            fontSize = 40.sp,
                            lineHeight = 48.sp,
                            letterSpacing = 4.sp,
                        ),
                        color = colors.ink,
                        modifier = Modifier.semantics {
                            contentDescription = "Check code ${checkCode.toCharArray().joinToString(" ")}"
                        },
                    )
                    Gap(8.dp)
                    Text(
                        "This code must match the code shown on the page, so that nobody else's device can be added to your account.",
                        style = KilljoyType.small,
                        color = colors.soft,
                    )
                    Gap(14.dp)
                    Text(
                        if (left > 0L) "Waiting for the other device. Expires in ${timeLeft(left)}." else "Sign-in expired.",
                        style = KilljoyType.strong,
                        color = if (left > 0L) colors.ink else colors.pink,
                    )
                }
            }
        }

        is LinkUiState.Expired -> Page(
            title = "Sign-in expired",
            onBack = ::cancelAndBack,
            footer = {
                PrimaryButton("Start again", enabled = !cancelling, onClick = ::retry)
                TextAction("Back", color = colors.soft) { if (!cancelling) cancelAndBack() }
            },
        ) {
            Text(
                "Sign-in timed out after 10 minutes, so start again to continue.",
                style = KilljoyType.body,
                color = colors.ink,
            )
        }

        is LinkUiState.Failed -> Page(
            title = title,
            onBack = nav::back,
            footer = {
                PrimaryButton("Start again", onClick = ::retry)
                TextAction("Back", color = colors.soft, onClick = nav::back)
            },
        ) {
            ErrorText(current.reason)
        }

        LinkUiState.Cancelled -> Page(
            title = title,
            onBack = nav::back,
            footer = {
                PrimaryButton("Start again", onClick = ::retry)
                TextAction("Back", color = colors.soft, onClick = nav::back)
            },
        ) {
            Text("Sign-in cancelled.", style = KilljoyType.body, color = colors.soft)
        }
    }
}

private class AccountScreenData(
    val status: DeviceStatus,
    val signIn: AccountSignInStatusView,
    val hasBlocks: Boolean,
)

/** Settings -> Account: sign-in status, passkey lock, stopping new-device sign-in, and Advanced options. */
@Composable
fun AccountScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    val banner by Killjoy.banner.collectAsState()
    val scope = rememberCoroutineScope()
    var refreshTick by remember { mutableIntStateOf(0) }
    var confirmStopSignIn by remember { mutableStateOf(false) }
    var showPasskeyInfo by rememberSaveable { mutableStateOf(false) }
    var showAdvanced by rememberSaveable { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(banner) {
        if (banner != null) {
            notice = banner
            Killjoy.clearBanner()
        }
    }

    LifecycleResumeEffect(Unit) {
        refreshTick += 1
        onPauseOrDispose {}
    }

    val data = rememberPolled(4_000, revision, refreshTick) { at ->
        runCatching {
            AccountScreenData(
                status = Killjoy.device.status(),
                signIn = Killjoy.device.accountSignInStatus(),
                hasBlocks = Killjoy.device.rules(at).any { !it.draft.allow },
            )
        }.getOrNull()
    }

    fun stopSignIn() {
        busy = true
        error = null
        notice = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { Killjoy.device.detachAccount() } }
            busy = false
            result.onSuccess {
                confirmStopSignIn = false
                notice = "New devices can no longer join by signing in. Existing devices keep working."
                Killjoy.rulesChanged()
                refreshTick += 1
            }.onFailure { problem ->
                error = AccountWords.friendlyError(problem.message)
            }
        }
    }

    if (confirmStopSignIn) {
        BackHandler(enabled = !busy) { confirmStopSignIn = false }
        Page(
            title = "Sign out everywhere new",
            onBack = { if (!busy) confirmStopSignIn = false },
            footer = {
                error?.let {
                    ErrorText(it, Modifier.padding(bottom = 12.dp))
                }
                PrimaryButton(if (busy) "Stopping…" else "Stop new sign-ins", enabled = !busy, onClick = ::stopSignIn)
                TextAction("Cancel", color = colors.soft) { if (!busy) confirmStopSignIn = false }
            },
        ) {
            Text(
                "Devices already in your account keep working, and new devices will need pairing unless you turn sign-in back on.",
                style = KilljoyType.body,
                color = colors.ink,
            )
            Gap(10.dp)
            Text(
                "This rotates your account's encryption keys so Killjoy can no longer read new data or admit new devices.",
                style = KilljoyType.body,
                color = colors.soft,
            )
        }
        return
    }

    Page(title = "Account", onBack = nav::back) {
        if (data == null) {
            Quiet("Loading…")
            return@Page
        }
        val status = data.status
        val signIn = data.signIn
        val account = status.account

        if (signIn.link is AccountLinkStateView.Waiting) {
            val waiting = signIn.link as AccountLinkStateView.Waiting
            val resumeMode = when {
                signIn.hasAccount -> AccountLinkMode.Attach
                waiting.purpose == AccountLinkPurposeView.ATTACH -> AccountLinkMode.Create
                else -> AccountLinkMode.SignIn
            }
            Text("Sign-in is still in progress.", style = KilljoyType.strong, color = colors.ink)
            TextAction("Resume sign-in") {
                nav.go(Route.AccountLink(resumeMode, sameDevice = waiting.checkCode == null))
            }
            Gap(8.dp)
            Divider()
            Gap(12.dp)
        }

        when {
            status.removed -> {
                RemovedDeviceNotice(
                    onSignIn = { nav.go(Route.AccountLink(AccountLinkMode.SignIn)) },
                    onRejoin = { nav.go(Route.JoinAccount) },
                    onJoinAsPerson = { nav.go(Route.JoinAsPerson) },
                )
            }

            !signIn.hasAccount -> {
                Fact("Account", "This phone only")
                Gap(12.dp)
                Text(
                    "Sync starts with the account’s rules and screen time. Rules and usage from this phone alone won’t carry over.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                if (data.hasBlocks) {
                    Gap(8.dp)
                    Quiet("You can sync once all local blocks have retired.")
                }
                Gap(14.dp)
                SignInPrivacyNote()
                Gap(16.dp)
                PrimaryButton("Sync this device", enabled = !data.hasBlocks) {
                    nav.go(Route.AccountLink(AccountLinkMode.SignIn))
                }
                Gap(4.dp)
                TextAction("Pair with another device") { nav.go(Route.JoinAccount) }
                TextAction("Sign in on another device instead", color = colors.soft) {
                    nav.go(Route.AccountLink(AccountLinkMode.SignIn, sameDevice = false))
                }
                TextAction("Join someone else's account", color = colors.soft) { nav.go(Route.JoinAsPerson) }
                Gap(16.dp)
                Divider()
                TextAction(if (showAdvanced) "Hide advanced" else "Advanced", color = colors.soft) {
                    showAdvanced = !showAdvanced
                }
                if (showAdvanced) {
                    TextAction("Create account on a custom server", color = colors.soft) {
                        nav.go(Route.CreateAccount)
                    }
                }
            }

            signIn.signedIn -> {
                Fact("Account", "Signed in", colors.ink)
                notice?.let {
                    Gap(12.dp)
                    Text(it, style = KilljoyType.small, color = colors.ink)
                }
                error?.let {
                    Gap(12.dp)
                    ErrorText(it)
                }
                Gap(12.dp)
                Text(
                    "New devices can join your account by signing in.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                Gap(20.dp)
                Divider()
                Heading("Passkey lock")
                Text(
                    "Lock with a passkey, so Killjoy can't read your account.",
                    style = KilljoyType.body,
                    color = colors.ink,
                )
                Gap(4.dp)
                TextAction("Manage passkey lock") {
                    openCustomTab(context, "${Killjoy.accountsBaseUrl()}/account")
                }
                TextAction(if (showPasskeyInfo) "Hide details" else "Privacy options", color = colors.soft) {
                    showPasskeyInfo = !showPasskeyInfo
                }
                if (showPasskeyInfo) {
                    Gap(6.dp)
                    Quiet(
                        "Your browser encrypts your account's keys under your passkey on accounts.killjoy.day, " +
                            "so Killjoy stores only encrypted data and cannot open it.",
                    )
                }
                Gap(20.dp)
                Divider()
                Heading("Sign out everywhere new")
                Text(
                    "Devices already in your account keep working, and new devices will need pairing unless you sign in again.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                Gap(4.dp)
                TextAction("Stop new devices from signing in", color = if (error == null) colors.pink else colors.ink) {
                    error = null
                    confirmStopSignIn = true
                }
                Gap(20.dp)
                Divider()
                Heading("Delete account")
                Text(
                    "Deletes your sign-in, email, passkeys, and saved keys from accounts.killjoy.day. To also delete encrypted records stored on the relay, email privacy@killjoy.day.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                Gap(4.dp)
                TextAction("Delete account on accounts.killjoy.day") {
                    openCustomTab(context, "${Killjoy.accountsBaseUrl()}/account")
                }
                Gap(20.dp)
                Divider()
                TextAction(if (showAdvanced) "Hide advanced" else "Advanced", color = colors.soft) {
                    showAdvanced = !showAdvanced
                }
                if (showAdvanced) {
                    Gap(8.dp)
                    account?.let { Fact("Server", AccountWords.relayHost(it.relay)) }
                    account?.let { Fact("Account ID", it.accountId) }
                }
            }

            else -> {
                Fact("Account", "Pairing only")
                notice?.let {
                    Gap(12.dp)
                    Text(it, style = KilljoyType.small, color = colors.ink)
                }
                error?.let {
                    Gap(12.dp)
                    ErrorText(it)
                }
                Gap(12.dp)
                if (signIn.canAttach) {
                    Text(
                        "Turn on sign-in so new devices can join without a pairing code.",
                        style = KilljoyType.body,
                        color = colors.soft,
                    )
                    Gap(12.dp)
                    SignInPrivacyNote()
                    Gap(16.dp)
                    PrimaryButton("Turn on sign-in") { nav.go(Route.AccountLink(AccountLinkMode.Attach)) }
                } else {
                    Text(
                        AccountWords.friendlyAttachBlocked(signIn.attachBlockedReason),
                        style = KilljoyType.body,
                        color = colors.soft,
                    )
                }
                Gap(20.dp)
                Divider()
                Heading("Delete account")
                Text(
                    "This phone pairs directly and has no sign-in on accounts.killjoy.day. To delete your encrypted records from the relay, email privacy@killjoy.day.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                Gap(20.dp)
                Divider()
                TextAction(if (showAdvanced) "Hide advanced" else "Advanced", color = colors.soft) {
                    showAdvanced = !showAdvanced
                }
                if (showAdvanced) {
                    Gap(8.dp)
                    account?.let { Fact("Server", AccountWords.relayHost(it.relay)) }
                    account?.let { Fact("Account ID", it.accountId) }
                }
            }
        }
    }
}
