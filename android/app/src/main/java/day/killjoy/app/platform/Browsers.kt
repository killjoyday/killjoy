package day.killjoy.app.platform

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
     * of the browser that keeps it somewhere Killjoy doesn't know.
     */
    data object Hidden : Address
}

/**
 * The browsers Killjoy can tell the site of. A phone has no browser extension,
 * so the accessibility service reads the address bar, which each browser
 * keeps in a place of its own. That text is all Killjoy reads of a browser,
 * and it goes to the core, which keeps only the site's name
 * (`crates/killjoy-ffi/src/site.rs`).
 *
 * A browser that isn't listed still counts and blocks as an app; its sites
 * don't. `android/README.md` ("Sites") says which of these were tried on a
 * device and in which version.
 */
object Browsers {
    /** Where a browser keeps the address it shows. */
    private sealed interface Bar {
        /** A view with this name, whose text is the address. */
        data class Named(val name: String) : Bar

        /**
         * A toolbar drawn by Compose, which has no views of its own to name:
         * inside the view named [within], the part tagged [tag] says the
         * address, in its text or in how it describes itself, and then a
         * hint ("example.com. Search or enter address").
         */
        data class Tagged(val within: String, val tag: String) : Bar
    }

    private val chromium = listOf(Bar.Named("url_bar"))

    /**
     * Firefox draws its toolbar with Compose since 2025; Focus, and Firefox
     * before that, keep the address in a view.
     */
    private val firefox = listOf(
        Bar.Tagged(within = "composable_toolbar", tag = "ADDRESSBAR_URL_BOX"),
        Bar.Named("mozac_browser_toolbar_url_view"),
    )
    private val samsung = listOf(Bar.Named("location_bar_edit_text"))
    private val opera = listOf(Bar.Named("url_field"))

    /** Where the address is, by the browser's package. */
    private val addressBars: Map<String, List<Bar>> = mapOf(
        "com.android.chrome" to chromium,
        "com.chrome.beta" to chromium,
        "com.chrome.dev" to chromium,
        "com.chrome.canary" to chromium,
        "org.chromium.chrome" to chromium,
        "com.brave.browser" to chromium,
        "com.brave.browser_beta" to chromium,
        "com.brave.browser_nightly" to chromium,
        "com.microsoft.emmx" to chromium,
        "com.vivaldi.browser" to chromium,
        "com.kiwibrowser.browser" to chromium,
        "org.mozilla.firefox" to firefox,
        "org.mozilla.firefox_beta" to firefox,
        "org.mozilla.fenix" to firefox,
        "org.mozilla.focus" to firefox,
        "org.mozilla.klar" to firefox,
        "com.sec.android.app.sbrowser" to samsung,
        "com.sec.android.app.sbrowser.beta" to samsung,
        "com.opera.browser" to opera,
        "com.opera.browser.beta" to opera,
        "com.opera.gx" to opera,
        "com.opera.mini.native" to opera,
        "com.duckduckgo.mobile.android" to listOf(Bar.Named("omnibarTextInput")),
    )

    fun isKnown(app: String): Boolean = app in addressBars

    /** What [app]'s address bar says, looking in the window [root] belongs to. */
    fun address(app: String, root: AccessibilityNodeInfo): Address {
        for (bar in addressBars[app].orEmpty()) {
            val (node, text) = when (bar) {
                is Bar.Named -> named(app, root, bar.name)?.let { it to it.text }
                is Bar.Tagged -> named(app, root, bar.within)?.let { tagged(it, bar.tag) }?.let { it to (it.text?.takeIf(CharSequence::isNotBlank) ?: it.contentDescription) }
            } ?: continue
            if (node.isFocused) return Address.Editing
            return Address.Showing(text?.toString().orEmpty())
        }
        return Address.Hidden
    }

    private fun named(app: String, root: AccessibilityNodeInfo, name: String): AccessibilityNodeInfo? =
        root.findAccessibilityNodeInfosByViewId("$app:id/$name").firstOrNull()

