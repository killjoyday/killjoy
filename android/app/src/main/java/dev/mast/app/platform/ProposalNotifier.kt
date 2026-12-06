package dev.mast.app.platform

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import dev.mast.app.MastApp
import dev.mast.app.R
import dev.mast.app.core.Mast
import dev.mast.app.ui.MainActivity
import dev.mast.app.ui.proposalKind
import dev.mast.app.ui.proposalSender

/**
 * Tells the person when an app or agent sends a proposal. Each proposal is
 * announced once; the notification goes away when none are left open.
 */
object ProposalNotifier {
    private const val CHANNEL = "proposals"
    private const val NOTIFICATION_ID = 2

    @Synchronized
    fun check(context: Context) {
        val open = try {
            val status = Mast.device.status()
            if (status.account == null) return
            // A removed phone can't act on proposals any more: clear what it announced.
            if (status.removed) emptyList() else Mast.device.proposals()
        } catch (error: Exception) {
            Log.w(MastApp.TAG, "reading proposals failed", error)
            return
        }
        val prefs = context.getSharedPreferences("proposals", Context.MODE_PRIVATE)
        val announced = prefs.getStringSet("announced", emptySet()).orEmpty()
        val ids = open.map { it.eventId }.toSet()
        val fresh = open.filter { it.eventId !in announced }
        prefs.edit().putStringSet("announced", announced.intersect(ids) + fresh.map { it.eventId }).apply()

        val manager = context.getSystemService(NotificationManager::class.java)
        if (open.isEmpty()) {
            manager.cancel(NOTIFICATION_ID)
            return
        }
        if (fresh.isEmpty() || !NotificationManagerCompat.from(context).areNotificationsEnabled()) return

        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Proposals", NotificationManager.IMPORTANCE_DEFAULT).apply {
                description = "When an app or agent suggests a change to your rules"
            },
        )
        val newest = fresh.maxBy { it.received ?: it.time }
        val title = if (open.size == 1) "${proposalKind(newest)}?" else "${open.size} proposals are waiting"
        val text = buildString {
            append("From ").append(proposalSender(newest))
            if (newest.reason.isNotBlank()) append(": ").append(newest.reason)
        }
        val tap = PendingIntent.getActivity(
            context, 1, MainActivity.showProposals(context),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = Notification.Builder(context, CHANNEL)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setSmallIcon(R.drawable.ic_stat_mast)
            .setContentIntent(tap)
            .setAutoCancel(true)
            .build()
        manager.notify(NOTIFICATION_ID, notification)
    }
}
