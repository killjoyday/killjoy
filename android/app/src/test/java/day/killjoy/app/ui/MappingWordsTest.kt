package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.killjoy_ffi.CategoryView
import uniffi.killjoy_ffi.LabelView
import uniffi.killjoy_ffi.MappingEffectView
import uniffi.killjoy_ffi.MemberView
import uniffi.killjoy_ffi.NamedRuleView
import uniffi.killjoy_ffi.ProposedMapping

class MappingWordsTest {
    private val catalogue = Catalogue(
        listOf(
            CategoryView("games", "Games", "Games themselves."),
            CategoryView("games/launchers", "Launchers and stores", "Game stores."),
            CategoryView("social", "Social", "Feeds."),
        ),
    ) { if (it == "youtube") "YouTube" else null }
    private val words = MappingWords(catalogue) { if (it == "com.chess") "Chess.com" else it }
    private val toGames = ProposedMapping(add = true, member = MemberView.App("com.chess"), label = LabelView.Category("games"))

    @Test
    fun aMappingReadsAsTheChangeItMakes() {
        assertEquals("Add to category", words.kind(toGames))
        assertEquals("Add the app Chess.com to Games.", words.sentence(toGames))
        val out = ProposedMapping(add = false, member = MemberView.Section("youtube", "shorts"), label = LabelView.Category("games/launchers"))
        assertEquals("Remove YouTube Shorts from Launchers and stores (Games).", words.sentence(out))
    }

    @Test
    fun itsEffectNamesTheBlocksAndWhen() {
        val effect = MappingEffectView(
            service = null,
            category = "social",
            bringsUnder = listOf(NamedRuleView("r_a", "No games", 0uL)),
            takesOutOf = listOf(NamedRuleView("r_b", "", 86_400_000uL)),
        )
        assertEquals(
            listOf(
                "Currently in Social.",
                "Will be covered by “No games” immediately.",
                "Will leave “an unnamed block” after 1 day (the rule's removal delay).",
            ),
            words.effect(toGames, effect),
        )
        val none = MappingEffectView(service = null, category = null, bringsUnder = emptyList(), takesOutOf = emptyList())
        assertEquals(
            listOf(
                "Currently uncategorized.",
                "No existing blocks are affected for the app Chess.com.",
            ),
            words.effect(toGames, none),
        )
    }
}
