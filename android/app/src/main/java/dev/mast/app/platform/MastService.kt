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
import java.io.FileDescriptor
import java.io.PrintWriter
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import uniffi.mast_ffi.DeviceException
import uniffi.mast_ffi.EventsFilter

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
    private lateinit var contextObserver: ContextObserver
    private var polledUntil = 0L

    private val housekeeping = object : Runnable {
        override fun run() {
            val now = System.currentTimeMillis()
            worker.execute {
                TamperMonitor.check(this@MastService)
                importEarlierUsage()
                fillGaps(now)
                contextObserver.poll(now)
            }
            MastAccessibilityService.instance?.run {
                checkMiniViewer(again = true)
                checkSite()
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
        contextObserver = ContextObserver(this, worker)
        polledUntil = System.currentTimeMillis()
        ContextCompat.registerReceiver(this, screenReceiver, ScreenReceiver.filter, ContextCompat.RECEIVER_EXPORTED)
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
        contextObserver.start()
        ScreenReceiver.begin(this, System.currentTimeMillis())
        ServiceState.foregroundServiceRunning = true
        handler.post(housekeeping)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_REFRESH_FOREGROUND_TYPE) {
            runCatching {
                ServiceCompat.startForeground(this, NOTIFICATION_ID, notification(), foregroundType())
            }.onFailure { e ->
                Log.w(MastApp.TAG, "refreshing foreground service type failed", e)
            }
            if (::contextObserver.isInitialized) contextObserver.refreshNow()
        }
        return START_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        handler.removeCallbacks(housekeeping)
        if (::contextObserver.isInitialized) contextObserver.stop()
        unregisterReceiver(screenReceiver)
        contentResolver.unregisterContentObserver(settingsObserver)
        Mast.device.stop()
        worker.shutdown()
        ServiceState.foregroundServiceRunning = false
        super.onDestroy()
    }

    /**
     * Mast's own account of itself, for finding out why a rule did or didn't
     * act: `adb shell dumpsys activity service <package>/dev.mast.app.platform.MastService`.
     * Only the shell and the system can ask for it. A number as the first
     * argument is how many hours of events to list (6 by default); any other
     * arguments are packages to say what would stop them now.
     */
    override fun dump(fd: FileDescriptor, out: PrintWriter, args: Array<out String>?) {
        val now = System.currentTimeMillis()
        val clock = DateTimeFormatter.ofPattern("MM-dd HH:mm:ss").withZone(ZoneId.systemDefault())
        fun at(ms: Long) = clock.format(Instant.ofEpochMilli(ms))
        val hours = args?.firstOrNull()?.toLongOrNull() ?: 6
        val asked = args.orEmpty().filter { it.toLongOrNull() == null }

        out.println("now ${at(now)}")
        out.println(
            "accessibility=${ServiceState.accessibilityConnected} node=${ServiceState.nodeRunning}" +
                " running=${Mast.device.isRunning()} enforce=${MastApp.enforcer.enforceable}",
        )
        out.println("in front: ${ServiceState.foreground} since ${at(ServiceState.foregroundSince)}")
        ServiceState.foreground?.takeIf(Browsers::isKnown)?.let {
            out.println("site: ${ServiceState.site} (address bar ${if (ServiceState.addressRead) "read" else "not found"})")
        }
        ServiceState.miniViewer?.let { out.println("mini viewer: $it") }
        ServiceState.lastTamper?.let { out.println("tamper: $it") }
        out.println(
            "context: wifi=${ServiceState.currentWifi} focus=${ServiceState.currentFocus}" +
                " locationNeeded=${ServiceState.locationNeeded} locationActive=${ServiceState.locationActive}" +
                " lastFix=${ServiceState.lastFixLat},${ServiceState.lastFixLon} (±${ServiceState.lastFixAccuracyM}m)",
        )
        try {
            val status = Mast.device.status()
            val ahead = Mast.device.clockStatus().aheadMs
            out.println("core ${status.version}, its time ${at(status.now)} (the phone's clock is $ahead ms ahead of it), account=${status.account != null}")
        } catch (error: DeviceException) {
            out.println("status failed: $error")
        }

        out.println()
        out.println("rules")
        for (rule in Mast.device.rules(now)) {
            out.println(
                "  ${rule.id} inForce=${rule.inForce} until=${rule.inForceUntil?.let(::at)} lifted=${rule.lifted}" +
                    " liftedUntil=${rule.liftedUntil?.let(::at)} progress=${rule.progress?.let { "${it.value}/${it.limit}" }}" +
                    " exit=${rule.exit} retiringAt=${rule.retiringAt?.let(::at)} unreadable=${rule.unreadable}",
            )
            out.println("    ${rule.json}")
        }

        for (app in asked) {
            out.println()
            out.println("stopping $app: ${Mast.device.decide(app, null, now)}")
        }
        ServiceState.foreground?.let { app ->
            val site = ServiceState.site
            out.println()
            out.println("stopping $app${site?.let { " on $it" }.orEmpty()}: ${Mast.device.decide(app, site, now)}")
        }

        out.println()
        val day = Mast.device.day(now)
        out.println("today from ${at(day.start)}: ${day.thisDeviceSeconds} s here, ${day.unlocks} unlocks")
        for (app in day.apps.take(15)) out.println("  $app")

        out.println()
        out.println("events of the last $hours h")
        try {
            val events = Mast.device.queryEvents(
                EventsFilter(null, null, null, now - hours * 3_600_000L, null, 5_000u, false),
            )
            for (event in events) out.println("  ${at(event.time)} ${event.kind} ${event.dataJson.take(300)}")
        } catch (error: DeviceException) {
            out.println("  failed: $error")
        }
    }

    /** While the accessibility service is off, reports what usage stats saw instead. */
    private fun fillGaps(now: Long) {
        if (!ServiceState.accessibilityConnected && Requirement.UsageAccess.isGranted(this)) {
            val home = Apps.homePackages(this)
            for ((app, at) in usageStats.foregroundChanges(polledUntil, now)) {
                Mast.device.foreground(app.takeUnless { it in home }, null, at)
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
            .setContentTitle("Mast is active")
            .setSmallIcon(R.drawable.ic_stat_mast)
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }

    private fun foregroundType(): Int =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            var type = ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
            if (ContextObserver.hasLocationPermission(this)) {
                type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION
            }
            type
        } else {
            0
        }

    companion object {
        private const val CHANNEL = "running"
        private const val NOTIFICATION_ID = 1
        private const val POLL_MS = 15_000L
        private const val IMPORT_DAYS = 8
        private const val ACTION_REFRESH_FOREGROUND_TYPE = "dev.mast.app.REFRESH_FGS_TYPE"

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, MastService::class.java))
        }

        /** Safely upgrades the foreground service type after location permission is granted in-app. */
        fun refreshForegroundType(context: Context) {
            if (!ServiceState.foregroundServiceRunning) return
            val intent = Intent(context, MastService::class.java).setAction(ACTION_REFRESH_FOREGROUND_TYPE)
            runCatching { ContextCompat.startForegroundService(context, intent) }
        }
    }
}
