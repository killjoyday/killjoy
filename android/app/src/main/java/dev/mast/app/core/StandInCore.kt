package dev.mast.app.core

import java.time.Instant
import java.time.LocalTime
import java.time.ZoneId

/**
 * STAND-IN: delete this once the Rust device node is wired in through
 * mast-ffi. It implements [Core] in memory, with just enough behaviour to
 * exercise the platform code: blocked apps, one "lock now" with an allowlist,
 * and one daily limit for one app. It is not rule evaluation; that belongs to
 * the Rust core. Everything it holds is lost when the process dies.
 *
 * Rules are still built as real `core/rule` data and checked by the Rust
 * core before they are accepted, so the rules screen already speaks the
 * core's language.
 */
class StandInCore(private val platform: Platform, private val log: (String) -> Unit = {}) : Core {
    /** A rule the stand-in accepted, with the core's normal form of it. */
    data class AcceptedRule(val summary: String, val json: String)

    private data class LockNow(val until: Long, val allow: Set<String>)
    private data class DailyLimit(val app: String, val limitMs: Long)

    private val owner = RuleJson.newPersonId()
    private val blocked = mutableSetOf<String>()
    private var lock: LockNow? = null
    private var limit: DailyLimit? = null
    private val accepted = mutableListOf<AcceptedRule>()

    private var dayStart = 0L
    private val usage = mutableMapOf<String, Long>()
    private val notifications = mutableMapOf<String, Int>()
    private var current: String? = null
    private var currentSince = 0L
    /** The app in front when the screen went off, resumed on unlock. */
    private var paused: String? = null

    // Rules screen. These are the stand-in's own entry points, not part of [Core].

    @Synchronized
    fun rules(): List<AcceptedRule> = accepted.toList()

    @Synchronized
    fun blockApp(app: String, label: String): Result<Unit> =
        accept(RuleJson.block(app, owner).toString(), "Block $label") { blocked += app }

    @Synchronized
    fun lockNow(minutes: Int, allow: Set<String>, now: Long): Result<Unit> {
        val until = now + minutes * 60_000L
        return accept(RuleJson.lockNow(now, until, allow, owner).toString(), "Lock for $minutes min") {
            lock = LockNow(until, allow)
            platform.applyDeviceState(DeviceState.LockedOut(LOCK_NAME, allow, until, screenOff = true))
        }
    }

    @Synchronized
    fun setDailyLimit(app: String, label: String, minutes: Int): Result<Unit> =
        accept(RuleJson.dailyLimit(app, minutes * 60L, owner).toString(), "$label: $minutes min a day") {
            limit = DailyLimit(app, minutes * 60_000L)
        }

    private fun accept(json: String, summary: String, apply: () -> Unit): Result<Unit> =
        RustCore.validateRule(json).map { normal ->
            apply()
            accepted += AcceptedRule(summary, normal)
        }

    // Core.

    @Synchronized
    override fun foregroundChanged(app: String, at: Long) {
        if (current != null && at < currentSince) return // stale, such as a late gap fill
        closeInterval(at)
        current = app
        currentSince = at
        log("foreground $app")
    }

    @Synchronized
    override fun sessionStarted(kind: SessionKind, app: String?, cause: SessionCause, at: Long) {
        log("session $kind ${app ?: ""} cause=$cause")
        if (kind == SessionKind.Unlock && current == null && paused != null) {
            current = paused
            currentSince = at
        }
    }

    @Synchronized
    override fun screenOn(at: Long) = log("screen on")

    @Synchronized
    override fun screenOff(at: Long) {
        closeInterval(at)
        paused = current
        current = null
        log("screen off")
    }

    @Synchronized
    override fun notificationPosted(app: String, at: Long) {
        rollDay(at)
        notifications[app] = (notifications[app] ?: 0) + 1
    }

    @Synchronized
    override fun tamper(detail: String, at: Long) = log("tamper: $detail")

    @Synchronized
    override fun enforced(app: String?, restriction: Decision.Restricted, applied: Boolean, at: Long) =
        log("${if (applied) "enforced" else "could not enforce"} ${restriction.action.name} on $app (${restriction.rule})")

    @Synchronized
    override fun decide(app: String, at: Long): Decision {
        val lock = lock
        if (lock != null) {
            if (at < lock.until) {
                if (app !in lock.allow) {
                    return Decision.Restricted(LOCK_NAME, Action.LockOut(lock.allow, screenOff = false), lock.until)
                }
            } else {
                this.lock = null
                platform.applyDeviceState(DeviceState.Normal)
            }
        }
        if (app in blocked) return Decision.Restricted("Blocked app", Action.Block(close = true))
        val limit = limit
        if (limit != null && limit.app == app && foregroundMs(app, at) >= limit.limitMs) {
            return Decision.Restricted("Daily limit", Action.Block(close = true))
        }
        return Decision.Allowed
    }

    @Synchronized
    override fun usageToday(at: Long): List<AppUsage> {
        rollDay(at)
        val apps = usage.keys + notifications.keys + listOfNotNull(current)
        return apps
            .map { AppUsage(it, foregroundMs(it, at), notifications[it] ?: 0) }
            .sortedByDescending { it.foregroundMs }
    }

    private fun foregroundMs(app: String, at: Long): Long {
        rollDay(at)
        val running = if (app == current) at - maxOf(currentSince, dayStart) else 0
        return (usage[app] ?: 0) + maxOf(running, 0)
    }

    private fun closeInterval(at: Long) {
        rollDay(at)
        val app = current ?: return
        val ms = at - maxOf(currentSince, dayStart)
        if (ms > 0) usage[app] = (usage[app] ?: 0) + ms
    }

    /** The day starts at 04:00 local time, as mast-model's default `day_resets`. */
    private fun rollDay(at: Long) {
        val zone = ZoneId.systemDefault()
        var start = Instant.ofEpochMilli(at).atZone(zone).toLocalDate().atTime(DAY_RESETS).atZone(zone)
        if (start.toInstant().toEpochMilli() > at) start = start.minusDays(1)
        val startMs = start.toInstant().toEpochMilli()
        if (startMs != dayStart) {
            dayStart = startMs
            usage.clear()
            notifications.clear()
        }
    }

    private companion object {
        const val LOCK_NAME = "Lock now"
        val DAY_RESETS: LocalTime = LocalTime.of(4, 0)
    }
}