    /**
     * The part of [node] tagged [tag]. Android only finds views by name, so
     * this walks the toolbar, which is a few dozen parts and no deeper than
     * [TOOLBAR_DEPTH].
     */
    private fun tagged(node: AccessibilityNodeInfo, tag: String, depth: Int = 0): AccessibilityNodeInfo? {
        if (node.viewIdResourceName == tag) return node
        if (depth == TOOLBAR_DEPTH) return null
        for (index in 0 until node.childCount) {
            val child = node.getChild(index) ?: continue
            tagged(child, tag, depth + 1)?.let { return it }
        }
        return null
    }

    /**
     * Sends [app] to an empty page in a tab of its own, so the site a rule
     * blocks is no longer what it shows: otherwise opening the browser again
     * would show the same page and be stopped again, with no way to move on.
     * Chrome and its relatives keep one tab for the pages Killjoy opens. False
     * if the browser doesn't take an empty page from another app.
     */
    fun leaveSite(context: Context, app: String): Boolean =
        open(context, app, BLANK).also { left ->
            if (left) KilljoyAccessibilityService.instance?.forgetSite(app)
        }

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
    private const val TOOLBAR_DEPTH = 8
}

/** Reported by [BrowserSiteTracker.onAddressRead] only when the site changed. */
internal data class SiteUpdate(val site: String?)

/**
 * Tracks which site the foreground browser shows and remembers the last site
 * seen in each browser package. When someone returns to a browser whose
 * address bar is scrolled away or hidden (or still being edited), the browser
 * is taken to still be on that site until the bar says otherwise.
 */
internal class BrowserSiteTracker(
    private val parse: (String) -> String?,
) {
    private var currentApp: String? = null

    /** The site the foreground browser is taken to show right now. */
    var currentSite: String? = null
        private set

    /** Whether the foreground browser's address bar has been read since it came to front. */
    var addressRead: Boolean = false
        private set

    /** What that bar last said, so [parse] is asked only when the text changes. */
    private var lastAddress: String? = null

    /** The last site read from each browser's address bar. */
    private val remembered = HashMap<String, String?>()

    /**
     * Records that [app] came to the front, with [read] from its address bar if
     * it is a browser whose window is already available. Returns the site to
     * report to the enforcer and core.
     */
    fun onForeground(app: String, isBrowser: Boolean, read: Address?): String? {
        if (!isBrowser) {
            currentApp = null
            currentSite = null
            addressRead = false
            lastAddress = null
            return null
        }
        currentApp = app
        when (read) {
            is Address.Showing -> {
                addressRead = true
                lastAddress = read.text
                val shown = parse(read.text)
                currentSite = shown
                remembered[app] = shown
            }
            Address.Hidden, Address.Editing -> {
                addressRead = false
                lastAddress = null
                currentSite = remembered[app]
            }
            null -> {
                // Window isn't ready to inspect yet; the follow-up read will
                // either read the bar or fall back to what was last seen.
                addressRead = false
                lastAddress = null
                currentSite = null
            }
        }
        return currentSite
    }

    /**
     * Records a subsequent address-bar read while [app] is in front. Returns a
     * [SiteUpdate] only when the site changed.
     */
    fun onAddressRead(app: String, read: Address): SiteUpdate? {
        if (app != currentApp) return null
        return when (read) {
            is Address.Showing -> {
                addressRead = true
                if (read.text == lastAddress) return null
                lastAddress = read.text
                val shown = parse(read.text)
                remembered[app] = shown
                if (shown == currentSite) return null
                currentSite = shown
                SiteUpdate(shown)
            }
            Address.Hidden, Address.Editing -> {
                // If the window wasn't ready on foreground and the bar is still
                // out of sight, restore the site this browser was last showing.
                if (addressRead || currentSite != null) return null
                val last = remembered[app] ?: return null
                currentSite = last
                SiteUpdate(last)
            }
        }
    }

    /** Records that Killjoy sent the foreground app home. Remembered sites stay. */
    fun onSentHome() {
        currentApp = null
        currentSite = null
        addressRead = false
        lastAddress = null
    }

    /** Forgets the remembered site for [app] after Killjoy navigated it off a blocked page. */
    fun forget(app: String) {
        remembered.remove(app)
    }
}
