package day.killjoy.app.ui

import java.time.Instant
import java.time.LocalDate
import java.time.LocalTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.TextStyle
import java.util.Locale
import uniffi.killjoy_ffi.CapPer
import uniffi.killjoy_ffi.CategoryView
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.DraftDevice
import uniffi.killjoy_ffi.DraftExit
import uniffi.killjoy_ffi.DraftFocus
import uniffi.killjoy_ffi.DraftNetwork
import uniffi.killjoy_ffi.DraftPlace
import uniffi.killjoy_ffi.ExitHow
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.Per
import uniffi.killjoy_ffi.PlaceZoneInput
import uniffi.killjoy_ffi.RelayWait
import uniffi.killjoy_ffi.RuleDraft
import uniffi.killjoy_ffi.RuleView
import uniffi.killjoy_ffi.catalogCategories
import uniffi.killjoy_ffi.serviceName

// How Killjoy writes times, durations and rules. Everything a person reads
// about a rule comes from here, so a rule reads the same on every screen.

private val shortTime: DateTimeFormatter = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)

private fun local(at: Long) = Instant.ofEpochMilli(at).atZone(ZoneId.systemDefault())

/** A time of day, as the phone's locale writes it. */
fun clock(at: Long): String = local(at).toLocalTime().format(shortTime)

/** The minute a Killjoy day begins: 04:00, the rule model's default, so a late night counts as the day before. */
const val DAY_STARTS = 240

fun minuteOfDay(minute: Int): String = LocalTime.of(minute / 60 % 24, minute % 60).format(shortTime)

/** A time with its day when that isn't today: "4:20 PM", "tomorrow at 6:30 AM", "Wed at 9:00 AM". */
fun dayAndClock(at: Long, now: Long): String {
    val date = local(at).toLocalDate()
    val today = local(now).toLocalDate()
    return when (date) {
        today -> clock(at)
        today.plusDays(1) -> "tomorrow at ${clock(at)}"
        else -> "${date.dayOfWeek.getDisplayName(TextStyle.SHORT, Locale.getDefault())} at ${clock(at)}"
    }
}

/** The same with its preposition, to follow a verb: "at 4:20 PM", "tomorrow at 6:30 AM". */
fun atTime(at: Long, now: Long): String =
    dayAndClock(at, now).let { if (dateOf(at) == dateOf(now)) "at $it" else it }

/** When something happened: "today 14:20", "yesterday 09:05", "3 December". */
fun dayAndDate(at: Long, now: Long): String {
    val date = local(at).toLocalDate()
    val today = local(now).toLocalDate()
    return when (date) {
        today -> "Today ${clock(at)}"
        today.minusDays(1) -> "Yesterday ${clock(at)}"
        else -> date.format(DateTimeFormatter.ofPattern("d MMMM", Locale.getDefault()))
    }
}

/** "Monday 7 December". */
fun longDate(date: LocalDate): String =
    date.format(DateTimeFormatter.ofPattern("EEEE d MMMM", Locale.getDefault()))

fun dateOf(at: Long): LocalDate = local(at).toLocalDate()

/** A day some way off: "1 January", with its year when that isn't this one. */
fun dayOfYear(at: Long, now: Long): String {
    val date = dateOf(at)
    val pattern = if (date.year == dateOf(now).year) "d MMMM" else "d MMMM yyyy"
    return date.format(DateTimeFormatter.ofPattern(pattern, Locale.getDefault()))
}

/** A measured length of time: "2 h 14 min", "48 min", "35 s". */
fun duration(seconds: Long): String {
    val hours = seconds / 3600
    val minutes = seconds % 3600 / 60
    return when {
        hours > 0 && minutes > 0 -> "$hours h $minutes min"
        hours > 0 -> "$hours h"
        minutes > 0 -> "$minutes min"
        else -> "$seconds s"
    }
}

/** A length of time someone chose, in words: "30 minutes", "1 hour", "7 days". */
fun spoken(ms: Long): String {
    val seconds = ms / 1000
    fun unit(count: Long, name: String) = if (count == 1L) "1 $name" else "$count ${name}s"
    return when {
        seconds < 60 -> unit(seconds, "second")
        seconds % 86_400 == 0L -> unit(seconds / 86_400, "day")
        seconds % 3600 == 0L -> unit(seconds / 3600, "hour")
        seconds < 3600 -> unit(seconds / 60, "minute")
        else -> "${unit(seconds / 3600, "hour")} ${unit(seconds % 3600 / 60, "minute")}"
    }
}

