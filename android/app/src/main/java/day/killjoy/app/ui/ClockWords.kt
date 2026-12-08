package day.killjoy.app.ui

import uniffi.killjoy_ffi.ClockStatusView

/**
 * How Killjoy's clock compares with this phone's, in plain words, as the
 * dashboard says it (`web/src/lib/clock.ts`). Killjoy never takes the phone's
 * clock as the truth, since anyone can set it, so this only describes the
 * difference and what keeps Killjoy's own clock right.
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
            kotlin.math.abs(ahead) < AGREE_MS -> "Matches phone clock"
            ahead > 0 -> "$gap behind phone clock"
            else -> "$gap ahead of phone clock"
        }
        val relay = clock.timeRelay
        val kept = when {
            hasAccount && clock.corrected -> "synced with account relay"
            !hasAccount && relay != null -> "synced with ${AccountWords.relayHost(relay)}"
            !hasAccount && clock.corrected -> "synced with Android network time"
            hasAccount -> "will sync when connected to the relay"
            else -> "not synced"
        }
        return "$compared; $kept."
    }

    /** Whether to say why Killjoy's clock is behind and what puts it right. */
    fun needsAdvice(clock: ClockStatusView): Boolean = !clock.corrected && clock.aheadMs >= ADVISE_MS

    /**
     * Behind by this much with nothing correcting it, Today says so as well
     * as Settings: by now a bedtime starts noticeably late, and the person
     * may not know why.
     */
    private const val WARN_MS = 5 * 60_000L

    /** Whether Today should say that Killjoy's clock is behind. */
    fun needsWarning(clock: ClockStatusView): Boolean = !clock.corrected && clock.aheadMs >= WARN_MS

    /** "Schedules and the daily reset come 12 minutes late." Whole minutes, since it grows no faster. */
    fun warning(clock: ClockStatusView): String =
        "Schedules and daily resets are running ${spoken(clock.aheadMs / 60_000 * 60_000)} late because Killjoy only counts time while this phone is on."

    /**
     * Whether the phone's own network time is what keeps Killjoy's clock right:
     * no account, no time relay, and the core has a reading of it.
     */
    fun keptByNetworkTime(clock: ClockStatusView, hasAccount: Boolean): Boolean =
        !hasAccount && clock.timeRelay == null && clock.corrected

    /** What reading the phone's network time involves, for someone wondering what is sent. */
    const val NETWORK_TIME =
        "Read locally from Android's network time—nothing is sent externally, and changing the phone's clock doesn't affect it."

    /**
     * Why the clock falls behind, and what to do about it. [networkTime] is
     * whether this phone has a network time Killjoy can read, which catches it
     * up by itself once the phone has been online.
     */
    fun advice(hasAccount: Boolean, networkTime: Boolean): String = when {
        hasAccount ->
            "Killjoy only counts time while this phone is on, so the clock falls behind after powering off until it reaches the relay. Until then, schedules and daily resets run late."
        networkTime ->
            "Killjoy only counts time while this phone is on, so the clock falls behind after powering off until Android updates network time online. Until then, schedules and daily resets run late."
        else ->
            "Killjoy only counts time while this phone is on, so the clock falls behind after powering off and schedules run late. Enable a time relay below or link an account to keep it accurate."
    }

    /** What keeping time with a relay sends, said before it is turned on. */
    const val WHAT_IT_SENDS =
        "Checks the relay on startup and every hour. Only the time request is sent—no rules, usage data, or device identifiers."

    /** Whether the relay has answered, for a phone that keeps time with one. */
    fun lastAnswer(clock: ClockStatusView, now: Long): String = clock.measuredAt?.let {
        "Last synced ${AccountWords.lastSeen(it, now).replaceFirstChar(Char::lowercase)}."
    } ?: "Not synced yet."
}
