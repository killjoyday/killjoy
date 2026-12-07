package dev.mast.app.platform

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Browser
import android.view.accessibility.AccessibilityNodeInfo

/** What a browser's address bar says about where it is. */
sealed interface Address {
    /** The bar shows [text]: an address, or nothing on the browser's own pages. */
    data class Showing(val text: String) : Address

    /** Someone is typing in the bar, so what it holds is not where the browser is. */
    data object Editing : Address

    /**
     * No bar to read: scrolled away, a video filling the screen, or a version
     * of the browser that keeps it somewhere Mast doesn't know.
     */
    data object Hidden : Address
}

/**
 * The browsers Mast can tell the site of. A phone has no browser extension,
 * so the accessibility service reads the address bar, which each browser
 * keeps in a view of its own name. That text is all Mast reads of a browser,
 * and it goes to the core, which keeps only the site's name
 * (`crates/mast-ffi/src/site.rs`).
 *
 * A browser that isn't listed still counts and blocks as an app; its sites
 * don't.
 */
object Browsers {
    private val chromium = listOf("url_bar")
    private val firefox = listOf("mozac_browser_toolbar_url_view", "url_bar_title")

    /** The names of the view holding the address, by the browser's package. */
    private val addressBars: Map<String, List<String>> = mapOf(
        "com.android.chrome" to chromium,
        "com.chrome.beta" to chromium,
        "com.chrome.dev" to chromium,
        "com.chrome.canary" to chromium,
        "org.chromium.chrome" to chromium,
        "com.brave.browser" to chromium,
        "com.brave.browser_beta" to chromium,
        "com.microsoft.emmx" to chromium,
        "com.vivaldi.browser" to chromium,
        "com.kiwibrowser.browser" to chromium,
        "org.mozilla.firefox" to firefox,
        "org.mozilla.firefox_beta" to firefox,
        "org.mozilla.fenix" to firefox,
        "org.mozilla.focus" to firefox,
        "org.mozilla.klar" to firefox,
        "com.sec.android.app.sbrowser" to listOf("location_bar_edit_text"),
        "com.sec.android.app.sbrowser.beta" to listOf("location_bar_edit_text"),
        "com.opera.browser" to listOf("url_field"),
        "com.opera.browser.beta" to listOf("url_field"),
        "com.opera.gx" to listOf("url_field"),
        "com.opera.mini.native" to listOf("url_field"),
        "com.duckduckgo.mobile.android" to listOf("omnibarTextInput"),
    )

    fun isKnown(app: String): Boolean = app in addressBars

    /** What [app]'s address bar says, looking in the window [root] belongs to. */
    fun address(app: String, root: AccessibilityNodeInfo): Address {
        for (name in addressBars[app].orEmpty()) {
            val bar = root.findAccessibilityNodeInfosByViewId("$app:id/$name").firstOrNull() ?: continue
            if (bar.isFocused) return Address.Editing
            return Address.Showing(bar.text?.toString().orEmpty())
        }
        return Address.Hidden
    }

    /**
     * Sends [app] to an empty page in a tab of its own, so the site a rule
     * blocks is no longer what it shows: otherwise opening the browser again
     * would show the same page and be stopped again, with no way to move on.
     * Chrome and its relatives keep one tab for the pages Mast opens. False
     * if the browser doesn't take an empty page from another app.
     */
    fun leaveSite(context: Context, app: String): Boolean = open(context, app, BLANK)

    /** Opens [site] in [app]. */
    fun openSite(context: Context, app: String, site: String): Boolean = open(context, app, "https://$site")

    private fun open(context: Context, app: String, address: String): Boolean {
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(address))
            .setPackage(app)
            .putExtra(Browser.EXTRA_APPLICATION_ID, context.packageName)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (intent.resolveActivity(context.packageManager) == null) return false
        return try {
            context.startActivity(intent)
            true
        } catch (_: RuntimeException) {
            false
        }
    }

    private const val BLANK = "about:blank"
}
