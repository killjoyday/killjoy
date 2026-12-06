package dev.mast.app.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

private val Light = lightColorScheme(
    primary = Color(0xFF2E4A5A),
    onPrimary = Color.White,
    background = Color(0xFFFAF9F6),
    onBackground = Color(0xFF1C1C1A),
    surface = Color(0xFFFAF9F6),
    onSurface = Color(0xFF1C1C1A),
    onSurfaceVariant = Color(0xFF5C5C58),
    error = Color(0xFF9A3B2E),
)

private val Dark = darkColorScheme(
    primary = Color(0xFFA9C4D3),
    onPrimary = Color(0xFF13252F),
    background = Color(0xFF151615),
    onBackground = Color(0xFFE6E4DF),
    surface = Color(0xFF151615),
    onSurface = Color(0xFFE6E4DF),
    onSurfaceVariant = Color(0xFFA7A6A0),
    error = Color(0xFFE5A396),
)

@Composable
fun MastTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = if (isSystemInDarkTheme()) Dark else Light, content = content)
}

/** A section: a heading, then its content with even spacing. */
@Composable
fun Section(title: String, content: @Composable () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(title, style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.primary)
        content()
    }
    Spacer(Modifier.height(28.dp))
}

/** Text in the quieter secondary colour. */
@Composable
fun Quiet(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier = modifier,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

/** The current time, updated every [periodMs], for screens that show live state. */
@Composable
fun rememberNow(periodMs: Long = 1_000): Long {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(periodMs) {
        while (true) {
            delay(periodMs)
            now = System.currentTimeMillis()
        }
    }
    return now
}

fun formatDuration(ms: Long): String {
    val totalSeconds = ms / 1000
    val hours = totalSeconds / 3600
    val minutes = totalSeconds % 3600 / 60
    val seconds = totalSeconds % 60
    return when {
        hours > 0 -> "$hours h ${"%02d".format(minutes)} min"
        minutes > 0 -> "$minutes min ${"%02d".format(seconds)} s"
        else -> "$seconds s"
    }
}

fun formatClock(at: Long): String =
    java.time.Instant.ofEpochMilli(at).atZone(java.time.ZoneId.systemDefault())
        .toLocalTime().withNano(0).toString().take(5)
