package day.killjoy.app.ui

import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.AccountDetachedView
import uniffi.killjoy_ffi.AccountLinkCancelledView
import uniffi.killjoy_ffi.AccountLinkPurposeView
import uniffi.killjoy_ffi.AccountLinkStartedView
import uniffi.killjoy_ffi.AccountLinkStateView
import uniffi.killjoy_ffi.AccountSignInStatusView
import uniffi.killjoy_ffi.DeviceException

class AccountLinkControllerTest {
    private class FakeAccountLinkApi : AccountLinkApi {
        var nextStarted: AccountLinkStartedView = AccountLinkStartedView(
            id = "link1",
            url = "https://accounts.killjoy.day/link/link1",
            checkCode = "ABC-DEF",
            purpose = AccountLinkPurposeView.JOIN,
            expiresAt = 601_000L,
        )
        var startError: Exception? = null
        var cancelError: Exception? = null
        var pollQueue: ArrayDeque<AccountLinkStateView> = ArrayDeque()
        var currentState: AccountLinkStateView = AccountLinkStateView.None

        val startedCalls = mutableListOf<Triple<AccountLinkMode, String?, String>>()
        var pollCalls = 0
        var cancelCalls = 0
        var detachCalls = 0

        override fun accountSignInStatus(): AccountSignInStatusView = AccountSignInStatusView(
            hasAccount = false,
            signedIn = false,
            keeperId = null,
            canAttach = false,
            attachBlockedReason = "this device has no account yet",
            accountsUrl = "https://accounts.killjoy.day",
            link = currentState,
        )

        override fun startAccountSignIn(accountsUrl: String?, deviceName: String): AccountLinkStartedView {
            startedCalls += Triple(AccountLinkMode.SignIn, accountsUrl, deviceName)
            return startWith(AccountLinkPurposeView.JOIN)
        }

        override fun startAccountCreate(accountsUrl: String?, deviceName: String): AccountLinkStartedView {
            startedCalls += Triple(AccountLinkMode.Create, accountsUrl, deviceName)
            return startWith(AccountLinkPurposeView.ATTACH)
        }

        override fun startAccountAttach(accountsUrl: String?): AccountLinkStartedView {
            startedCalls += Triple(AccountLinkMode.Attach, accountsUrl, "")
            return startWith(AccountLinkPurposeView.ATTACH)
        }

        private fun startWith(purpose: AccountLinkPurposeView): AccountLinkStartedView {
            startError?.let { throw it }
            val started = nextStarted.copy(purpose = purpose)
            currentState = AccountLinkStateView.Waiting(
                id = started.id,
                url = started.url,
                checkCode = started.checkCode,
                purpose = started.purpose,
                expiresAt = started.expiresAt,
            )
            return started
        }

        override fun accountLinkState(): AccountLinkStateView {
            pollCalls += 1
            if (pollQueue.isNotEmpty()) {
                currentState = pollQueue.removeFirst()
            }
            return currentState
        }

        override fun cancelAccountLink(): AccountLinkCancelledView {
            cancelCalls += 1
            cancelError?.let { throw it }
            val id = (currentState as? AccountLinkStateView.Waiting)?.id ?: nextStarted.id
            currentState = AccountLinkStateView.Cancelled
            return AccountLinkCancelledView(id = id)
        }

        override fun detachAccount(): AccountDetachedView {
            detachCalls += 1
            return AccountDetachedView(revokedIds = listOf("c_keeper"))
        }
    }

    @Test
    fun startSignInCreateAndAttachPassNullUrlAndEnterWaiting() {
        val api = FakeAccountLinkApi()
        val controller = AccountLinkController(api, now = { 1_000L })

        val signIn = controller.start(AccountLinkMode.SignIn, "Pixel")
        assertTrue(signIn is LinkUiState.Waiting)
        signIn as LinkUiState.Waiting
        assertEquals("link1", signIn.id)
        assertEquals("ABC-DEF", signIn.checkCode)
        assertEquals(AccountLinkPurposeView.JOIN, signIn.purpose)
        assertEquals("link1", controller.activeLinkId)
        assertEquals(Triple(AccountLinkMode.SignIn, null, "Pixel"), api.startedCalls.last())

        val create = controller.start(AccountLinkMode.Create, "Pixel")
        assertTrue(create is LinkUiState.Waiting)
        assertEquals(AccountLinkPurposeView.ATTACH, (create as LinkUiState.Waiting).purpose)
        assertEquals(Triple(AccountLinkMode.Create, null, "Pixel"), api.startedCalls.last())

        val attach = controller.start(AccountLinkMode.Attach)
        assertTrue(attach is LinkUiState.Waiting)
        assertEquals(AccountLinkPurposeView.ATTACH, (attach as LinkUiState.Waiting).purpose)
        assertEquals(Triple(AccountLinkMode.Attach, null, ""), api.startedCalls.last())
    }

