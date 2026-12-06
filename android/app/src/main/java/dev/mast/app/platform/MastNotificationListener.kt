package dev.mast.app.platform

import android.app.Notification
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import dev.mast.app.core.Mast

/** Tells the core about each notification, by app. It never reads their content. */
class MastNotificationListener : NotificationListenerService() {
    /** Keys of notifications showing now, so an update isn't counted as a new one. */
    private val showing = mutableSetOf<String>()

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (sbn.packageName == packageName || sbn.isOngoing) return
        if (sbn.notification.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        if (!showing.add(sbn.key)) return
        Mast.device.notification(sbn.packageName, sbn.postTime)
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        showing.remove(sbn.key)
    }
}
