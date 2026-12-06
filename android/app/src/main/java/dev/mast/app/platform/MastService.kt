package dev.mast.app.platform

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.database.ContentObserver
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.provider.Settings
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import dev.mast.app.MastApp
import dev.mast.app.ui.MainActivity

/**
 * Keeps Mast's process alive. It listens for screen and unlock events, checks
 * for tampering, and fills gaps in foreground tracking from usage stats while
 * the accessibility service isn't running.
 */
class MastService : Service() {
    private val handler = Handler(Looper.getMainLooper())
    private val screenReceiver = ScreenReceiver()
    private lateinit var usageStats: UsageStatsSource
    private var polledUntil = 0L

    private val tick = object : Runnable {
        override fun run() {
            TamperMonitor.check(this@MastService)
            fillGaps()
            handler.postDelayed(this, TICK_MS)
        }
    }

    /** Notices the accessibility service being turned off straight away, not at the next tick. */
    private val settingsObserver = object : ContentObserver(handler) {
        override fun onChange(selfChange: Boolean) = TamperMonitor.check(this@MastService)
    }

    override fun onCreate() {
        super.onCreate()
        ServiceCompat.startForeground(this, NOTIFICATION_ID, notification(), foregroundType())
        usageStats = UsageStatsSource(this)
        polledUntil = System.currentTimeMillis()
        ContextCompat.registerReceiver(this, screenReceiver, ScreenReceiver.filter, ContextCompat.RECEIVER_NOT_EXPORTED)
        contentResolver.registerContentObserver(
            Settings.Secure.getUriFor(Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES),
            false,
            settingsObserver,
        )
        ServiceState.foregroundServiceRunning = true
        handler.post(tick)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        handler.removeCallbacks(tick)
        unregisterReceiver(screenReceiver)
        contentResolver.unregisterContentObserver(settingsObserver)
        ServiceState.foregroundServiceRunning = false
        super.onDestroy()
    }

    /** While the accessibility service is off, reports what usage stats saw instead. */
    private fun fillGaps() {
        val now = System.currentTimeMillis()
        if (!ServiceState.accessibilityConnected && Requirement.UsageAccess.isGranted(this)) {
            for ((app, at) in usageStats.foregroundChanges(polledUntil, now)) {
                MastApp.core.foregroundChanged(app, at)
            }
        }
        polledUntil = now
    }

    private fun notification(): Notification {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Mast running", NotificationManager.IMPORTANCE_MIN),
        )
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL)
            .setContentTitle("Mast is keeping your limits")
            .setSmallIcon(android.R.drawable.ic_lock_idle_lock)
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }

    private fun foregroundType(): Int =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
        } else {
            0
        }

    companion object {
        private const val CHANNEL = "running"
        private const val NOTIFICATION_ID = 1
        private const val TICK_MS = 15_000L

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, MastService::class.java))
        }
    }
}
