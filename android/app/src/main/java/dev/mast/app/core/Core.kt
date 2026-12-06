package dev.mast.app.core

// The boundary between the Android platform code and the Mast core.
//
// The platform (accessibility service, receivers, listeners) reports what it
// observes through [Core] and asks it what to enforce. The core tells the
// platform about device-wide states through [Platform]. Nothing in this
// package touches Android UI, so the Rust device node can replace
// [StandInCore] without the platform code changing.
//
// All times are milliseconds since the Unix epoch, as in the core.

/** What the platform tells the core and asks of it. Implemented by the core. */
interface Core {
    /** [app] (a package name) came to the foreground. */
    fun foregroundChanged(app: String, at: Long)

    /** The device was unlocked, or an app was opened, for [cause]. */
    fun sessionStarted(kind: SessionKind, app: String?, cause: SessionCause, at: Long)

    fun screenOn(at: Long)

    fun screenOff(at: Long)

    /** [app] posted a notification. */
    fun notificationPosted(app: String, at: Long)

    /** The service, a permission it needs or the clock was interfered with. */
    fun tamper(detail: String, at: Long)

    /** What the platform did about a restriction, for the core's receipts. */
    fun enforced(app: String?, restriction: Decision.Restricted, applied: Boolean, at: Long)

    /** What to do about [app] being in the foreground right now. */
    fun decide(app: String, at: Long): Decision

    /** Today's foreground time per app, most first, for the status screen. */
    fun usageToday(at: Long): List<AppUsage>
}

/** Mirrors `SessionKind` in mast-model. */
enum class SessionKind { Unlock, Open }

/** Mirrors `SessionCause` in mast-model. */
enum class SessionCause { Notification, Link, Launcher, Unknown }

sealed interface Decision {
    data object Allowed : Decision

    /** [rule] is the rule's name, shown on the block screen. */
    data class Restricted(val rule: String, val action: Action, val until: Long? = null) : Decision
}

/** The actions Android enforces so far. [name] is the action's name in the core. */
sealed interface Action {
    val name: String

    /** Keep the app from being used; with [close], also end its process. */
    data class Block(val close: Boolean) : Action {
        override val name get() = "block"
    }

    /** The whole device is locked apart from [allow] (package names). */
    data class LockOut(val allow: Set<String>, val screenOff: Boolean) : Action {
        override val name get() = "lock_out"
    }
}

data class AppUsage(val app: String, val foregroundMs: Long, val notifications: Int)
