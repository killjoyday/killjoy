package day.killjoy.app.ui

import uniffi.killjoy_ffi.RuleView

/**
 * Words for a rule one person makes about another. Such a rule counts only
 * once a device of the person it is about accepts it, an acceptance can't be
 * withdrawn, and only the person who made it can remove it
 * (`docs/protocol.md`, "Accepting a rule about you").
 */
object Acceptance {
    /** The rule's status while it waits: "Waiting for you to accept". */
    fun waiting(rule: RuleView, names: Names): String =
        if (rule.awaitingYou) "Awaiting your acceptance" else "Awaiting acceptance from ${names.of(rule.subjectId)}"

    /** Why it doesn't count yet, said on the rule's page. */
    fun explain(rule: RuleView, names: Names): String = if (rule.awaitingYou) {
        "${names.start(rule.ownerId)} created this rule for you. It won't apply until you accept it."
    } else {
        "Created for ${names.of(rule.subjectId)}. It won't apply until they accept it."
    }

    /** What accepting means, said before the person confirms. */
    fun ifAccepted(rule: RuleView, names: Names): List<String> {
        val owner = names.of(rule.ownerId)
        val draft = rule.draft
        val delay = draft.retireDelayMs.toLong()
        val how = when {
            draft.allow -> ", and it ends immediately when they do"
            draft.until != null -> ". It also ends automatically at its scheduled time"
            delay > 0 -> ", after a ${spoken(delay)} delay"
            else -> ", and it ends immediately when they do"
        }
        return listOf(
            "Once accepted, this rule applies on all your devices.",
            "Acceptance can't be undone. Only $owner can remove it$how.",
        )
    }

    /** Who made the rule or whom it is about, when that isn't simply you: "From another person". */
    fun origin(rule: RuleView, names: Names): String? {
        val owner = rule.ownerId
        val subject = rule.subjectId
        return when {
            owner != null && owner == subject -> "${names.start(owner)}'s rule"
            owner != null && subject != null -> "From ${names.of(owner)} for ${names.of(subject)}"
            owner != null -> "From ${names.of(owner)}"
            subject != null -> "For ${names.of(subject)}"
            else -> null
        }
    }

    /** Whether this phone's person may remove the rule: only its owner can. */
    fun mine(rule: RuleView): Boolean = rule.ownerId == null
}
