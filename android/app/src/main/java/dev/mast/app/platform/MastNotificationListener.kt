package dev.mast.app.platform

import android.app.Notification
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import dev.mast.app.MastApp

/** Counts notifications per app and remembers which were tapped, for the session cause. */
class MastNotificationListener : NotificationListenerService() {
    /** Keys of notifications showing now, so an update isn't counted as a new one. */
    private val showing = mutableSetOf<String>()

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (sbn.packageName == packageName || sbn.isOngoing) return
        if (sbn.notification.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        if (!showing.add(sbn.key)) return
        MastApp.core.notificationPosted(sbn.packageName, sbn.postTime)
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification, rankingMap: RankingMap, reason: Int) {
        showing.remove(sbn.key)
        if (reason == REASON_CLICK) NotificationTaps.tapped(sbn.packageName, System.currentTimeMillis())
    }
}

/** The last notification tap, so an app open that follows it gets the cause. */
object NotificationTaps {
    private const val WINDOW_MS = 10_000L
    private var app: String? = null
    private var at = 0L

    @Synchronized
    fun tapped(app: String, at: Long) {
        this.app = app
        this.at = at
    }

    /** Whether [app] opening at [now] follows a tap on one of its notifications. */
    @Synchronized
    fun openedFrom(app: String, now: Long): Boolean = app == this.app && now - at in 0..WINDOW_MS
}
