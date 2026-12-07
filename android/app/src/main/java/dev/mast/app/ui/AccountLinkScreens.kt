package dev.mast.app.ui

import android.content.ActivityNotFoundException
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
import dev.mast.app.core.Mast
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.mast_ffi.AccountLinkPurposeView
import uniffi.mast_ffi.AccountLinkStateView
import uniffi.mast_ffi.AccountSignInStatusView
import uniffi.mast_ffi.DeviceStatus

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

/** Short privacy disclosure shown wherever account sign-in is offered. */
@Composable
fun SignInPrivacyNote(modifier: Modifier = Modifier) {
    val context = LocalContext.current
    Column(modifier) {
        Quiet(
            "Signing in keeps a copy of your account's keys at accounts.mast.day so new devices can join. " +
                "A passkey lock or pairing avoids that copy.",
        )
        TextAction("Privacy at mast.day/privacy", color = colors.tide) {
            openCustomTab(context, Mast.PRIVACY_URL)
        }
    }
}

/**
 * Browser sign-in flow for joining an account, creating one with a sign-in, or
 * attaching a sign-in to an existing account. Opens `accounts.mast.day/link/…`
 * in a Custom Tab, shows the check code large on the phone, and polls until
 * done, expired, failed, or cancelled.
 */
@Composable
fun AccountLinkScreen(nav: Nav, mode: AccountLinkMode) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val deviceName = remember { Mast.defaultDeviceName(context) }
    var savedLinkId by rememberSaveable { mutableStateOf<String?>(null) }
    var launchedLinkId by rememberSaveable { mutableStateOf<String?>(null) }
    var cancelling by remember { mutableStateOf(false) }

    val controller = remember {
        AccountLinkController(DeviceAccountLinkApi(Mast.device), initialLinkId = savedLinkId)
    }
    val state by controller.state.collectAsState()
    val now = rememberNow(1_000)

    val title = when (mode) {
        AccountLinkMode.SignIn -> "Sign in"
        AccountLinkMode.Create -> "Create account"
        AccountLinkMode.Attach -> "Attach sign-in"
    }

    // Start the link on open, or adopt one that was already waiting across recreation.
    LaunchedEffect(Unit) {
        withContext(Dispatchers.IO) {
            val existing = controller.syncExisting()
            if (existing is LinkUiState.Idle) {
                controller.start(mode, deviceName)
            }
        }
    }

    // Keep saved state synced, open the Custom Tab once per link id, and notify on completion.
    LaunchedEffect(state) {
        savedLinkId = controller.activeLinkId
        when (val current = state) {
            is LinkUiState.Waiting -> {
                if (launchedLinkId != current.id) {
                    launchedLinkId = current.id
                    openCustomTab(context, current.url)
                }
            }
            is LinkUiState.Done -> Mast.rulesChanged()
            else -> {}
        }
    }

    // Poll while waiting. LaunchedEffect stays alive while the Custom Tab is on top.
    val waiting = state as? LinkUiState.Waiting
    LaunchedEffect(waiting?.id) {
        if (waiting == null) return@LaunchedEffect
        withContext(Dispatchers.IO) {
            controller.pollUntilSettled(AccountLinkController.POLL_INTERVAL_MS)
        }
    }

    // Transition immediately when the local countdown hits zero rather than waiting a beat.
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
        scope.launch {
            withContext(Dispatchers.IO) {
                controller.start(mode, deviceName)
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

    fun finishJoined(toDevices: Boolean) {
        Setup.finish(context)
        if (toDevices) {
            nav.reset(Route.Settings, Route.Devices)
        } else {
            nav.reset(Route.Today)
        }
    }

    BackHandler(enabled = true) {
        if (state is LinkUiState.Done) {
            if (mode == AccountLinkMode.Attach) nav.back() else finishJoined(toDevices = false)
        } else {
            cancelAndBack()
        }
    }

    when (val current = state) {
        LinkUiState.Idle,
        LinkUiState.Starting,
        -> Page(title = title, onBack = ::cancelAndBack) {
            Quiet("Connecting to accounts.mast.day…")
        }

        is LinkUiState.Waiting -> {
            val left = (current.expiresAt - now).coerceAtLeast(0L)
            Page(
                title = title,
                onBack = ::cancelAndBack,
                footer = {
                    PrimaryButton("Open sign-in page") { openCustomTab(context, current.url) }
                    TextAction(if (cancelling) "Cancelling…" else "Cancel", color = colors.fog) {
                        if (!cancelling) cancelAndBack()
                    }
                },
            ) {
                Text(
                    "Check that accounts.mast.day shows this exact code before confirming.",
                    style = MastType.body,
                    color = colors.fog,
                )
                Gap(28.dp)
                Text(
                    current.checkCode,
                    style = MastType.headline.copy(
                        fontSize = 44.sp,
                        lineHeight = 52.sp,
                        letterSpacing = 4.sp,
                    ),
                    color = colors.ink,
                    modifier = Modifier.semantics {
                        contentDescription = "Check code ${current.checkCode.toCharArray().joinToString(" ")}"
                    },
                )
                Gap(16.dp)
                Text(
                    if (left > 0L) "Waiting for confirmation. Expires in ${timeLeft(left)}." else "This sign-in link has expired.",
                    style = MastType.strong,
                    color = if (left > 0L) colors.tide else colors.flare,
                )
                Gap(20.dp)
                SignInPrivacyNote()
            }
        }

        is LinkUiState.Expired -> Page(
            title = "Link expired",
            onBack = ::cancelAndBack,
            footer = {
                PrimaryButton("Start again", enabled = !cancelling, onClick = ::retry)
                TextAction("Back", color = colors.fog) { if (!cancelling) cancelAndBack() }
            },
        ) {
            Text(
                "This sign-in link expired after 10 minutes. Start again to get a new code.",
                style = MastType.body,
                color = colors.ink,
            )
            Gap(16.dp)
            SignInPrivacyNote()
        }

        is LinkUiState.Failed -> Page(
            title = title,
            onBack = nav::back,
            footer = {
                PrimaryButton("Start again", onClick = ::retry)
                TextAction("Back", color = colors.fog, onClick = nav::back)
            },
        ) {
            Text(current.reason, style = MastType.body, color = colors.flare)
            Gap(16.dp)
            SignInPrivacyNote()
        }

        LinkUiState.Cancelled -> Page(
            title = title,
            onBack = nav::back,
            footer = {
                PrimaryButton("Start again", onClick = ::retry)
                TextAction("Back", color = colors.fog, onClick = nav::back)
            },
        ) {
            Text("Sign-in cancelled.", style = MastType.body, color = colors.fog)
        }

        is LinkUiState.Done -> if (mode == AccountLinkMode.Attach) {
            Page(
                title = "Sign-in attached",
                footer = { PrimaryButton("Done", onClick = nav::back) },
            ) {
                Text(
                    "New devices can now join your account by signing in.",
                    style = MastType.sentence,
                    color = colors.ink,
                )
                Gap(16.dp)
                Quiet("Account ${current.accountId.take(12)}…")
            }
        } else {
            Page(
                title = if (current.purpose == AccountLinkPurposeView.ATTACH) "Account created" else "Phone linked",
                footer = {
                    PrimaryButton("View devices") { finishJoined(toDevices = true) }
                    TextAction("Go to Today", color = colors.fog) { finishJoined(toDevices = false) }
                },
            ) {
                Text(
                    "Rules, limits, and usage are now syncing with your account.",
                    style = MastType.sentence,
                    color = colors.ink,
                )
                Gap(16.dp)
                Quiet("Account ${current.accountId.take(12)}…")
            }
        }
    }
}

private class AccountScreenData(
    val status: DeviceStatus,
    val signIn: AccountSignInStatusView,
    val hasBlocks: Boolean,
)

/** Settings -> Account: sign-in status, attaching a sign-in, or detaching it. */
@Composable
fun AccountScreen(nav: Nav) {
    val revision by Mast.revision.collectAsState()
    val scope = rememberCoroutineScope()
    var refreshTick by remember { mutableIntStateOf(0) }
    var confirmDetach by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<String?>(null) }

    LifecycleResumeEffect(Unit) {
        refreshTick += 1
        onPauseOrDispose {}
    }

    val data = rememberPolled(4_000, revision, refreshTick) { at ->
        runCatching {
            AccountScreenData(
                status = Mast.device.status(),
                signIn = Mast.device.accountSignInStatus(),
                hasBlocks = Mast.device.rules(at).any { !it.draft.allow },
            )
        }.getOrNull()
    }

    fun detach() {
        busy = true
        error = null
        notice = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { Mast.device.detachAccount() } }
            busy = false
            result.onSuccess {
                confirmDetach = false
                notice = "Sign-in detached. Devices already in the account stay in it, and a new device will need pairing unless a sign-in is attached again."
                Mast.rulesChanged()
                refreshTick += 1
            }.onFailure { problem ->
                error = AccountWords.friendlyError(problem.message)
            }
        }
    }

    if (confirmDetach) {
        BackHandler(enabled = !busy) { confirmDetach = false }
        Page(
            title = "Detach sign-in",
            onBack = { if (!busy) confirmDetach = false },
            footer = {
                error?.let {
                    Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp))
                }
                PrimaryButton(if (busy) "Detaching…" else "Detach sign-in", enabled = !busy, onClick = ::detach)
                TextAction("Cancel", color = colors.fog) { if (!busy) confirmDetach = false }
            },
        ) {
            Text("Detach sign-in from this account?", style = MastType.sentence, color = colors.ink)
            Gap(12.dp)
            Text(
                "Devices already in the account stay in it. A new device will need pairing unless a sign-in is attached again.",
                style = MastType.body,
                color = colors.ink,
            )
            Gap(10.dp)
            Text(
                "This revokes the sign-in keeper and rotates encryption keys, so accounts.mast.day can no longer read new data or admit devices.",
                style = MastType.body,
                color = colors.fog,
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
            Text("A sign-in is waiting for confirmation.", style = MastType.strong, color = colors.tide)
            TextAction("Resume sign-in") { nav.go(Route.AccountLink(resumeMode)) }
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
                Fact("Sign-in", "Not attached")
                Fact("Account", "None")
                Gap(12.dp)
                Text(
                    "This phone isn't linked to an account. Sign in to join an existing account, create a new account, or pair with another device.",
                    style = MastType.body,
                    color = colors.fog,
                )
                if (data.hasBlocks) {
                    Gap(8.dp)
                    Quiet("Remove active local rules before linking an account.")
                }
                Gap(16.dp)
                SignInPrivacyNote()
                Gap(16.dp)
                PrimaryButton("Sign in", enabled = !data.hasBlocks) {
                    nav.go(Route.AccountLink(AccountLinkMode.SignIn))
                }
                Gap(4.dp)
                if (!data.hasBlocks) {
                    TextAction("Create account") { nav.go(Route.AccountLink(AccountLinkMode.Create)) }
                }
                TextAction("Pair with a device") { nav.go(Route.JoinAccount) }
                TextAction("Join as a new person") { nav.go(Route.JoinAsPerson) }
                TextAction("Create account on a custom relay", color = colors.fog) { nav.go(Route.CreateAccount) }
            }

            signIn.signedIn -> {
                Fact("Sign-in", "Attached", colors.tide)
                account?.let { Fact("Relay", AccountWords.relayHost(it.relay)) }
                account?.let { Fact("Account", it.accountId.take(12) + "…") }
                signIn.keeperId?.let { Fact("Keeper", it.take(12) + "…") }
                notice?.let {
                    Gap(12.dp)
                    Text(it, style = MastType.small, color = colors.ink)
                }
                error?.let {
                    Gap(12.dp)
                    Text(it, style = MastType.small, color = colors.flare)
                }
                Gap(16.dp)
                Text(
                    "New devices can join this account by signing in at accounts.mast.day.",
                    style = MastType.body,
                    color = colors.fog,
                )
                Gap(12.dp)
                SignInPrivacyNote()
                Gap(20.dp)
                Divider()
                Heading("Detach sign-in")
                Text(
                    "Devices already in the account stay in it. A new device will need pairing unless a sign-in is attached again.",
                    style = MastType.body,
                    color = colors.fog,
                )
                Gap(4.dp)
                TextAction("Detach sign-in", color = colors.flare) {
                    error = null
                    confirmDetach = true
                }
            }

            else -> {
                Fact("Sign-in", "Not attached")
                account?.let { Fact("Relay", AccountWords.relayHost(it.relay)) }
                account?.let { Fact("Account", it.accountId.take(12) + "…") }
                notice?.let {
                    Gap(12.dp)
                    Text(it, style = MastType.small, color = colors.ink)
                }
                error?.let {
                    Gap(12.dp)
                    Text(it, style = MastType.small, color = colors.flare)
                }
                Gap(16.dp)
                if (signIn.canAttach) {
                    Text(
                        "This account uses pairing only. Attach a sign-in so new devices can join without a pairing code.",
                        style = MastType.body,
                        color = colors.fog,
                    )
                    Gap(12.dp)
                    SignInPrivacyNote()
                    Gap(16.dp)
                    PrimaryButton("Attach sign-in") { nav.go(Route.AccountLink(AccountLinkMode.Attach)) }
                } else {
                    Text(
                        signIn.attachBlockedReason ?: "This phone can't attach a sign-in right now.",
                        style = MastType.body,
                        color = colors.fog,
                    )
                    Gap(12.dp)
                    SignInPrivacyNote()
                }
            }
        }
    }
}
