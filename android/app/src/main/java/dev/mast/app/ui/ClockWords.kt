package dev.mast.app.ui

import uniffi.mast_ffi.ClockStatusView

/**
 * How Mast's clock compares with this phone's, in plain words, as the
 * dashboard says it (`web/src/lib/clock.ts`). Mast never takes the phone's
 * clock as the truth, since anyone can set it, so this only describes the
 * difference and what keeps Mast's own clock right.
 */
object ClockWords {
    /** Within this, the two clocks agree well enough to say so. */
    private const val AGREE_MS = 2_000L

    /** Behind by this much with nothing correcting it, the person is told why and what to do. */
    const val ADVISE_MS = 60_000L

    /** "3 hours 12 minutes behind this phone's clock; nothing corrects it." */
    fun compared(clock: ClockStatusView, hasAccount: Boolean): String {
        val ahead = clock.aheadMs
        val gap = spoken(kotlin.math.abs(ahead))
        val compared = when {
            kotlin.math.abs(ahead) < AGREE_MS -> "Agrees with this phone's clock"
            ahead > 0 -> "$gap behind this phone's clock"
            else -> "$gap ahead of this phone's clock"
        }
        val relay = clock.timeRelay
        val kept = when {
            hasAccount && clock.corrected -> "the account's relay keeps it right"
            !hasAccount && relay != null -> "kept right by asking ${AccountWords.relayHost(relay)} the time"
            !hasAccount && clock.corrected -> "kept right by the time this phone gets from the network"
            hasAccount -> "it catches up once this phone reaches the account's relay"
            else -> "nothing corrects it"
        }
        return "$compared; $kept."
    }

    /** Whether to say why Mast's clock is behind and what puts it right. */
    fun needsAdvice(clock: ClockStatusView): Boolean = !clock.corrected && clock.aheadMs >= ADVISE_MS

    /**
     * Behind by this much with nothing correcting it, Today says so as well
     * as Settings: by now a bedtime starts noticeably late, and the person
     * may not know why.
     */
    private const val WARN_MS = 5 * 60_000L

    /** Whether Today should say that Mast's clock is behind. */
    fun needsWarning(clock: ClockStatusView): Boolean = !clock.corrected && clock.aheadMs >= WARN_MS

    /** "Schedules and the daily reset come 12 minutes late." Whole minutes, since it grows no faster. */
    fun warning(clock: ClockStatusView): String =
        "Schedules and the daily reset come ${spoken(clock.aheadMs / 60_000 * 60_000)} late, because Mast counts only the time this phone is on."

    /**
     * Whether the phone's own network time is what keeps Mast's clock right:
     * no account, no time relay, and the core has a reading of it.
     */
    fun keptByNetworkTime(clock: ClockStatusView, hasAccount: Boolean): Boolean =
        !hasAccount && clock.timeRelay == null && clock.corrected

    /** What reading the phone's network time involves, for someone wondering what is sent. */
    const val NETWORK_TIME =
        "Android fetches the time for itself and Mast reads it from this phone, so nothing is sent. Setting this phone's clock doesn't change it."

    /**
     * Why the clock falls behind, and what to do about it. [networkTime] is
     * whether this phone has a network time Mast can read, which catches it
     * up by itself once the phone has been online.
     */
    fun advice(hasAccount: Boolean, networkTime: Boolean): String = when {
        hasAccount ->
            "Mast counts only the time this phone is on, so after it has been off its clock runs behind until it reaches the relay. Until then, schedules and the daily reset come late."
        networkTime ->
            "Mast counts only the time this phone is on, so after it has been off its clock runs behind until this phone has been online and Android has fetched the time. Until then, schedules and the daily reset come late."
        else ->
            "Mast counts only the time this phone is on, so after it has been off its clock runs behind, and schedules and the daily reset come late. To keep it right, keep time with a relay below, or link an account."
    }

    /** What keeping time with a relay sends, said before it is turned on. */
    const val WHAT_IT_SENDS =
        "This phone then asks the relay for the time, at start and every hour. The request comes from this phone's internet address and carries nothing else: no rules, no usage, nothing that says which phone it is."

    /** Whether the relay has answered, for a phone that keeps time with one. */
    fun lastAnswer(clock: ClockStatusView, now: Long): String = clock.measuredAt?.let {
        "Last answered ${AccountWords.lastSeen(it, now).replaceFirstChar(Char::lowercase)}."
    } ?: "No answer yet."
}
