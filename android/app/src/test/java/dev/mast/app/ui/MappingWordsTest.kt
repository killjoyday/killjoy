package dev.mast.app.ui

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.mast_ffi.CategoryView
import uniffi.mast_ffi.LabelView
import uniffi.mast_ffi.MappingEffectView
import uniffi.mast_ffi.MemberView
import uniffi.mast_ffi.NamedRuleView
import uniffi.mast_ffi.ProposedMapping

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
        assertEquals("Add to a category", words.kind(toGames))
        assertEquals("Put the app Chess.com under Games.", words.sentence(toGames))
        val out = ProposedMapping(add = false, member = MemberView.Section("youtube", "shorts"), label = LabelView.Category("games/launchers"))
        assertEquals("Take YouTube Shorts out of Launchers and stores (Games).", words.sentence(out))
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
                "It now counts as Social.",
                "It would come under “No games” as soon as you accept.",
                "It would stop counting towards “an unnamed block” 1 day after you accept, that block's removal delay.",
            ),
            words.effect(toGames, effect),
        )
        val none = MappingEffectView(service = null, category = null, bringsUnder = emptyList(), takesOutOf = emptyList())
        assertEquals(
            listOf(
                "It is in no category now.",
                "None of your blocks would change for the app Chess.com: none of them covers Games without already covering it.",
            ),
            words.effect(toGames, none),
        )
    }
}
