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
import android.util.Log
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import dev.mast.app.MastApp
import dev.mast.app.R
import dev.mast.app.core.Mast
import dev.mast.app.ui.MainActivity
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import uniffi.mast_ffi.DeviceException

/**
 * Keeps Mast's process alive and ties the Rust device node's run loop to the
 * foreground service's life. Also listens for screen and unlock events, checks
 * for tampering, and fills gaps in foreground tracking from usage stats while
 * the accessibility service isn't running.
 */
class MastService : Service() {
    private val handler = Handler(Looper.getMainLooper())
    private val worker: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "mast-service").apply { isDaemon = true }
    }
    private val screenReceiver = ScreenReceiver()
    private lateinit var usageStats: UsageStatsSource
    private var polledUntil = 0L

    private val housekeeping = object : Runnable {
        override fun run() {
            val now = System.currentTimeMillis()
            worker.execute {
                TamperMonitor.check(this@MastService)
                importEarlierUsage()
                fillGaps(now)
            }
            handler.postDelayed(this, POLL_MS)
        }
    }

    /** Notices the accessibility service being turned off straight away, not at the next check. */
    private val settingsObserver = object : ContentObserver(handler) {
        override fun onChange(selfChange: Boolean) {
            worker.execute { TamperMonitor.check(this@MastService) }
        }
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
        try {
            Mast.device.start()
        } catch (error: DeviceException) {
            Log.e(MastApp.TAG, "starting Mast node failed", error)
        }
        ServiceState.foregroundServiceRunning = true
        handler.post(housekeeping)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        handler.removeCallbacks(housekeeping)
        unregisterReceiver(screenReceiver)
        contentResolver.unregisterContentObserver(settingsObserver)
        Mast.device.stop()
        worker.shutdown()
        ServiceState.foregroundServiceRunning = false
        super.onDestroy()
    }

    /** While the accessibility service is off, reports what usage stats saw instead. */
    private fun fillGaps(now: Long) {
        if (!ServiceState.accessibilityConnected && Requirement.UsageAccess.isGranted(this)) {
            val home = Apps.homePackages(this)
            for ((app, at) in usageStats.foregroundChanges(polledUntil, now)) {
                Mast.device.foreground(app.takeUnless { it in home }, at)
            }
        }
        polledUntil = now
    }

    /**
     * Once, when usage access is first there: hands the core Android's own
     * record of the days before Mast was installed, so the first week isn't empty.
     */
    private fun importEarlierUsage() {
        val before = Mast.device.importBefore() ?: return
        if (!Requirement.UsageAccess.isGranted(this)) return
        val observations = usageStats.observations(before - IMPORT_DAYS * 86_400_000L, before, Apps.homePackages(this))
        try {
            Mast.device.import(observations)
            Mast.rulesChanged()
        } catch (error: DeviceException) {
            Log.w(MastApp.TAG, "importing earlier usage failed", error)
        }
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
            .setContentTitle("Mast is holding your rules")
            .setSmallIcon(R.drawable.ic_stat_mast)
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
        private const val POLL_MS = 15_000L
        private const val IMPORT_DAYS = 8

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, MastService::class.java))
        }
    }
}
