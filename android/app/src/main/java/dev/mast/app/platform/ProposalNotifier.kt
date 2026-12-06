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
import dev.mast.app.ui.Names
import dev.mast.app.ui.RuleWords
import dev.mast.app.ui.rulesAwaitingYou
import dev.mast.app.ui.proposalKind
import dev.mast.app.ui.proposalSender

/**
 * Tells the person when an app or agent sends a proposal, or someone makes a
 * rule about them that waits for them to accept it. Each is announced once;
 * the notification goes away when nothing is left waiting.
 */
object ProposalNotifier {
    private const val CHANNEL = "proposals"
    private const val NOTIFICATION_ID = 2

    /** One thing in the inbox, as the notification says it. */
    private class Waiting(val key: String, val at: Long, val title: String, val text: String)

    @Synchronized
    fun check(context: Context) {
        val now = System.currentTimeMillis()
        val open = try {
            val status = Mast.device.status()
            if (status.account == null) return
            // A removed phone can't act on proposals any more: clear what it announced.
            if (status.removed) emptyList() else waiting(context, now)
        } catch (error: Exception) {
            Log.w(MastApp.TAG, "reading the inbox failed", error)
            return
        }
        val prefs = context.getSharedPreferences("proposals", Context.MODE_PRIVATE)
        val announced = prefs.getStringSet("announced", emptySet()).orEmpty()
        val keys = open.map { it.key }.toSet()
        val fresh = open.filter { it.key !in announced }
        prefs.edit().putStringSet("announced", announced.intersect(keys) + fresh.map { it.key }).apply()

        val manager = context.getSystemService(NotificationManager::class.java)
        if (open.isEmpty()) {
            manager.cancel(NOTIFICATION_ID)
            return
        }
        if (fresh.isEmpty() || !NotificationManagerCompat.from(context).areNotificationsEnabled()) return

        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Inbox", NotificationManager.IMPORTANCE_DEFAULT).apply {
                description = "When someone makes a rule about you, or an app or agent suggests a change to your rules"
            },
        )
        val newest = fresh.maxBy { it.at }
        val title = when {
            open.size == 1 -> newest.title
            open.all { !it.key.startsWith(RULE) } -> "${open.size} proposals are waiting"
            open.all { it.key.startsWith(RULE) } -> "${open.size} rules about you are waiting"
            else -> "${open.size} things are waiting in your inbox"
        }
        val tap = PendingIntent.getActivity(
            context, 1, MainActivity.showProposals(context),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = Notification.Builder(context, CHANNEL)
            .setContentTitle(title)
            .setContentText(newest.text)
            .setStyle(Notification.BigTextStyle().bigText(newest.text))
            .setSmallIcon(R.drawable.ic_stat_mast)
            .setContentIntent(tap)
            .setAutoCancel(true)
            .build()
        manager.notify(NOTIFICATION_ID, notification)
    }

    private const val RULE = "rule:"

    private fun waiting(context: Context, now: Long): List<Waiting> {
        val words = RuleWords { Apps.label(context, it) }
        val names = Names.read()
        val rules = rulesAwaitingYou(now).map { rule ->
            Waiting(
                key = RULE + rule.id,
                at = rule.addedAt,
                title = "A rule about you is waiting",
                text = "${names.start(rule.ownerId)} made it: ${words.title(rule.draft, now)}. It doesn't count until you accept it.",
            )
        }
        val proposals = Mast.device.proposals().map { item ->
            Waiting(
                key = item.eventId,
                at = item.received ?: item.time,
                title = "${proposalKind(item)}?",
                text = buildString {
                    append("From ").append(proposalSender(item))
                    if (item.reason.isNotBlank()) append(": ").append(item.reason)
                },
            )
        }
        return rules + proposals
    }
}
