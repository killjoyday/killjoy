package day.killjoy.app.ui

import uniffi.killjoy_ffi.GrantChoice
import uniffi.killjoy_ffi.RetireEventView
import uniffi.killjoy_ffi.RetireTermsView

// What the person chooses when admitting an app or agent. The presets match
// the desktop dashboard's (web/src/lib/grants.ts). What a choice allows is
// read out by the core (`describeGrant`), never here.

private const val HOUR_MS = 3_600_000L
private const val DAY_MS = 24 * HOUR_MS

/** When an app's or agent's access ends, counted from when it is admitted. */
enum class Expiry(val label: String, val ms: Long?) {
    Never("Never", null),
    Day("1 day", DAY_MS),
    Week("7 days", 7 * DAY_MS),
    Month("30 days", 30 * DAY_MS),
    Quarter("90 days", 90 * DAY_MS),
}

/** The longest removal delay an app's or agent's blocks may carry. `ms == null` is any delay. */
enum class BlockCap(val label: String, val ms: Long?) {
    None("No delay", 0L),
    Hour("1 hour", HOUR_MS),
    Day("1 day", DAY_MS),
    Week("7 days", 7 * DAY_MS),
    Any("Any delay", null),
}

/** The kinds of data a client may be allowed to read, in the core's order. */
val dataKinds = listOf("summary", "rules", "detail", "state", "ext")

data class GrantDraft(
    val read: Set<String> = emptySet(),
    val addBlock: Boolean = false,
    val blockCap: BlockCap = BlockCap.Day,
    val addAllow: Boolean = false,
    val retire: Boolean = false,
    val expiry: Expiry = Expiry.Never,
) {
    /** What to send to the core, with the expiry counted from [now]. */
    fun choice(now: Long) = GrantChoice(
        read = dataKinds.filter { it in read },
        addBlock = addBlock,
        blockMaxRetireMs = if (addBlock) blockCap.ms?.toULong() else null,
        addAllow = addAllow,
        retire = retire,
        expiresAt = expiry.ms?.let { now + it },
    )
}

data class GrantPreset(val label: String, val draft: GrantDraft)

object Grants {
    val appPresets = listOf(
        GrantPreset("Send events only", GrantDraft()),
        GrantPreset("Read daily totals and send events", GrantDraft(read = setOf("summary"))),
    )

    private val coach = GrantDraft(read = setOf("summary", "rules"), addBlock = true, blockCap = BlockCap.Day, expiry = Expiry.Month)

    val agentPresets = listOf(
        GrantPreset("Read and propose only", GrantDraft(read = setOf("summary", "rules"))),
        GrantPreset("Coach: blocks that can be removed within a day", coach),
        GrantPreset("Detailed coach", coach.copy(read = setOf("summary", "rules", "detail"))),
    )

    fun presetsFor(kind: String): List<GrantPreset> = if (kind == "agent") agentPresets else appPresets

    /** The preset a draft matches, or null once it has been changed by hand. */
    fun matching(kind: String, draft: GrantDraft): GrantPreset? = presetsFor(kind).firstOrNull { preset ->
        val p = preset.draft
        p.read == draft.read && p.addBlock == draft.addBlock && p.addAllow == draft.addAllow &&
            p.retire == draft.retire && p.expiry == draft.expiry &&
            (!draft.addBlock || p.blockCap == draft.blockCap)
    }

    /** The sentence about when access ends, to follow the core's description. */
    fun expiryWords(expiresAt: Long?, now: Long): String = when {
        expiresAt == null -> "Does not expire."
        expiresAt <= now -> "Expired ${dayAndDate(expiresAt, now).replaceFirstChar(Char::lowercase)}."
        expiresAt - now < 6 * DAY_MS -> "Expires ${atTime(expiresAt, now)} (in ${timeLeft(expiresAt - now)})."
        else -> "Expires ${longDate(dateOf(expiresAt))} (in ${timeLeft(expiresAt - now)})."
    }

    /** "app" → "App"; an unknown kind reads as a client. */
    fun kindName(kind: String?): String = when (kind) {
        "device" -> "Device"
        "app" -> "App"
        "agent" -> "Agent"
        else -> "Client"
    }
}

/** Plain-language summary of an alternative retirement event (`retire.or_event`). */
fun retireEventWords(event: RetireEventView): String {
    val sender = event.fromName?.takeIf { it.isNotBlank() } ?: "client ${event.fromId.take(8)}…"
    return "${event.kind} from $sender"
}

/**
 * What happens once a removal is asked for, from the rule's own terms. The
 * removal still waits out the rule's delay, counted from when the relay
 * receives it.
 */
fun retireTiming(allow: Boolean, terms: RetireTermsView, now: Long, retiringAt: Long? = null): String {
    if (retiringAt != null) {
        return "Removal is already scheduled for about ${dayAndClock(retiringAt, now)}. Accepting won't make it faster."
    }
    if (allow) return "The allow rule ends once synced with the relay."
    val notBefore = terms.notBefore
    val delay = terms.delayMs.toLong()
    val parts = mutableListOf<String>()
    if (delay == 0L && (notBefore == null || notBefore <= now)) {
        parts += "The rule ends once synced with the relay."
    } else {
        val at = maxOf(now + delay, notBefore ?: 0L)
        parts += if (delay > 0L) {
            "The rule stays active for ${spoken(delay)} after you accept, until about ${dayAndClock(at, now)}."
        } else {
            "The rule stays active until ${dayAndClock(at, now)}."
        }
    }
    if (terms.needsApproval) parts += "Also requires approval as configured by the rule."
    terms.orEvent?.let { parts += "Can also be ended immediately by ${retireEventWords(it)}." }
    parts += "You can cancel removal from the rule's page before then."
    return parts.joinToString(" ")
}
