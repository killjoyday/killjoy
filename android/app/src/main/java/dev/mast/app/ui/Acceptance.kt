package dev.mast.app.ui

import uniffi.mast_ffi.RuleView

/**
 * Words for a rule one person makes about another. Such a rule counts only
 * once a device of the person it is about accepts it, an acceptance can't be
 * withdrawn, and only the person who made it can remove it
 * (`docs/protocol.md`, "Accepting a rule about you").
 */
object Acceptance {
    /** The rule's status while it waits: "Waiting for you to accept". */
    fun waiting(rule: RuleView, names: Names): String =
        if (rule.awaitingYou) "Waiting for you to accept" else "Waiting for ${names.of(rule.subjectId)} to accept"

    /** Why it doesn't count yet, said on the rule's page. */
    fun explain(rule: RuleView, names: Names): String = if (rule.awaitingYou) {
        "${names.start(rule.ownerId)} made this rule about you. It doesn't count until you accept it on one of your devices."
    } else {
        "This rule is about ${names.of(rule.subjectId)}. It doesn't count until they accept it on one of their devices."
    }

    /** What accepting means, said before the person confirms. */
    fun ifAccepted(rule: RuleView, names: Names): List<String> {
        val owner = names.of(rule.ownerId)
        val draft = rule.draft
        val delay = draft.retireDelayMs.toLong()
        val how = when {
            draft.allow -> ", and it stops at once when they do"
            draft.until != null -> ". It also ends by itself at the time it was set to"
            delay > 0 -> ", and it keeps holding for ${spoken(delay)} after they ask"
            else -> ", and it stops as soon as they ask"
        }
        return listOf(
            "Once you accept, it counts from then on, on all your devices, as if you had added it yourself.",
            "An acceptance can't be withdrawn. Only $owner can remove the rule$how.",
        )
    }

    /** Who made the rule or whom it is about, when that isn't simply you: "Made by another person". */
    fun origin(rule: RuleView, names: Names): String? {
        val owner = rule.ownerId
        val subject = rule.subjectId
        return when {
            owner != null && owner == subject -> "${names.start(owner)}'s own rule"
            owner != null && subject != null -> "Made by ${names.of(owner)} about ${names.of(subject)}"
            owner != null -> "Made by ${names.of(owner)}"
            subject != null -> "About ${names.of(subject)}"
            else -> null
        }
    }

    /** Whether this phone's person may remove the rule: only its owner can. */
    fun mine(rule: RuleView): Boolean = rule.ownerId == null
}
