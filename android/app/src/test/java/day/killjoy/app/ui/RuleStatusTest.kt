package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.DeviceInfoView
import uniffi.killjoy_ffi.DeviceUsage
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.DraftDevice
import uniffi.killjoy_ffi.DraftFocus
import uniffi.killjoy_ffi.DraftNetwork
import uniffi.killjoy_ffi.DraftPlace
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.Per
import uniffi.killjoy_ffi.PlaceZoneInput
import uniffi.killjoy_ffi.Progress
import uniffi.killjoy_ffi.RuleDraft
import uniffi.killjoy_ffi.RuleView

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
        unreadable: Boolean = false,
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
        unreadable = unreadable,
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
        assertEquals("Everything is blocked until missing rules arrive or are abandoned.", words.sentence(rule, now))
        assertEquals("Missing rules from an unnamed device", words.title(view(draft = draft(), missingFrom = ""), now))
    }

    @Test
    fun aRuleWaitingForYouSaysSoWhateverElseIsTrue() {
        val rule = view(draft = draft(), inForce = false, awaitingAcceptance = true, awaitingYou = true, ownerId = "p_partner")
        assertEquals("Awaiting your acceptance" to false, ruleStatus(rule, now, names))
        assertEquals("From another person", Acceptance.origin(rule, names))
        assertFalse(Acceptance.mine(rule))
        assertEquals(
            "Another person created this rule for you. It won't apply until you accept it.",
            Acceptance.explain(rule, names),
        )
        val ifAccepted = Acceptance.ifAccepted(rule, names)
        assertTrue(ifAccepted[1], ifAccepted[1].startsWith("Acceptance can't be undone. Only another person can remove it"))
        assertTrue(ifAccepted[1], ifAccepted[1].contains("after a 1 day delay"))
    }

    @Test
    fun aRuleYouMadeAboutSomeoneElseWaitsForThem() {
        val rule = view(draft = draft(), awaitingAcceptance = true, subjectId = "p_partner")
        assertEquals("Awaiting acceptance from another person" to false, ruleStatus(rule, now, names))
        assertEquals("For another person", Acceptance.origin(rule, names))
        assertTrue(Acceptance.mine(rule))
        // Without the account's devices, the other person is still named plainly.
        assertEquals("Awaiting acceptance from another person", ruleStatus(rule, now).first)
    }

    @Test
    fun anAcceptedRuleSaysWhoMadeItAndNothingAboutWaiting() {
        val rule = view(draft = draft(), inForce = true, ownerId = "p_partner")
        assertEquals("Active", ruleStatus(rule, now, names).first)
        assertEquals("From another person", Acceptance.origin(rule, names))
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
            "YouTube and reddit.com limit",
            words.title(draft(Limit.Time(30u, Per.Day)).copy(name = "", sites = listOf("reddit.com")), now),
        )
        assertEquals(
            "YouTube and reddit.com are always blocked.",
            words.sentence(draft().copy(sites = listOf("reddit.com")), now),
        )
        assertEquals(
            "reddit.com is always allowed.",
            words.sentence(site.copy(allow = true), now),
        )
        assertEquals("everything except reddit.com", words.target(site.copy(everythingExcept = true)))
    }

    @Test
    fun unreadableRuleReportsNewerVersionInStatus() {
        val rule = view(draft = draft(), inForce = true, unreadable = true)
        assertEquals("Active (newer rule version)" to true, ruleStatus(rule, now))
    }

    @Test
    fun ruleWordsReadsPlaceDeviceWifiAndFocusConditions() {
        val words = RuleWords(
            deviceName = { if (it == "c_laptop") "Work laptop" else null },
            thisDeviceId = "c_phone",
        ) { if (it == "com.google.android.youtube") "YouTube" else it }

        val atOffice = draft().copy(
            name = "",
            onlyPlace = DraftPlace(name = "Office", away = false, shared = false),
            onlyDevice = DraftDevice.Client("c_phone"),
        )
        assertEquals("YouTube at Office", words.title(atOffice, now))
        assertEquals("While at Office, on this phone, YouTube is blocked.", words.sentence(atOffice, now))

        val awayDnd = draft().copy(
            name = "",
            onlyPlace = DraftPlace(name = "Home", away = true, shared = true),
            onlyNetwork = DraftNetwork(ssid = "GuestWiFi", away = false),
            onlyFocus = DraftFocus.DND,
            onlyDevice = DraftDevice.Platform("android"),
        )
        assertEquals(
            "While away from Home, on GuestWiFi Wi-Fi, while Do Not Disturb is on, on Android devices, YouTube is blocked.",
            words.sentence(awayDnd, now),
        )

        val allowAtOffice = draft(allow = true).copy(
            onlyPlace = DraftPlace(name = "Office", away = false, shared = false),
        )
        assertEquals("YouTube is always allowed, while at Office.", words.sentence(allowAtOffice, now))

        assertEquals("150 m", formatRadius(150.0))
        assertEquals("1 km", formatRadius(1000.0))
        assertEquals("1.5 km", formatRadius(1500.0))
        assertEquals("macOS", platformLabel("macos"))
        assertEquals(
            "Wi-Fi network “OfficeWiFi”",
            placeZoneSummary(PlaceZoneInput.Wifi("OfficeWiFi")),
        )
    }

    @Test
    fun blockScreenOriginLineSaysWhoSetTheRuleAndWhen() {
        val own = view(draft = draft()).copy(fromThisDevice = true, senderName = null, addedAt = now - 5 * 86_400_000L)
        assertEquals("You set this rule on ${dayOfYear(own.addedAt, now)}.", ruleOriginLine(own, names, now))

        val fromOtherDevice = view(draft = draft()).copy(fromThisDevice = false, senderName = "laptop", addedAt = now)
        assertEquals("You set this rule on laptop today.", ruleOriginLine(fromOtherDevice, names, now))

        val fromPartner = view(draft = draft(), ownerId = "p_partner").copy(addedAt = now - 86_400_000L)
        assertEquals("Another person set this rule yesterday.", ruleOriginLine(fromPartner, names, now))

        val missing = view(draft = draft(), missingFrom = "Work laptop")
        assertEquals(null, ruleOriginLine(missing, names, now))
    }
}
