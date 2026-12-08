package day.killjoy.app.core

import android.content.Context
import android.content.pm.ApplicationInfo
import android.os.Build
import android.provider.Settings
import android.util.Log
import java.io.File
import java.time.ZoneId
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import uniffi.killjoy_ffi.Device
import uniffi.killjoy_ffi.PlatformCallback
import uniffi.killjoy_ffi.modelVersion

/** Pending one-time return code delivered by the `/app/return` App Link. */
data class AccountReturnCode(val linkId: String, val code: String)

/**
 * The Killjoy device node for this phone, reached through the UniFFI bindings
 * that scripts/android-build-core.sh generates from crates/killjoy-ffi.
 *
 * Everything that isn't Android lives behind [device]: storage, keys, usage
 * tracking, rule evaluation and relay sync. Nothing in this package touches
 * Android UI.
 */
object Killjoy {
    const val DEFAULT_RELAY = "https://relay.killjoy.day"
    const val DEFAULT_ACCOUNTS_URL = "https://accounts.killjoy.day"
    const val APP_RETURN_URL = "https://accounts.killjoy.day/app/return"
    const val PRIVACY_URL = "https://killjoy.day/privacy"

    lateinit var device: Device
        private set

    /** Debug-only override for the accounts service URL (used for local emulator tests). */
    @Volatile
    var debugAccountsUrl: String? = null
        private set

    fun isDebuggable(context: Context): Boolean =
        (context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0

    fun setDebugAccountsUrl(context: Context, url: String?) {
        if (!isDebuggable(context)) return
        val trimmed = url?.trim()?.trimEnd('/')?.takeIf { it.isNotEmpty() }
        debugAccountsUrl = trimmed
        context.getSharedPreferences("debug_overrides", Context.MODE_PRIVATE)
            .edit()
            .putString("accounts_url", trimmed)
            .apply()
    }

    fun accountsBaseUrl(): String = debugAccountsUrl ?: DEFAULT_ACCOUNTS_URL

    fun appReturnUrl(): String = debugAccountsUrl?.let { "$it/app/return" } ?: APP_RETURN_URL

    /** The rule model version the core understands. */
    val modelVersion: Int by lazy { modelVersion().toInt() }

    private val changes = MutableStateFlow(0)

    /** Goes up whenever rules or account state change, so screens read again. */
    val revision: StateFlow<Int> get() = changes

    private val _pendingAccountReturn = MutableStateFlow<AccountReturnCode?>(null)
    val pendingAccountReturn: StateFlow<AccountReturnCode?> = _pendingAccountReturn.asStateFlow()

    private val _banner = MutableStateFlow<String?>(null)
    val banner: StateFlow<String?> = _banner.asStateFlow()

    fun deliverAccountReturn(linkId: String, code: String) {
        _pendingAccountReturn.value = AccountReturnCode(linkId, code)
    }

    fun clearAccountReturn(linkId: String) {
        _pendingAccountReturn.update { if (it?.linkId == linkId) null else it }
    }

    fun showBanner(message: String) {
        _banner.value = message
    }

    fun clearBanner() {
        _banner.value = null
    }

    fun open(context: Context, platform: PlatformCallback) {
        if (isDebuggable(context)) {
            debugAccountsUrl = context
                .getSharedPreferences("debug_overrides", Context.MODE_PRIVATE)
                .getString("accounts_url", null)
                ?.trim()
                ?.trimEnd('/')
                ?.takeIf { it.isNotEmpty() }
        }
        val dir = File(context.filesDir, "killjoy")
        val secrets = KeystoreSecretStore(context.applicationContext)
        device = Device.open(dir.path, defaultDeviceName(context), zone(), platform, secrets)
    }

    fun rulesChanged() {
        changes.update { it + 1 }
    }

    fun zoneChanged() = device.setZone(zone())

    fun refreshCapabilities() {
        if (::device.isInitialized) {
            try {
                device.refreshCapabilities()
            } catch (e: Exception) {
                Log.w("Killjoy", "Failed to refresh capabilities", e)
            }
        }
    }

    fun defaultDeviceName(context: Context): String {
        val global = try {
            Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
        } catch (_: SecurityException) {
            null
        }
        return global?.trim()?.takeIf { it.isNotEmpty() }
            ?: Build.MODEL?.trim()?.takeIf { it.isNotEmpty() }
            ?: "Android phone"
    }

    private fun zone(): String = ZoneId.systemDefault().id
}
