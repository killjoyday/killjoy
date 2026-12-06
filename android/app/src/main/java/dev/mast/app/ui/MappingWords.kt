package dev.mast.app.ui

import uniffi.mast_ffi.LabelView
import uniffi.mast_ffi.MappingEffectView
import uniffi.mast_ffi.MemberView
import uniffi.mast_ffi.ProposedMapping

/**
 * A proposed mapping ("this app is a game") in plain words, as the
 * dashboard's inbox says it (`web/src/lib/proposals.ts`): the change, what
 * the thing counts as now, and which of this person's blocks it would come
 * under or leave, and when. [label] names an app from its package.
 */
class MappingWords(given: Catalogue? = null, private val label: (String) -> String) {
    // Read only when a mapping is put into words, so building this costs nothing.
    private val catalogue by lazy { given ?: Catalogue.builtin }

    /** "the app Chess.com", "chess.example.org", "YouTube", "YouTube Shorts". */
    fun member(member: MemberView): String = when (member) {
        is MemberView.App -> "the app ${label(member.app)}"
        is MemberView.Domain -> member.domain
        is MemberView.Service -> catalogue.service(member.service)
        is MemberView.Section -> "${catalogue.service(member.service)} ${Catalogue.humanize(member.section)}"
    }

    /** "Games", "Messaging (Social)", or a service's name. */
    fun label(label: LabelView): String = when (label) {
        is LabelView.Category -> catalogue.name(label.path)
        is LabelView.Service -> catalogue.service(label.service)
    }

    /** A heading for the change: "Add to a category". */
    fun kind(mapping: ProposedMapping): String {
        val what = if (mapping.label is LabelView.Category) "category" else "service"
        return if (mapping.add) "Add to a $what" else "Take out of a $what"
    }

    /** "Put the app Chess.com under Games." */
    fun sentence(mapping: ProposedMapping): String =
        if (mapping.add) "Put ${member(mapping.member)} under ${label(mapping.label)}." else "Take ${member(mapping.member)} out of ${label(mapping.label)}."

    private fun named(name: String) = "“${name.ifBlank { "an unnamed block" }}”"

    /** What accepting would do now, a line each. */
    fun effect(mapping: ProposedMapping, effect: MappingEffectView?): List<String> {
        val lines = mutableListOf<String>()
        val member = member(mapping.member)
        if (mapping.member is MemberView.App || mapping.member is MemberView.Domain) {
            val now = listOfNotNull(effect?.category?.let(catalogue::name), effect?.service?.let(catalogue::service))
            lines += if (now.isNotEmpty()) "It now counts as ${joined(now)}." else "It is in no category now."
        }
        if (effect == null) return lines
        if (effect.bringsUnder.isNotEmpty()) {
            lines += "It would come under ${joined(effect.bringsUnder.map { named(it.name) }, limit = 4)} as soon as you accept."
        }
        for (rule in effect.takesOutOf) {
            lines += if (rule.delayMs > 0uL) {
                "It would stop counting towards ${named(rule.name)} ${spoken(rule.delayMs.toLong())} after you accept, that block's removal delay."
            } else {
                "It would stop counting towards ${named(rule.name)} as soon as you accept."
            }
        }
        if (effect.bringsUnder.isEmpty() && effect.takesOutOf.isEmpty()) {
            lines += if (mapping.add) {
                "None of your blocks would change for $member: none of them covers ${label(mapping.label)} without already covering it."
            } else {
                "None of your blocks would change for $member."
            }
        }
        return lines
    }

    /** Said before confirming. */
    fun beforeAccepting(mapping: ProposedMapping): String =
        "${sentence(mapping)} This changes it for everyone on the account, as a change you made here."

    /** Said once accepted. */
    fun accepted(mapping: ProposedMapping): String = if (mapping.add) {
        "Put ${member(mapping.member)} under ${label(mapping.label)}. Blocks that now cover it apply at once."
    } else {
        "Took ${member(mapping.member)} out of ${label(mapping.label)}. It leaves each block once that block's removal delay has passed."
    }
}
