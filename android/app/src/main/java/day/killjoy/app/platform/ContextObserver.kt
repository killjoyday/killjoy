package day.killjoy.app.platform

import android.Manifest
import android.annotation.SuppressLint
import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.core.location.LocationManagerCompat
import day.killjoy.app.BuildCapabilities
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import uniffi.killjoy_ffi.DeviceException

/**
 * Observes platform context (Wi-Fi SSID, Do Not Disturb / focus mode) and
 * geographic location using pure Android SDK APIs (no Google Play Services).
 *
 * Location monitoring is demand-driven: listeners register only while at least
 * one active rule references a geographic place (`contextStatus().needsLocation`).
 * When location is needed but permission or location services are off, this
 * reports location unavailable so place conditions fail closed.
 */
class ContextObserver(
    private val context: Context,
    private val worker: Executor,
) {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val started = AtomicBoolean(false)
    private var locationRegistered = false
    private var lastLocationPollMs = 0L

    private val dndReceiver = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context?, intent: Intent?) {
            if (intent?.action == NotificationManager.ACTION_INTERRUPTION_FILTER_CHANGED) {
                worker.execute { reportFocus(System.currentTimeMillis()) }
            }
        }
    }

    private val wifiCallback: ConnectivityManager.NetworkCallback =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            object : ConnectivityManager.NetworkCallback(FLAG_INCLUDE_LOCATION_INFO) {
                override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                    val ssid = extractSsid(caps)
                    worker.execute { reportWifiSsid(ssid, connected = true, System.currentTimeMillis()) }
                }

                override fun onLost(network: Network) {
                    worker.execute { reportWifi(System.currentTimeMillis()) }
                }
            }
        } else {
            object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    worker.execute { reportWifi(System.currentTimeMillis()) }
                }

                override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                    worker.execute { reportWifi(System.currentTimeMillis()) }
                }

                override fun onLost(network: Network) {
                    worker.execute { reportWifi(System.currentTimeMillis()) }
                }
            }
        }

    private val locationListener = object : LocationListener {
        override fun onLocationChanged(location: Location) {
            worker.execute { pushLocation(location) }
        }

        override fun onProviderEnabled(provider: String) {
            worker.execute { pollLocation(System.currentTimeMillis(), force = true) }
        }

        override fun onProviderDisabled(provider: String) {
            worker.execute { pollLocation(System.currentTimeMillis(), force = true) }
        }

        @Deprecated("Deprecated in Android API")
        @Suppress("OVERRIDE_DEPRECATION")
        override fun onStatusChanged(provider: String?, status: Int, extras: Bundle?) {}
    }

    fun start() {
        if (!started.compareAndSet(false, true)) return
        activeInstance.set(this)

        // Focus mode (Do Not Disturb)
        val filter = IntentFilter(NotificationManager.ACTION_INTERRUPTION_FILTER_CHANGED)
        ContextCompat.registerReceiver(context, dndReceiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)

        // Wi-Fi network callback (requires location capability; disabled in Play build)
        if (BuildCapabilities.location) {
            try {
                val cm = context.getSystemService(ConnectivityManager::class.java)
                val request = NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                    .build()
                cm.registerNetworkCallback(request, wifiCallback)
            } catch (e: Exception) {
                Log.w(KilljoyApp.TAG, "registering Wi-Fi callback failed", e)
            }
        }

        worker.execute {
            val now = System.currentTimeMillis()
            reportFocus(now)
            if (BuildCapabilities.location) reportWifi(now)
            pollLocation(now, force = true)
        }
    }

    fun stop() {
        if (!started.compareAndSet(true, false)) return
        activeInstance.compareAndSet(this, null)
        runCatching { context.unregisterReceiver(dndReceiver) }
        if (BuildCapabilities.location) {
            runCatching {
                val cm = context.getSystemService(ConnectivityManager::class.java)
                cm.unregisterNetworkCallback(wifiCallback)
            }
        }
        mainHandler.post { unregisterLocationListeners() }
    }

    /** Periodic refresh called from [KilljoyService] housekeeping. */
    fun poll(now: Long) {
        if (!started.get()) return
        reportFocus(now)
        if (BuildCapabilities.location) reportWifi(now)
        pollLocation(now, force = false)
    }

    /** Called immediately when rules or permissions change. */
    fun refreshNow() {
        if (!started.get()) return
        worker.execute {
            val now = System.currentTimeMillis()
            reportFocus(now)
            if (BuildCapabilities.location) reportWifi(now)
            pollLocation(now, force = true)
        }
    }

    private fun reportFocus(now: Long) {
        val value = currentFocusMode(context)
        ServiceState.currentFocus = value
        try {
            Killjoy.device.observeContext("focus_mode", value, now)
        } catch (e: DeviceException) {
            Log.w(KilljoyApp.TAG, "observing focus_mode failed", e)
        }
    }

    private fun reportWifi(now: Long) {
        val state = readWifiState(context)
        reportWifiSsid(state.ssid, state.connected, now)
    }

    private fun reportWifiSsid(ssid: String?, connected: Boolean, now: Long) {
        if (!connected) {
            // Definitely not on Wi-Fi: emit empty string so Wi-Fi rules know we're off Wi-Fi.
            ServiceState.currentWifi = ""
            try {
                Killjoy.device.observeContext("network", "", now)
            } catch (e: DeviceException) {
                Log.w(KilljoyApp.TAG, "observing network failed", e)
            }
            return
        }
        if (ssid != null) {
            ServiceState.currentWifi = ssid
            try {
                Killjoy.device.observeContext("network", ssid, now)
            } catch (e: DeviceException) {
                Log.w(KilljoyApp.TAG, "observing network failed", e)
            }
        } else {
            // Connected to Wi-Fi, but Android hid the SSID (location permission missing or off).
            // Leave unknown rather than reporting empty so rules fail closed.
            ServiceState.currentWifi = null
        }
    }

    private fun pollLocation(now: Long, force: Boolean) {
        val needsLocation = try {
            Killjoy.device.contextStatus().needsLocation
        } catch (_: DeviceException) {
            false
        }
        ServiceState.locationNeeded = needsLocation

        if (!needsLocation) {
            if (locationRegistered) {
                mainHandler.post { unregisterLocationListeners() }
            }
            return
        }

        if (!BuildCapabilities.location || !hasLocationPermission(context) || !isLocationEnabled(context)) {
            if (locationRegistered) {
                mainHandler.post { unregisterLocationListeners() }
            }
            ServiceState.locationActive = false
            try {
                Killjoy.device.observeLocationUnavailable(now)
            } catch (e: DeviceException) {
                Log.w(KilljoyApp.TAG, "observing location unavailable failed", e)
            }
            return
        }

        if (!locationRegistered) {
            mainHandler.post { registerLocationListeners() }
        }

        if (force || now - lastLocationPollMs >= LOCATION_POLL_MS) {
            lastLocationPollMs = now
            val last = bestLastKnownLocation(context)
            if (last != null && now - last.time <= LAST_KNOWN_MAX_AGE_MS) {
                pushLocation(last)
            } else {
                requestCurrentFixInternal()
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun registerLocationListeners() {
        if (locationRegistered || !hasLocationPermission(context)) return
        val lm = context.getSystemService(LocationManager::class.java) ?: return
        val providers = preferredProviders(lm)
        if (providers.isEmpty()) return
        var any = false
        for (provider in providers) {
            try {
                lm.requestLocationUpdates(
                    provider,
                    LOCATION_MIN_TIME_MS,
                    LOCATION_MIN_DISTANCE_M,
                    locationListener,
                    Looper.getMainLooper(),
                )
                any = true
            } catch (e: Exception) {
                Log.w(KilljoyApp.TAG, "requestLocationUpdates($provider) failed", e)
            }
        }
        locationRegistered = any
        ServiceState.locationActive = any
    }

    private fun unregisterLocationListeners() {
        if (!locationRegistered) return
        val lm = context.getSystemService(LocationManager::class.java)
        runCatching { lm?.removeUpdates(locationListener) }
        locationRegistered = false
        ServiceState.locationActive = false
    }

    @SuppressLint("MissingPermission")
    private fun requestCurrentFixInternal() {
        if (!hasLocationPermission(context) || !isLocationEnabled(context)) return
        val lm = context.getSystemService(LocationManager::class.java) ?: return
        val provider = preferredProviders(lm).firstOrNull() ?: return
        try {
            val cancel = CancellationSignal()
            mainHandler.postDelayed({ cancel.cancel() }, FIX_TIMEOUT_MS)
            LocationManagerCompat.getCurrentLocation(
                lm,
                provider,
                cancel,
                worker,
            ) { loc ->
                if (loc != null) {
                    pushLocation(loc)
                }
            }
        } catch (e: Exception) {
            Log.w(KilljoyApp.TAG, "getCurrentLocation($provider) failed", e)
        }
    }

    private fun pushLocation(location: Location) {
        val now = System.currentTimeMillis()
        val acc = if (location.hasAccuracy()) location.accuracy.toDouble() else null
        ServiceState.lastFixLat = location.latitude
        ServiceState.lastFixLon = location.longitude
        ServiceState.lastFixAccuracyM = acc
        ServiceState.lastFixAt = now
        try {
            Killjoy.device.observeLocation(location.latitude, location.longitude, acc, now)
        } catch (e: DeviceException) {
            Log.w(KilljoyApp.TAG, "observing location failed", e)
        }
    }

    companion object {
        private const val LOCATION_MIN_TIME_MS = 120_000L
        private const val LOCATION_MIN_DISTANCE_M = 50f
        private const val LOCATION_POLL_MS = 180_000L
        private const val LAST_KNOWN_MAX_AGE_MS = 10 * 60_000L
        private const val FIX_TIMEOUT_MS = 12_000L

        private val activeInstance = AtomicReference<ContextObserver?>(null)

        fun onRulesChanged() {
            activeInstance.get()?.refreshNow()
        }

        fun onPermissionsChanged(context: Context) {
            Killjoy.refreshCapabilities()
            KilljoyService.refreshForegroundType(context)
            activeInstance.get()?.refreshNow()
        }

        fun hasFineLocationPermission(context: Context): Boolean =
            BuildCapabilities.location &&
                ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_FINE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED

        fun hasCoarseLocationPermission(context: Context): Boolean =
            BuildCapabilities.location &&
                ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_COARSE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED

        fun hasLocationPermission(context: Context): Boolean =
            BuildCapabilities.location &&
                (hasFineLocationPermission(context) || hasCoarseLocationPermission(context))

        fun hasBackgroundLocationPermission(context: Context): Boolean =
            if (!BuildCapabilities.location) {
                false
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_BACKGROUND_LOCATION) ==
                    PackageManager.PERMISSION_GRANTED
            } else {
                hasLocationPermission(context)
            }

        fun isLocationEnabled(context: Context): Boolean {
            val lm = context.getSystemService(LocationManager::class.java) ?: return false
            return LocationManagerCompat.isLocationEnabled(lm)
        }

        fun currentFocusMode(context: Context): String {
            val nm = context.getSystemService(NotificationManager::class.java) ?: return "off"
            return when (nm.currentInterruptionFilter) {
                NotificationManager.INTERRUPTION_FILTER_ALL,
                NotificationManager.INTERRUPTION_FILTER_UNKNOWN,
                -> "off"
                else -> "dnd"
            }
        }

        /** Returns the current Wi-Fi SSID if connected and readable, or null. */
        fun currentWifiSsid(context: Context): String? =
            if (BuildCapabilities.location) readWifiState(context).ssid else null

        private data class WifiState(val connected: Boolean, val ssid: String?)

        @Suppress("DEPRECATION")
        private fun readWifiState(context: Context): WifiState {
            val cm = context.getSystemService(ConnectivityManager::class.java)
            val active = cm?.activeNetwork
            val caps = active?.let { cm.getNetworkCapabilities(it) }
            val onWifi = caps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true
            if (!onWifi) return WifiState(connected = false, ssid = null)

            // Prefer ConnectivityManager's transportInfo on API 29+, fall back to WifiManager.
            val fromCaps = caps?.let(::extractSsid)
            if (fromCaps != null) return WifiState(connected = true, ssid = fromCaps)

            val wm = context.applicationContext.getSystemService(WifiManager::class.java)
            val info = runCatching { wm?.connectionInfo }.getOrNull()
            return WifiState(connected = true, ssid = cleanSsid(info?.ssid))
        }

        private fun extractSsid(caps: NetworkCapabilities): String? {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val info = caps.transportInfo as? WifiInfo
                if (info != null) return cleanSsid(info.ssid)
            }
            return null
        }

        private fun cleanSsid(raw: String?): String? {
            if (raw.isNullOrBlank()) return null
            val stripped = raw.trim().removeSurrounding("\"")
            if (stripped.isEmpty() || stripped.equals("<unknown ssid>", ignoreCase = true)) return null
            return stripped
        }

        private fun preferredProviders(lm: LocationManager): List<String> {
            val enabled = lm.getProviders(true).toSet()
            val out = mutableListOf<String>()
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && LocationManager.FUSED_PROVIDER in enabled) {
                out += LocationManager.FUSED_PROVIDER
            }
            if (LocationManager.GPS_PROVIDER in enabled) out += LocationManager.GPS_PROVIDER
            if (LocationManager.NETWORK_PROVIDER in enabled) out += LocationManager.NETWORK_PROVIDER
            return out
        }

        @SuppressLint("MissingPermission")
        private fun bestLastKnownLocation(context: Context): Location? {
            if (!hasLocationPermission(context)) return null
            val lm = context.getSystemService(LocationManager::class.java) ?: return null
            val candidates = lm.getProviders(true).mapNotNull { provider ->
                runCatching { lm.getLastKnownLocation(provider) }.getOrNull()
            }
            return candidates.maxByOrNull { it.time }
        }

        /**
         * Fetches one fresh location fix for the Places editor ("Use current location"),
         * falling back to the freshest recent last-known fix if GPS takes too long indoors.
         */
        @SuppressLint("MissingPermission")
        fun requestSingleFix(
            context: Context,
            onResult: (location: Location?, error: String?) -> Unit,
        ) {
            if (!BuildCapabilities.location) {
                onResult(null, "This version of Killjoy doesn't have location access.")
                return
            }
            val main = Handler(Looper.getMainLooper())
            if (!hasLocationPermission(context)) {
                onResult(null, "Location permission is required.")
                return
            }
            if (!isLocationEnabled(context)) {
                onResult(null, "Turn on device Location in Android settings.")
                return
            }
            val lm = context.getSystemService(LocationManager::class.java)
            if (lm == null) {
                onResult(null, "Location service is unavailable.")
                return
            }
            val provider = preferredProviders(lm).firstOrNull()
            if (provider == null) {
                onResult(null, "No location provider is enabled.")
                return
            }
            val delivered = AtomicBoolean(false)
            val cancel = CancellationSignal()
            val timeout = Runnable {
                cancel.cancel()
                if (delivered.compareAndSet(false, true)) {
                    val fallback = bestLastKnownLocation(context)
                    if (fallback != null) {
                        onResult(fallback, null)
                    } else {
                        onResult(null, "Couldn't get a location fix yet. Try again near a window or enter coordinates manually.")
                    }
                }
            }
            main.postDelayed(timeout, FIX_TIMEOUT_MS)
            try {
                LocationManagerCompat.getCurrentLocation(
                    lm,
                    provider,
                    cancel,
                    ContextCompat.getMainExecutor(context),
                ) { loc ->
                    main.removeCallbacks(timeout)
                    if (delivered.compareAndSet(false, true)) {
                        if (loc != null) {
                            onResult(loc, null)
                        } else {
                            val fallback = bestLastKnownLocation(context)
                            if (fallback != null) {
                                onResult(fallback, null)
                            } else {
                                onResult(null, "Couldn't get a location fix. Try again or enter coordinates manually.")
                            }
                        }
                    }
                }
            } catch (e: Exception) {
                main.removeCallbacks(timeout)
                if (delivered.compareAndSet(false, true)) {
                    onResult(null, e.message ?: "Location request failed.")
                }
            }
        }
    }
}
