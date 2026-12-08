package day.killjoy.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import uniffi.killjoy_ffi.SiteUsage
import uniffi.killjoy_ffi.catalogSites

/** The sites the catalogue knows, for naming a site and offering it as someone types. */
val knownSites: Map<String, String> by lazy { catalogSites().associate { it.domain to it.name } }

/** What a site is, under its address: "YouTube, in a browser". */
fun siteNote(site: String): String = knownSites[site]?.let { "$it (browser)" } ?: "Website"

/**
 * A site and the time on it, leading to the site's own page. [quiet] is for
 * the lines under a browser in a list of apps, which are set smaller than
 * the apps and start where their names do.
 */
@Composable
fun SiteRow(site: SiteUsage, quiet: Boolean = false, onClick: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(start = if (quiet) 50.dp else 0.dp, top = 7.dp, bottom = 7.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Text(
            site.domain,
            style = if (quiet) KilljoyType.small else KilljoyType.body,
            color = colors.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        Text(
            duration(site.seconds.toLong()),
            style = if (quiet) KilljoyType.small.copy(fontFeatureSettings = "tnum") else KilljoyType.number,
            color = colors.soft,
            textAlign = TextAlign.End,
        )
    }
}