    @Test
    fun pollingStaysWaitingThenCompletesOnDone() = runTest {
        val api = FakeAccountLinkApi()
        val waiting = AccountLinkStateView.Waiting(
            id = "link1",
            url = "https://accounts.killjoy.day/link/link1",
            checkCode = "ABC-DEF",
            purpose = AccountLinkPurposeView.JOIN,
            expiresAt = 601_000L,
        )
        val done = AccountLinkStateView.Done(
            purpose = AccountLinkPurposeView.JOIN,
            accountId = "a_1234567890abcdef",
            personId = "p_1234567890abcdef",
            keeperId = null,
        )
        api.pollQueue.addAll(listOf(waiting, waiting, done))

        val controller = AccountLinkController(api, now = { 2_000L })
        controller.start(AccountLinkMode.SignIn, "Pixel")

        val intervals = mutableListOf<Long>()
        val settled = controller.pollUntilSettled(intervalMs = 1_500L) { intervals += it }

        assertEquals(
            LinkUiState.Done(AccountLinkPurposeView.JOIN, "a_1234567890abcdef", "p_1234567890abcdef", null),
            settled,
        )
        assertEquals(listOf(1_500L, 1_500L, 1_500L), intervals)
        assertEquals(3, api.pollCalls)
        assertNull(controller.activeLinkId)
    }

    @Test
    fun pollingStopsOnFailedWithFriendlyReason() = runTest {
        val api = FakeAccountLinkApi()
        api.pollQueue.addAll(
            listOf(
                AccountLinkStateView.Waiting("link1", "https://accounts.killjoy.day/link/link1", "ABC-DEF", AccountLinkPurposeView.JOIN, 601_000L),
                AccountLinkStateView.Failed("sign-in link timed out before the browser confirmed it"),
            ),
        )

        val controller = AccountLinkController(api, now = { 2_000L })
        controller.start(AccountLinkMode.SignIn, "Pixel")

        val settled = controller.pollUntilSettled(intervalMs = 1_500L) {}
        assertTrue(settled is LinkUiState.Failed)
        assertTrue((settled as LinkUiState.Failed).reason.contains("10 minutes"))
        assertEquals(2, api.pollCalls)
        assertNull(controller.activeLinkId)
    }

    @Test
    fun pollingStopsOnCancelled() = runTest {
        val api = FakeAccountLinkApi()
        api.pollQueue.add(AccountLinkStateView.Cancelled)

        val controller = AccountLinkController(api, now = { 2_000L })
        controller.start(AccountLinkMode.SignIn, "Pixel")

        val settled = controller.pollUntilSettled(intervalMs = 1_500L) {}
        assertEquals(LinkUiState.Cancelled, settled)
        assertEquals(1, api.pollCalls)
        assertNull(controller.activeLinkId)
    }

    @Test
    fun pollingMarksExpiredAtDeadlineAndRestartCancelsLingeringLink() = runTest {
        val api = FakeAccountLinkApi()
        var clock = 1_000L
        val controller = AccountLinkController(api, now = { clock })
        controller.start(AccountLinkMode.SignIn, "Pixel")

        val settled = controller.pollUntilSettled(intervalMs = 1_500L) {
            // Advance past the 10-minute lifetime on the second tick.
            clock = if (clock == 1_000L) 300_000L else 601_000L
        }

        assertEquals(LinkUiState.Expired("link1", "ABC-DEF", AccountLinkPurposeView.JOIN), settled)
        assertEquals(2, api.pollCalls)

        // Starting again cancels the lingering link first and opens a fresh one.
        api.nextStarted = AccountLinkStartedView(
            id = "link2",
            url = "https://accounts.killjoy.day/link/link2",
            checkCode = "XYZ-234",
            purpose = AccountLinkPurposeView.JOIN,
            expiresAt = 1_201_000L,
        )
        val restarted = controller.start(AccountLinkMode.SignIn, "Pixel")
        assertEquals(1, api.cancelCalls)
        assertTrue(restarted is LinkUiState.Waiting)
        assertEquals("link2", (restarted as LinkUiState.Waiting).id)
        assertEquals("XYZ-234", restarted.checkCode)
    }

