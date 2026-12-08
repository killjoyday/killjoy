package day.killjoy.app.ui

import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import uniffi.killjoy_ffi.AccountDetachedView
import uniffi.killjoy_ffi.AccountLinkCancelledView
import uniffi.killjoy_ffi.AccountLinkPurposeView
import uniffi.killjoy_ffi.AccountLinkStartedView
import uniffi.killjoy_ffi.AccountLinkStateView
import uniffi.killjoy_ffi.AccountSignInStatusView
import uniffi.killjoy_ffi.Device
import uniffi.killjoy_ffi.DeviceException

/** Which sign-in link flow the person started. */
enum class AccountLinkMode {
    /** Join an existing Killjoy account on a standalone or removed phone. */
    SignIn,

    /** Create a new Killjoy account with a sign-in on a standalone phone. */
    Create,

    /** Attach a sign-in to this phone's existing account. */
    Attach,
}

/**
 * The narrow slice of [Device] that sign-in screens call, so polling and state
 * transitions can be tested against a fake without the native library.
 */
interface AccountLinkApi {
    fun accountSignInStatus(): AccountSignInStatusView
    fun startAccountSignIn(accountsUrl: String?, deviceName: String): AccountLinkStartedView
    fun startAccountCreate(accountsUrl: String?, deviceName: String): AccountLinkStartedView
    fun startAccountAttach(accountsUrl: String?): AccountLinkStartedView
    fun accountLinkState(): AccountLinkStateView
    fun cancelAccountLink(): AccountLinkCancelledView
    fun detachAccount(): AccountDetachedView
}

class DeviceAccountLinkApi(private val device: Device) : AccountLinkApi {
    override fun accountSignInStatus(): AccountSignInStatusView = device.accountSignInStatus()

    override fun startAccountSignIn(accountsUrl: String?, deviceName: String): AccountLinkStartedView =
        device.startAccountSignIn(accountsUrl, deviceName)

    override fun startAccountCreate(accountsUrl: String?, deviceName: String): AccountLinkStartedView =
        device.startAccountCreate(accountsUrl, deviceName)

    override fun startAccountAttach(accountsUrl: String?): AccountLinkStartedView =
        device.startAccountAttach(accountsUrl)

    override fun accountLinkState(): AccountLinkStateView = device.accountLinkState()

    override fun cancelAccountLink(): AccountLinkCancelledView = device.cancelAccountLink()

    override fun detachAccount(): AccountDetachedView = device.detachAccount()
}

/** What the sign-in screen shows at each point in a link's life. */
sealed interface LinkUiState {
    data object Idle : LinkUiState
    data object Starting : LinkUiState
    data class Waiting(
        val id: String,
        val url: String,
        val checkCode: String,
        val purpose: AccountLinkPurposeView,
        val expiresAt: Long,
    ) : LinkUiState

    data class Expired(
        val id: String,
        val checkCode: String,
        val purpose: AccountLinkPurposeView,
    ) : LinkUiState

    data class Done(
        val purpose: AccountLinkPurposeView,
        val accountId: String,
        val personId: String,
        val keeperId: String?,
    ) : LinkUiState

    data class Failed(val reason: String) : LinkUiState
    data object Cancelled : LinkUiState
}

/**
 * Drives an account sign-in link from start through polling to completion,
 * expiry, failure, or cancellation.
 *
 * Callers run [syncExisting], [start], [pollOnce], and [cancel] on a
 * background dispatcher; [state] updates synchronously on each step.
 */