/** Time left, rounded for reading: "23 h 12 min", "4 min", "less than a minute". */
fun timeLeft(ms: Long): String = when {
    ms < 60_000 -> "less than a minute"
    ms >= 2 * 86_400_000L -> "${ms / 86_400_000} days"
    else -> duration(ms / 1000 / 60 * 60)
}

private val dayNames = listOf("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")

fun dayName(isoDay: Int): String = dayNames[isoDay - 1]

fun daysWords(days: ByteArray): String {
    val set = days.map { it.toInt() }.toSortedSet()
    return when {
        set.isEmpty() || set.size == 7 -> "every day"
        set == sortedSetOf(1, 2, 3, 4, 5) -> "on weekdays"
        set == sortedSetOf(6, 7) -> "at weekends"
        else -> "on " + joined(set.map(::dayName))
    }
}

fun joined(items: List<String>, limit: Int = 3, last: String = "and"): String = when {
    items.isEmpty() -> ""
    items.size == 1 -> items[0]
    items.size <= limit -> items.dropLast(1).joinToString(", ") + " $last " + items.last()
    else -> items.take(limit - 1).joinToString(", ") + " $last ${items.size - limit + 1} more"
}

/**
 * The catalogue's categories and service names, from the core's one
 * catalogue (`catalogCategories`, `serviceName` in killjoy-ffi), so the phone
 * names things as the dashboard does. Categories are paths: `social/messaging`
 * is under `social`, and a rule on `social` covers it.
 */
class Catalogue(val categories: List<CategoryView>, private val serviceNames: (String) -> String?) {
    private val byPath = categories.associateBy { it.path }

    /** The top of the tree, in the catalogue's order. */
    val top: List<CategoryView> = categories.filter { '/' !in it.path }

    /** The categories just under [path]. */
    fun under(path: String): List<CategoryView> = categories.filter { it.path.substringBeforeLast('/', "") == path }

    fun about(path: String): String? = byPath[path]?.about

    /** One part of a path by its own name: `Messaging` for `social/messaging`. */
    fun shortName(path: String): String = byPath[path]?.name ?: humanize(path.substringAfterLast('/'))

    /** A category's name, with what it is under: "Games", "Messaging (Social)". */
    fun name(path: String): String {
        val parts = path.split('/')
        if (parts.size == 1) return shortName(path)
        val parents = (1 until parts.size).map { shortName(parts.take(it).joinToString("/")) }
        return "${shortName(path)} (${parents.joinToString(" / ")})"
    }

    /** A service's name: "YouTube" for `youtube`. */
    fun service(id: String): String = serviceNames(id) ?: humanize(id)

    companion object {
        val builtin: Catalogue by lazy { Catalogue(catalogCategories(), ::serviceName) }

        /** `hacker_news` → "Hacker news", for a name the catalogue doesn't have. */
        fun humanize(id: String): String = id.replace(Regex("[_-]+"), " ").trim().replaceFirstChar(Char::uppercase)
    }
}

fun categoryName(category: String): String = Catalogue.builtin.name(category)

/** Formats a geofence radius cleanly: "150 m", "1 km", "1.5 km". */
fun formatRadius(meters: Double): String = when {
    meters < 1000.0 -> "${meters.toInt()} m"
    meters % 1000.0 < 50.0 -> "${(meters / 1000.0).toInt()} km"
    else -> String.format(Locale.US, "%.1f km", meters / 1000.0)
}

/** Plain-language platform label for `Condition::Device(Platform)`. */
fun platformLabel(platform: String): String = when (platform.lowercase(Locale.US)) {
    "android" -> "Android"
    "linux" -> "Linux"
    "windows" -> "Windows"
    "macos" -> "macOS"
    "ios" -> "iOS"
    else -> platform.replaceFirstChar(Char::uppercase)
}

