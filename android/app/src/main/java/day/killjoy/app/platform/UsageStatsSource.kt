package day.killjoy.app.platform

import android.app.usage.UsageEvents
import android.app.usage.UsageStatsManager
import android.content.Context
import uniffi.killjoy_ffi.Observation
import uniffi.killjoy_ffi.ObservationKind

/** Android's own record of foreground use. Needs usage access. */
class UsageStatsSource(context: Context) {
    private val manager = context.getSystemService(UsageStatsManager::class.java)

    /** Apps that came to the foreground in [from, to), oldest first. */
    fun foregroundChanges(from: Long, to: Long): List<Pair<String, Long>> =
        events(from, to)
            .filter { it.eventType == UsageEvents.Event.ACTIVITY_RESUMED }
            .map { it.packageName to it.timeStamp }

    /**
     * What Android recorded in [from, to), as the core's importer wants it:
     * each app coming to the front ([home] counts as nothing in front), and
     * the screen going off and on.
     */
    fun observations(from: Long, to: Long, home: Set<String>): List<Observation> =
        events(from, to).mapNotNull { event ->
            val kind = when (event.eventType) {
                UsageEvents.Event.ACTIVITY_RESUMED ->
                    ObservationKind.Foreground(event.packageName.takeUnless { it in home })
                UsageEvents.Event.SCREEN_NON_INTERACTIVE -> ObservationKind.Locked
                UsageEvents.Event.SCREEN_INTERACTIVE -> ObservationKind.Unlocked
                else -> return@mapNotNull null
            }
            Observation(event.timeStamp, kind)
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
