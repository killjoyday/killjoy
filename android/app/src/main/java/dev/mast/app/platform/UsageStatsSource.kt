package dev.mast.app.platform

import android.app.usage.UsageEvents
import android.app.usage.UsageStatsManager
import android.content.Context

/** Android's own record of foreground use. Needs usage access. */
class UsageStatsSource(context: Context) {
    private val manager = context.getSystemService(UsageStatsManager::class.java)

    /** Apps that came to the foreground in [from, to), oldest first. */
    fun foregroundChanges(from: Long, to: Long): List<Pair<String, Long>> =
        events(from, to)
            .filter { it.eventType == UsageEvents.Event.ACTIVITY_RESUMED }
            .map { it.packageName to it.timeStamp }

    /**
     * Foreground time per app in [from, to), as a cross-check on Mast's own
     * count. One app is in front at a time, so each app's time runs from its
     * resume to the next app's resume or the screen going off.
     */
    fun foregroundTotals(from: Long, to: Long): Map<String, Long> {
        val totals = mutableMapOf<String, Long>()
        var current: String? = null
        var since = from
        fun close(at: Long) {
            current?.let { totals[it] = (totals[it] ?: 0) + (at - since) }
            current = null
        }
        for (event in events(from, to)) {
            when (event.eventType) {
                UsageEvents.Event.ACTIVITY_RESUMED -> if (event.packageName != current) {
                    close(event.timeStamp)
                    current = event.packageName
                    since = event.timeStamp
                }
                UsageEvents.Event.SCREEN_NON_INTERACTIVE -> close(event.timeStamp)
            }
        }
        close(to)
        return totals
    }

    private fun events(from: Long, to: Long): List<UsageEvents.Event> {
        val events = manager.queryEvents(from, to) ?: return emptyList()
        return buildList {
            while (events.hasNextEvent()) {
                val event = UsageEvents.Event()
                events.getNextEvent(event)
                add(event)
            }
        }
    }
}
