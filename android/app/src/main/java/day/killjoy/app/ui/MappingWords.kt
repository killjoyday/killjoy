package day.killjoy.app.ui

import uniffi.killjoy_ffi.LabelView
import uniffi.killjoy_ffi.MappingEffectView
import uniffi.killjoy_ffi.MemberView
import uniffi.killjoy_ffi.ProposedMapping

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

    /** A heading for the change: "Add to category". */
    fun kind(mapping: ProposedMapping): String {
        val what = if (mapping.label is LabelView.Category) "category" else "service"
        return if (mapping.add) "Add to $what" else "Remove from $what"
    }

    /** "Add the app Chess.com to Games." */
    fun sentence(mapping: ProposedMapping): String =
        if (mapping.add) "Add ${member(mapping.member)} to ${label(mapping.label)}." else "Remove ${member(mapping.member)} from ${label(mapping.label)}."

    private fun named(name: String) = "“${name.ifBlank { "an unnamed block" }}”"

    /** What accepting would do now, a line each. */
    fun effect(mapping: ProposedMapping, effect: MappingEffectView?): List<String> {
        val lines = mutableListOf<String>()
        val member = member(mapping.member)
        if (mapping.member is MemberView.App || mapping.member is MemberView.Domain) {
            val now = listOfNotNull(effect?.category?.let(catalogue::name), effect?.service?.let(catalogue::service))
            lines += if (now.isNotEmpty()) "Currently in ${joined(now)}." else "Currently uncategorized."
        }
        if (effect == null) return lines
        if (effect.bringsUnder.isNotEmpty()) {
            lines += "Will be covered by ${joined(effect.bringsUnder.map { named(it.name) }, limit = 4)} immediately."
        }
        for (rule in effect.takesOutOf) {
            lines += if (rule.delayMs > 0uL) {
                "Will leave ${named(rule.name)} after ${spoken(rule.delayMs.toLong())} (the rule's removal delay)."
            } else {
                "Will leave ${named(rule.name)} immediately."
            }
        }
        if (effect.bringsUnder.isEmpty() && effect.takesOutOf.isEmpty()) {
            lines += "No existing blocks are affected for $member."
        }
        return lines
    }

    /** Said before confirming. */
    fun beforeAccepting(mapping: ProposedMapping): String =
        "${sentence(mapping)} Applies to everyone on the account."

    /** Said once accepted. */
    fun accepted(mapping: ProposedMapping): String = if (mapping.add) {
        "Added ${member(mapping.member)} to ${label(mapping.label)}. Matching blocks apply immediately."
    } else {
        "Removed ${member(mapping.member)} from ${label(mapping.label)}. Matching blocks update after their removal delays."
    }
}
