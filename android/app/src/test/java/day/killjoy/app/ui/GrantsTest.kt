package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.ProposalView
import uniffi.killjoy_ffi.ProposedRule
import uniffi.killjoy_ffi.RetireEventView
import uniffi.killjoy_ffi.RetireTermsView
import uniffi.killjoy_ffi.RuleDraft

class GrantsTest {
    private val now = 1_796_644_800_000L
    private val day = 86_400_000L

    @Test
    fun presets_match_the_dashboard() {
        assertEquals(
            listOf("Send events only", "Read daily totals and send events"),
            Grants.appPresets.map { it.label },
        )
        val coach = Grants.agentPresets[1].draft.choice(now)
        assertEquals(listOf("summary", "rules"), coach.read)
        assertTrue(coach.addBlock)
        assertEquals(day.toULong(), coach.blockMaxRetireMs)
        assertEquals(now + 30 * day, coach.expiresAt)
        assertEquals(listOf("summary", "rules", "detail"), Grants.agentPresets[2].draft.choice(now).read)
        val readOnly = Grants.agentPresets[0].draft.choice(now)
        assertEquals(false, readOnly.addBlock)
        assertNull(readOnly.blockMaxRetireMs)
        assertNull(readOnly.expiresAt)
    }

    @Test
    fun a_changed_draft_matches_no_preset() {
        val coach = Grants.agentPresets[1].draft
        assertEquals(Grants.agentPresets[1], Grants.matching("agent", coach))
        assertNull(Grants.matching("agent", coach.copy(addAllow = true)))
        assertNull(Grants.matching("agent", coach.copy(blockCap = BlockCap.Any)))
        // The cap doesn't matter while blocks aren't allowed.
        assertEquals(Grants.appPresets[0], Grants.matching("app", GrantDraft(blockCap = BlockCap.Week)))
    }

    @Test
    fun read_kinds_go_in_the_core_order() {
        val choice = GrantDraft(read = setOf("detail", "summary", "ext")).choice(now)
        assertEquals(listOf("summary", "detail", "ext"), choice.read)
    }

    @Test
    fun any_delay_is_no_cap() {
        val choice = GrantDraft(addBlock = true, blockCap = BlockCap.Any).choice(now)
        assertNull(choice.blockMaxRetireMs)
        assertEquals(0uL, GrantDraft(addBlock = true, blockCap = BlockCap.None).choice(now).blockMaxRetireMs)
    }

    @Test
    fun expiry_words() {
        assertEquals("Does not expire.", Grants.expiryWords(null, now))
        assertTrue(Grants.expiryWords(now + 2 * day, now).startsWith("Expires "))
        // Far off, a date rather than a weekday.
        val month = Grants.expiryWords(now + 30 * day, now)
        assertTrue(month, month.startsWith("Expires ") && month.endsWith("(in 30 days)."))
        assertTrue(Grants.expiryWords(now - day, now).startsWith("Expired "))
    }

    @Test
    fun removal_waits_out_the_rules_delay() {
        val terms = RetireTermsView(delayMs = day.toULong(), notBefore = null, needsApproval = false)
        val words = retireTiming(allow = false, terms = terms, now = now)
        assertTrue(words, words.startsWith("The rule stays active for 1 day after you accept, until about "))
        val none = retireTiming(allow = false, terms = terms.copy(delayMs = 0uL), now = now)
        assertTrue(none, none.startsWith("The rule ends once synced with the relay."))
        val approved = retireTiming(allow = false, terms = terms.copy(needsApproval = true), now = now)
        assertTrue(approved, approved.contains("approval"))
        val buyout = retireTiming(
            allow = false,
            terms = terms.copy(orEvent = RetireEventView("app.pay/buyout", "c_1234567890", "Billing")),
            now = now,
        )
        assertTrue(buyout, buyout.contains("app.pay/buyout from Billing"))
        assertEquals(
            "app.pay/buyout from client c_123456…",
            retireEventWords(RetireEventView("app.pay/buyout", "c_1234567890", null)),
        )
        assertEquals(
            "The allow rule ends once synced with the relay.",
            retireTiming(allow = true, terms = terms, now = now),
        )
    }

    private fun rule(allow: Boolean) = ProposedRule(
        id = "r_abcdefghijklmnopqrstuvwxyz",
        name = "Evening block",
        allow = allow,
        draft = RuleDraft(
            name = "Evening block",
            allow = allow,
            apps = listOf("com.google.android.youtube"),
            categories = emptyList(),
            sites = emptyList(),
            everythingExcept = false,
            limit = null,
            limitHereOnly = false,
            schedules = emptyList(),
            until = null,
            action = DraftAction.Block(close = false),
            retireDelayMs = day.toULong(),
            keepUntil = null,
            dayStarts = DAY_STARTS.toUShort(),
            exit = null,
        ),
        custom = false,
        json = "{}",
        retire = RetireTermsView(delayMs = day.toULong(), notBefore = null, needsApproval = false),
        retiringAt = null,
    )

    private fun proposal(add: ProposedRule? = null, retire: ProposedRule? = null) = ProposalView(
        eventId = "01JEF3K8Q2ZZZZZZZZZZZZZZZZ",
        senderId = "c_x",
        senderName = "Coach",
        senderKind = "agent",
        time = now,
        received = now,
        reason = "You asked for quieter evenings",
        add = add,
        retireId = retire?.id,
        retireRule = retire,
    )

    @Test
    fun proposals_say_what_they_ask_for_and_who_asks() {
        assertEquals("Add block rule", proposalKind(proposal(add = rule(false))))
        assertEquals("Add allow rule", proposalKind(proposal(add = rule(true))))
        assertEquals("Remove rule", proposalKind(proposal(retire = rule(false))))
        assertEquals("Add block rule and remove rule", proposalKind(proposal(add = rule(false), retire = rule(false))))
        assertEquals("Coach (agent)", proposalSender(proposal()))
        assertEquals("Unnamed client", proposalSender(proposal().copy(senderName = null, senderKind = null)))
    }

    @Test
    fun a_removal_already_asked_for_says_when_it_ends() {
        val said = acceptWords(proposal(retire = rule(false).copy(retiringAt = now + 3_600_000L)), RuleWords { it }, now)
        assertTrue(said, said.contains("already scheduled"))
    }

    @Test
    fun accepting_a_removal_says_it_still_waits() {
        val words = RuleWords { it }
        val said = acceptWords(proposal(retire = rule(false)), words, now)
        assertTrue(said, said.startsWith("Starts removal of “Evening block”. The rule stays active for 1 day"))
    }
}
