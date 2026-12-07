package dev.mast.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.mast_ffi.DeviceInfoView
import uniffi.mast_ffi.DeviceUsage
import uniffi.mast_ffi.DraftAction
import uniffi.mast_ffi.Limit
import uniffi.mast_ffi.Per
import uniffi.mast_ffi.Progress
import uniffi.mast_ffi.RuleDraft
import uniffi.mast_ffi.RuleView

class RuleStatusTest {
    private val now = 1_796_644_800_000L

    private fun draft(limit: Limit? = null, allow: Boolean = false) = RuleDraft(
        name = "YouTube limit",
        allow = allow,
        apps = listOf("com.google.android.youtube"),
        categories = emptyList(),
        sites = emptyList(),
        everythingExcept = false,
        limit = limit,
        limitHereOnly = false,
        schedules = emptyList(),
        until = null,
        action = DraftAction.Block(close = false),
        retireDelayMs = 86_400_000uL,
        keepUntil = null,
        dayStarts = 240u,
        exit = null,
    )

    private fun view(
        draft: RuleDraft,
        inForce: Boolean = false,
        progress: Progress? = null,
        shared: Boolean = false,
        contributions: List<DeviceUsage> = emptyList(),
        retiringAt: Long? = null,
        pendingSync: Boolean = false,
        retiringPendingSync: Boolean = false,
        awaitingAcceptance: Boolean = false,
        awaitingYou: Boolean = false,
        ownerId: String? = null,
        subjectId: String? = null,
        missingFrom: String? = null,
    ) = RuleView(
        id = "r_aaaaaaaaaaaaaaaaaaaaaaaaaa",
        draft = draft,
        custom = false,
        json = "{}",
        addedAt = now - 60_000L,
        inForce = inForce,
        inForceUntil = null,
        nextStart = null,
        progress = progress,
        retiringAt = retiringAt,
        senderId = "c_other",
        senderName = "laptop",
        fromThisDevice = false,
        shared = shared,
        contributions = contributions,
        pendingSync = pendingSync,
        retiringPendingSync = retiringPendingSync,
        retiringNeedsApproval = false,
        lifted = false,
        liftedUntil = null,
        exit = null,
        unreadable = false,
        awaitingAcceptance = awaitingAcceptance,
        awaitingYou = awaitingYou,
        ownerId = ownerId,
        subjectId = subjectId,
        missingFrom = missingFrom,
    )

    private fun device(id: String, person: String) = DeviceInfoView(
        id = id, kind = "device", name = id, personId = person, thisDevice = id == "phone", valid = true,
        lastHeartbeat = null, capabilities = null, access = null, expiresAt = null,
    )

    private val names = Names("p_me", listOf(device("phone", "p_me"), device("partner-phone", "p_partner")))

    @Test
    fun theBlockForMissingRulesIsNamedForTheDeviceNotItsId() {
        val words = RuleWords(label = { it })
        val rule = view(draft = draft(), missingFrom = "Work laptop")
        assertEquals("Missing rules from Work laptop", words.title(rule, now))
        assertEquals("Everything is blocked until they reach this phone or are given up.", words.sentence(rule, now))
        assertEquals("Missing rules from an unnamed device", words.title(view(draft = draft(), missingFrom = ""), now))
    }

    @Test
    fun aRuleWaitingForYouSaysSoWhateverElseIsTrue() {
        val rule = view(draft = draft(), inForce = false, awaitingAcceptance = true, awaitingYou = true, ownerId = "p_partner")
        assertEquals("Waiting for you to accept" to false, ruleStatus(rule, now, names))
        assertEquals("Made by another person", Acceptance.origin(rule, names))
        assertFalse(Acceptance.mine(rule))
        assertEquals(
            "Another person made this rule about you. It doesn't count until you accept it on one of your devices.",
            Acceptance.explain(rule, names),
        )
        val ifAccepted = Acceptance.ifAccepted(rule, names)
        assertTrue(ifAccepted[1], ifAccepted[1].startsWith("An acceptance can't be withdrawn. Only another person can remove the rule"))
        assertTrue(ifAccepted[1], ifAccepted[1].contains("keeps holding for 1 day after they ask"))
    }

    @Test
    fun aRuleYouMadeAboutSomeoneElseWaitsForThem() {
        val rule = view(draft = draft(), awaitingAcceptance = true, subjectId = "p_partner")
        assertEquals("Waiting for another person to accept" to false, ruleStatus(rule, now, names))
        assertEquals("About another person", Acceptance.origin(rule, names))
        assertTrue(Acceptance.mine(rule))
        // Without the account's devices, the other person is still named plainly.
        assertEquals("Waiting for another person to accept", ruleStatus(rule, now).first)
    }

    @Test
    fun anAcceptedRuleSaysWhoMadeItAndNothingAboutWaiting() {
        val rule = view(draft = draft(), inForce = true, ownerId = "p_partner")
        assertEquals("Holding", ruleStatus(rule, now, names).first)
        assertEquals("Made by another person", Acceptance.origin(rule, names))
        assertEquals(null, Acceptance.origin(view(draft = draft()), names))
    }

    @Test
    fun sharedDailyLimitMentionsAcrossDevicesWhenMultipleDevicesContributed() {
        val rule = view(
            draft = draft(Limit.Time(30u, Per.Day)),
            inForce = true,
            progress = Progress(1920.0, 1800.0),
            shared = true,
            contributions = listOf(
                DeviceUsage("c_1", "phone", true, 600u),
                DeviceUsage("c_2", "laptop", false, 1320u),
            ),
        )
        val (text, holding) = ruleStatus(rule, now)
        assertTrue(holding)
        assertTrue(text.contains("across devices"))
        assertTrue(text.contains("32 min of 30 min"))
    }

    @Test
    fun pendingSyncAndPendingRetirementSyncAreReportedHonestly() {
        val unsent = view(draft = draft(), inForce = true, pendingSync = true)
        val (unsentText, holding) = ruleStatus(unsent, now)
        assertTrue(holding)
        assertTrue(unsentText.contains("waiting to sync"))

        val retiringUnsent = view(draft = draft(), inForce = true, retiringPendingSync = true)
        val (retiringText, _) = ruleStatus(retiringUnsent, now)
        assertTrue(retiringText.contains("removal waiting to sync", ignoreCase = true))
    }

    @Test
    fun ruleWordsReadsSentenceCleanly() {
        val words = RuleWords { if (it == "com.google.android.youtube") "YouTube" else it }
        assertEquals(
            "After 30 minutes a day, YouTube is blocked.",
            words.sentence(draft(Limit.Time(30u, Per.Day)), now),
        )
        assertFalse(ruleStatus(view(draft(allow = true)), now).second)
    }

    @Test
    fun ruleWordsNameSitesByTheirAddress() {
        val words = RuleWords { if (it == "com.google.android.youtube") "YouTube" else it }
        val site = draft().copy(apps = emptyList(), sites = listOf("reddit.com"))
        // An address keeps its lower case, even where a sentence or a title starts with it.
        assertEquals("reddit.com is always blocked.", words.sentence(site, now))
        assertEquals("reddit.com blocked", words.title(site.copy(name = ""), now))
        assertEquals(
            "YouTube and reddit.com are always blocked.",
            words.sentence(draft().copy(sites = listOf("reddit.com")), now),
        )
        assertEquals(
            "reddit.com stays open whatever else is blocked.",
            words.sentence(site.copy(allow = true), now),
        )
        assertEquals("everything except reddit.com", words.target(site.copy(everythingExcept = true)))
    }
}