    @Test
    fun backingOutCancelsWaitingLinkAndHandlesAlreadyEndedLink() {
        val api = FakeAccountLinkApi()
        val controller = AccountLinkController(api, now = { 1_000L })
        controller.start(AccountLinkMode.SignIn, "Pixel")

        val cancelled = controller.cancel()
        assertEquals(LinkUiState.Cancelled, cancelled)
        assertEquals(1, api.cancelCalls)
        assertNull(controller.activeLinkId)

        // Cancelling after the node already cleared the wait still succeeds cleanly.
        api.cancelError = DeviceException.NotFound("no sign-in link is waiting")
        val again = controller.cancel()
        assertEquals(LinkUiState.Cancelled, again)
        assertEquals(2, api.cancelCalls)
    }

    @Test
    fun syncExistingAdoptsWaitingLinkIgnoresStaleTerminalsAndRecoversAfterBackground() {
        val api = FakeAccountLinkApi()

        // Stale terminal state from an earlier attempt is ignored when no link is owned.
        api.currentState = AccountLinkStateView.Cancelled
        val fresh = AccountLinkController(api, now = { 1_000L })
        assertEquals(LinkUiState.Idle, fresh.syncExisting())

        // An in-flight waiting link is adopted even with no saved link id.
        api.currentState = AccountLinkStateView.Waiting(
            id = "link-bg",
            url = "https://accounts.killjoy.day/link/link-bg",
            checkCode = "MNO-PQR",
            purpose = AccountLinkPurposeView.ATTACH,
            expiresAt = 601_000L,
        )
        val adopted = fresh.syncExisting()
        assertTrue(adopted is LinkUiState.Waiting)
        assertEquals("link-bg", fresh.activeLinkId)

        // When recreated with a saved link id after the link finished in the background, Done is shown.
        api.currentState = AccountLinkStateView.Done(
            purpose = AccountLinkPurposeView.ATTACH,
            accountId = "a_done",
            personId = "p_done",
            keeperId = "c_keeper",
        )
        val restored = AccountLinkController(api, now = { 10_000L }, initialLinkId = "link-bg")
        assertEquals(
            LinkUiState.Done(AccountLinkPurposeView.ATTACH, "a_done", "p_done", "c_keeper"),
            restored.syncExisting(),
        )

        // If the process restarted and lost the link completely, show a retryable failure.
        api.currentState = AccountLinkStateView.None
        val lost = AccountLinkController(api, now = { 10_000L }, initialLinkId = "link-bg")
        assertTrue(lost.syncExisting() is LinkUiState.Failed)
    }

    @Test
    fun startMapsErrorsAndAdoptsAlreadyWaitingConflict() {
        val api = FakeAccountLinkApi()
        api.startError = DeviceException.Conflict("this device has blocks that haven't retired")

        val controller = AccountLinkController(api, now = { 1_000L })
        val failed = controller.start(AccountLinkMode.Create, "Pixel")
        assertEquals(
            LinkUiState.Failed("Remove active local rules before linking an account."),
            failed,
        )

        // If a wait is already active in the node, Conflict adopts it rather than stranding the user.
        api.startError = DeviceException.Conflict("a sign-in link is already waiting")
        api.currentState = AccountLinkStateView.Waiting(
            id = "existing",
            url = "https://accounts.killjoy.day/link/existing",
            checkCode = "QRS-TUV",
            purpose = AccountLinkPurposeView.JOIN,
            expiresAt = 601_000L,
        )
        val adopted = controller.start(AccountLinkMode.SignIn, "Pixel")
        assertTrue(adopted is LinkUiState.Waiting)
        assertEquals("existing", (adopted as LinkUiState.Waiting).id)
    }
}
