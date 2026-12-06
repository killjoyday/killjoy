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

    /** Foreground time per app in [from, to), as a cross-check on Mast's own count. */
    fun foregroundTotals(from: Long, to: Long): Map<String, Long> {
        val resumed = mutableMapOf<Pair<String, String>, Long>()
        val totals = mutableMapOf<String, Long>()
        fun add(app: String, ms: Long) {
            totals[app] = (totals[app] ?: 0) + ms
        }
        for (event in events(from, to)) {
            val key = event.packageName to (event.className ?: "")
            when (event.eventType) {
                UsageEvents.Event.ACTIVITY_RESUMED -> resumed[key] = event.timeStamp
                UsageEvents.Event.ACTIVITY_PAUSED, UsageEvents.Event.ACTIVITY_STOPPED ->
                    resumed.remove(key)?.let { add(event.packageName, event.timeStamp - it) }
            }
        }
        for ((key, since) in resumed) add(key.first, to - since)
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