/** One-line description of a place zone for confirmations and proposals. */
fun placeZoneSummary(zone: PlaceZoneInput): String = when (zone) {
    is PlaceZoneInput.Circle -> "${formatRadius(zone.radiusM)} radius around ${String.format(Locale.US, "%.4f, %.4f", zone.lat, zone.lon)}"
    is PlaceZoneInput.Wifi -> "Wi-Fi network “${zone.ssid}”"
}

/** Reads rules out in words. [label] gives an app's name from its package. */
class RuleWords(
    private val category: (String) -> String = ::categoryName,
    private val deviceName: (String) -> String? = { null },
    private val thisDeviceId: String? = null,
    private val label: (String) -> String,
) {
    private fun covered(draft: RuleDraft): List<String> =
        draft.apps.map(label) + draft.sites + draft.categories.map(category)

    /**
     * The apps by name, the sites by address, then the categories as one
     * item: "YouTube, reddit.com and anything in Social or Video".
     */
    private fun items(apps: List<String>, categories: List<String>, sites: List<String> = emptyList()): List<String> =
        apps.map(label) + sites + listOfNotNull(
            categories.takeIf { it.isNotEmpty() }?.let { "anything in ${joined(it.map(category), limit = 4, last = "or")}" },
        )

    private fun items(draft: RuleDraft) = items(draft.apps, draft.categories, draft.sites)

    /**
     * The text with a capital to open a sentence or a title, unless it
     * opens with one of the rule's sites: an address stays as it is typed.
     */
    private fun String.opening(draft: RuleDraft): String =
        if (draft.sites.any { startsWith(it) }) this else replaceFirstChar(Char::uppercase)

    private fun plural(draft: RuleDraft) =
        !draft.everythingExcept && items(draft).size > 1

    /** What the rule covers: "YouTube and TikTok", "reddit.com", "anything in Social", "everything except Phone". */
    fun target(draft: RuleDraft): String {
        val items = items(draft)
        return when {
            !draft.everythingExcept -> joined(items).ifEmpty { "nothing yet" }
            items.isEmpty() -> "everything"
            else -> "everything except ${joined(items)}"
        }
    }

    /**
     * A rule's name as lists and its page show it. The block that stands for
     * another device's missing rules is named for that device.
     */
    fun title(rule: RuleView, now: Long = System.currentTimeMillis()): String =
        rule.missingFrom?.let(ReleaseWords::title) ?: title(rule.draft, now)

    /** The whole of a rule as one or two sentences; see [title]. */
    fun sentence(rule: RuleView, now: Long = System.currentTimeMillis()): String =
        if (rule.missingFrom != null) ReleaseWords.SENTENCE else sentence(rule.draft, now)

    /** A short name for the rule, used when it wasn't given one. */
    fun title(draft: RuleDraft, now: Long = System.currentTimeMillis()): String {
        if (draft.name.isNotBlank()) return draft.name
        val items = covered(draft)
        val what = when {
            draft.everythingExcept -> "Everything"
            items.isEmpty() -> "New rule"
            items.size == 1 -> items[0].opening(draft)
            else -> "${items[0].opening(draft)} + ${items.size - 1}"
        }
        val lock = draft.action is DraftAction.LockOut
        if (!lock && !draft.everythingExcept && items.isEmpty()) return "New rule"
        return when {
            draft.allow -> joined(items, 2).opening(draft)
            lock && draft.schedules.isNotEmpty() -> "Scheduled lock"
            lock -> "Phone lock"
            draft.until != null -> "$what for now"
            draft.limit is Limit.Opens -> "$what opens"
            draft.limit != null -> "$what limit"
            draft.schedules.isNotEmpty() -> "$what hours"
            draft.onlyPlace != null -> {
                val place = draft.onlyPlace!!
                if (place.away) "$what away from ${place.name}" else "$what at ${place.name}"
            }
            draft.onlyNetwork != null -> {
                val net = draft.onlyNetwork!!
                if (net.away) "$what off ${net.ssid}" else "$what on ${net.ssid}"
            }
            draft.onlyFocus == DraftFocus.DND -> "$what during Do Not Disturb"
            draft.action is DraftAction.Wait -> "$what pause"
            draft.action is DraftAction.Intent -> "$what check"
            draft.action is DraftAction.Inform -> "$what notice"
            else -> "$what blocked"
        }
    }

    private fun per(per: Per) = when (per) {
        Per.Day -> "a day"
        Per.Week -> "a week"
        Per.Hour -> "an hour"
        is Per.Rolling -> "in any ${spoken(per.minutes.toLong() * 60_000)}"
        Per.Sitting -> "in one sitting"
    }

    private fun limit(limit: Limit, hereOnly: Boolean): String {
        fun counted(count: UInt, one: String, many: String) = "$count ${if (count == 1u) one else many}"
        val (amount, per) = when (limit) {
            is Limit.Time -> spoken(limit.minutes.toLong() * 60_000) to limit.per
            is Limit.Opens -> counted(limit.count, "open", "opens") to limit.per
            is Limit.Unlocks -> counted(limit.count, "pickup", "pickups") to limit.per
        }
        // Pickups are this phone's already; rolling and sitting limits never add up devices.
        val here = hereOnly && limit !is Limit.Unlocks && (per == Per.Day || per == Per.Week || per == Per.Hour)
        return "after $amount ${per(per)}${if (here) " on this phone" else ""}"
    }

    fun deviceWords(device: DraftDevice): String = when (device) {
        is DraftDevice.Client -> if (thisDeviceId != null && device.clientId == thisDeviceId) {
            "on this phone"
        } else {
            "on ${deviceName(device.clientId) ?: "a specific device"}"
        }
        is DraftDevice.Platform -> "on ${platformLabel(device.platform)} devices"
    }

    fun placeWords(place: DraftPlace): String =
        if (place.away) "while away from ${place.name}" else "while at ${place.name}"

    fun networkWords(net: DraftNetwork): String =
        if (net.away) "when not on ${net.ssid} Wi-Fi" else "on ${net.ssid} Wi-Fi"

    fun focusWords(focus: DraftFocus): String = when (focus) {
        DraftFocus.DND -> "while Do Not Disturb is on"
        DraftFocus.OFF -> "while Do Not Disturb is off"
    }

    /** When the rule is in force, as the start of a sentence, or null for always. */
    private fun condition(draft: RuleDraft, now: Long): String? {
        val hours = draft.schedules.map {
            if (it.start == it.end) daysWords(it.days)
            else "from ${minuteOfDay(it.start.toInt())} to ${minuteOfDay(it.end.toInt())} ${daysWords(it.days)}"
        }
        val parts = listOfNotNull(
            hours.takeIf { it.isNotEmpty() }?.joinToString(" and "),
            draft.limit?.let { limit(it, draft.limitHereOnly) },
            draft.until?.let { "until ${dayAndClock(it, now)}" },
            draft.onlyPlace?.let(::placeWords),
            draft.onlyNetwork?.let(::networkWords),
            draft.onlyFocus?.let(::focusWords),
            draft.onlyDevice?.let(::deviceWords),
        )
        return parts.takeIf { it.isNotEmpty() }?.joinToString(", ")
    }

    private fun times(count: UInt) = if (count == 1u) "once" else "$count times"

    private fun capPer(per: CapPer) = when (per) {
        CapPer.DAY -> "a day"
        CapPer.WEEK -> "a week"
    }

    /** The way through a rule allows, as a sentence. */
    fun exit(exit: DraftExit, many: Boolean = false): String {
        val them = if (many) "them" else "it"
        val opens = spoken(exit.opensMinutes.toLong() * 60_000)
        val capped = exit.cap?.let { ", up to ${times(it.count)} ${capPer(it.per)}" }.orEmpty()
        return when (val how = exit.how) {
            is ExitHow.Ask -> {
                val cap = exit.cap
                when {
                    how.waitMinutes > 0u ->
                        "Requesting access opens $them for $opens after a ${spoken(how.waitMinutes.toLong() * 60_000)} wait$capped."
                    cap == null -> "Requesting access opens $them for $opens."
                    cap.count == 1u -> "1 pass ${capPer(cap.per)} opens $them for $opens."
                    else -> "${cap.count} passes ${capPer(cap.per)} open $them for $opens each."
                }
            }
            is ExitHow.Tag -> "Scanning your NFC tag opens $them for $opens$capped."
            is ExitHow.Earn -> {
                val by = joined(items(how.apps, how.categories), last = "or").ifEmpty { "selected apps" }
                "${spoken(how.minutes.toLong() * 60_000).replaceFirstChar(Char::uppercase)} of $by earns $opens of $them, once a day."
            }
            is ExitHow.Approval -> {
                val cond = how.condition?.takeIf { it.isNotBlank() }?.let { " ($it)" }.orEmpty()
                "Approval opens $them for $opens$capped$cond."
            }
        }
    }

    /**
     * A way through that has been used and waits on the relay: the rule opens
     * only once the relay has taken what this phone recorded.
     */
    fun waitingForRelay(exit: DraftExit, wait: RelayWait): String {
        val opens = spoken(exit.opensMinutes.toLong() * 60_000)
        val reach = "once synced with the relay"
        val how = exit.how
        return when (how) {
            is ExitHow.Ask -> when {
                how.waitMinutes == 0u -> "Pass used. Opens for $opens $reach."
                wait == RelayWait.ASK ->
                    "Access requested. The ${spoken(how.waitMinutes.toLong() * 60_000)} wait starts $reach, then opens for $opens."
                else -> "Wait finished. Opens for $opens $reach."
            }
            is ExitHow.Tag -> "Tag scanned. Opens for $opens $reach."
            is ExitHow.Earn -> "Earned time requested. Opens for $opens $reach."
            is ExitHow.Approval -> "Unlock request recorded. Waiting to sync with the relay."
        }
    }

    /** The whole rule as one or two sentences. */
    fun sentence(draft: RuleDraft, now: Long = System.currentTimeMillis()): String {
        val what = target(draft)
        val many = plural(draft)
        if (!draft.everythingExcept && items(draft).isEmpty()) return "Nothing selected yet."
        if (draft.allow) {
            val cond = condition(draft.copy(limit = null, until = null), now)
            val suffix = cond?.let { ", $it" }.orEmpty()
            return "${what.opening(draft)} ${if (many) "are" else "is"} always allowed$suffix."
        }
        val condition = condition(draft, now)
        val action = draft.action
        val clause = when (action) {
            is DraftAction.Block -> "$what ${if (many) "are" else "is"} blocked"
            is DraftAction.Wait -> "$what ${if (many) "require" else "requires"} a ${spoken(action.seconds.toLong() * 1000)} pause first"
            is DraftAction.Intent -> "$what ${if (many) "ask" else "asks"} for a reason before opening"
            is DraftAction.Inform -> "Killjoy notifies you without blocking $what"
            is DraftAction.LockOut -> "this phone is locked"
            is DraftAction.Other -> "$what: ${action.name.replace('_', ' ')}"
        }
        val main = when {
            condition != null -> "$condition, $clause."
            action is DraftAction.Block -> "$what ${if (many) "are" else "is"} always blocked."
            action is DraftAction.Wait -> "pause ${spoken(action.seconds.toLong() * 1000)} before opening $what."
            action is DraftAction.Intent -> "ask for a reason before opening $what."
            action is DraftAction.Inform -> "notify when opening $what."
            else -> "$clause."
        }.opening(draft)
        val open = (action as? DraftAction.LockOut)?.allow.orEmpty().map(label)
        return listOfNotNull(
            main,
            open.takeIf { it.isNotEmpty() }?.let { "${joined(it)} ${if (it.size > 1) "stay" else "stays"} allowed." },
            draft.exit?.let { exit(it, many && action !is DraftAction.LockOut) },
        ).joinToString(" ")
    }

    /** What it takes to remove the rule. */
    fun removal(draft: RuleDraft, now: Long = System.currentTimeMillis()): String {
        val keep = draft.keepUntil?.let { "can't be removed before ${dayOfYear(it, now)}" }
        return when {
            draft.allow -> "Can be removed immediately."
            draft.until != null -> "Ends automatically and can't be removed early."
            draft.retireDelayMs == 0uL -> keep?.let { "${it.replaceFirstChar(Char::uppercase)}." } ?: "Can be removed immediately."
            else -> "${spoken(draft.retireDelayMs.toLong()).replaceFirstChar(Char::uppercase)} removal delay${keep?.let { "; $it" }.orEmpty()}."
        }
    }
}