class AccountLinkController(
    private val api: AccountLinkApi,
    private val now: () -> Long = System::currentTimeMillis,
    initialLinkId: String? = null,
) {
    private val _state = MutableStateFlow<LinkUiState>(LinkUiState.Idle)
    val state: StateFlow<LinkUiState> = _state.asStateFlow()

    /** The link id this session owns, preserved across backgrounding and activity recreation. */
    var activeLinkId: String? = initialLinkId
        private set

    /**
     * Checks the node for an already-waiting link, or for the outcome of
     * [activeLinkId] if it settled while the screen was recreated. Ignores
     * stale terminal states from earlier unrelated attempts.
     */
    fun syncExisting(): LinkUiState {
        val current = try {
            api.accountLinkState()
        } catch (problem: Exception) {
            return set(LinkUiState.Failed(AccountWords.friendlyError(problem.message)))
        }
        return when (current) {
            is AccountLinkStateView.Waiting -> applyNodeState(current)
            is AccountLinkStateView.Done,
            is AccountLinkStateView.Failed,
            is AccountLinkStateView.Cancelled,
            -> if (activeLinkId != null) applyNodeState(current) else set(LinkUiState.Idle)
            AccountLinkStateView.None -> {
                if (activeLinkId != null) {
                    activeLinkId = null
                    set(LinkUiState.Failed("This sign-in link is no longer active. Start again to get a new code."))
                } else {
                    set(LinkUiState.Idle)
                }
            }
        }
    }

    /**
     * Starts a new link on `accounts.killjoy.day`. If a previous attempt expired
     * on the phone clock slightly before the node's own timer fired, cancels
     * the lingering wait first so the retry succeeds cleanly.
     */
    fun start(mode: AccountLinkMode, deviceName: String = ""): LinkUiState {
        if (_state.value is LinkUiState.Expired) {
            runCatching { api.cancelAccountLink() }
        }
        set(LinkUiState.Starting)
        val started = try {
            startMode(mode, deviceName)
        } catch (problem: Exception) {
            if (isAlreadyWaiting(problem)) {
                val existing = runCatching { api.accountLinkState() }.getOrNull()
                if (existing is AccountLinkStateView.Waiting) {
                    return applyNodeState(existing)
                }
            }
            activeLinkId = null
            return set(LinkUiState.Failed(AccountWords.friendlyError(problem.message)))
        }
        activeLinkId = started.id
        return set(
            if (now() >= started.expiresAt) {
                LinkUiState.Expired(started.id, started.checkCode, started.purpose)
            } else {
                LinkUiState.Waiting(started.id, started.url, started.checkCode, started.purpose, started.expiresAt)
            },
        )
    }

    /** Reads the node's current link state once and updates [state]. */
    fun pollOnce(): LinkUiState {
        val current = try {
            api.accountLinkState()
        } catch (problem: Exception) {
            return set(LinkUiState.Failed(AccountWords.friendlyError(problem.message)))
        }
        return applyNodeState(current)
    }

    /**
     * Polls every [intervalMs] while [state] is [LinkUiState.Waiting], stopping
     * as soon as the link finishes, fails, expires, or is cancelled.
     */
    suspend fun pollUntilSettled(
        intervalMs: Long = POLL_INTERVAL_MS,
        wait: suspend (Long) -> Unit = { delay(it) },
    ): LinkUiState {
        while (_state.value is LinkUiState.Waiting) {
            wait(intervalMs)
            if (_state.value !is LinkUiState.Waiting) break
            pollOnce()
        }
        return _state.value
    }

    /**
     * Cancels a waiting link in the node. If the link had already ended on its
     * own (`NotFound`), still clears local state to [LinkUiState.Cancelled].
     */
    fun cancel(): LinkUiState {
        try {
            api.cancelAccountLink()
        } catch (_: DeviceException.NotFound) {
            // Already ended before cancel reached the node.
        } catch (problem: Exception) {
            if (!isNotFoundMessage(problem)) {
                return set(LinkUiState.Failed(AccountWords.friendlyError(problem.message)))
            }
        }
        activeLinkId = null
        return set(LinkUiState.Cancelled)
    }

    private fun startMode(mode: AccountLinkMode, deviceName: String): AccountLinkStartedView = when (mode) {
        AccountLinkMode.SignIn -> api.startAccountSignIn(accountsUrl = null, deviceName = deviceName)
        AccountLinkMode.Create -> api.startAccountCreate(accountsUrl = null, deviceName = deviceName)
        AccountLinkMode.Attach -> api.startAccountAttach(accountsUrl = null)
    }

    private fun applyNodeState(current: AccountLinkStateView): LinkUiState = when (current) {
        is AccountLinkStateView.Waiting -> {
            activeLinkId = current.id
            if (now() >= current.expiresAt) {
                set(LinkUiState.Expired(current.id, current.checkCode, current.purpose))
            } else {
                set(LinkUiState.Waiting(current.id, current.url, current.checkCode, current.purpose, current.expiresAt))
            }
        }
        is AccountLinkStateView.Done -> {
            activeLinkId = null
            set(LinkUiState.Done(current.purpose, current.accountId, current.personId, current.keeperId))
        }
        is AccountLinkStateView.Failed -> {
            activeLinkId = null
            set(LinkUiState.Failed(AccountWords.friendlyError(current.reason)))
        }
        AccountLinkStateView.Cancelled -> {
            activeLinkId = null
            set(LinkUiState.Cancelled)
        }
        AccountLinkStateView.None -> {
            if (activeLinkId != null || _state.value is LinkUiState.Waiting) {
                activeLinkId = null
                set(LinkUiState.Failed("This sign-in link is no longer active. Start again to get a new code."))
            } else {
                set(LinkUiState.Idle)
            }
        }
    }

    private fun set(next: LinkUiState): LinkUiState {
        _state.value = next
        return next
    }

    private fun isAlreadyWaiting(problem: Exception): Boolean =
        problem.message?.contains("already waiting", ignoreCase = true) == true

    private fun isNotFoundMessage(problem: Exception): Boolean =
        problem.message?.contains("no sign-in link is waiting", ignoreCase = true) == true

    companion object {
        const val POLL_INTERVAL_MS = 1_500L
    }
}
