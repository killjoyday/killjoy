package dev.mast.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import dev.mast.app.MastApp
import dev.mast.app.core.RustCore
import dev.mast.app.platform.Apps
import dev.mast.app.platform.Requirement
import dev.mast.app.platform.ServiceState
import dev.mast.app.platform.UsageStatsSource
import java.time.LocalTime
import java.time.ZoneId
import java.time.ZonedDateTime

@Composable
fun StatusScreen() {
    val context = LocalContext.current
    val now = rememberNow(2_000)
    val usageStats = remember { UsageStatsSource(context) }
    Column(Modifier.verticalScroll(rememberScrollState()).padding(top = 8.dp)) {
        Section("Service") {
            Line("Accessibility service", if (ServiceState.accessibilityConnected) "Running" else "Off")
            Line("Background service", if (ServiceState.foregroundServiceRunning) "Running" else "Stopped")
            val foreground = ServiceState.foreground
            Line(
                "In front",
                foreground?.let { "${Apps.label(context, it)} since ${formatClock(ServiceState.foregroundSince)}" } ?: "Not seen yet",
            )
            ServiceState.lastTamper?.let { Line("Last tamper signal", it) }
        }

        Section("Permissions") {
            for (requirement in Requirement.entries) {
                Line(requirement.title, if (requirement.isGranted(context)) "Granted" else "Missing")
            }
        }

        Section("Core") {
            Line("Model version", RustCore.modelVersion.toString())
            val capabilities = MastApp.platform.capabilities()
            Line("Observes", capabilities.observe.joinToString().ifEmpty { "nothing" })
            Line("Enforces", capabilities.enforce.joinToString().ifEmpty { "nothing" })
            Quiet("The model version comes from the Rust core. Rules are held by a stand-in until the core's device node is wired in.")
        }

        Section("Today") {
            val usage = MastApp.core.usageToday(now)
            val android = if (Requirement.UsageAccess.isGranted(context)) {
                usageStats.foregroundTotals(dayStart(now), now)
            } else {
                emptyMap()
            }
            if (usage.isEmpty()) Quiet("Nothing observed yet today.")
            for (entry in usage) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(Apps.label(context, entry.app), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                    Text(formatDuration(entry.foregroundMs), style = MaterialTheme.typography.bodyLarge)
                }
                val details = listOfNotNull(
                    android[entry.app]?.let { "Android counts ${formatDuration(it)}" },
                    entry.notifications.takeIf { it > 0 }?.let { "$it notifications" },
                )
                if (details.isNotEmpty()) Quiet(details.joinToString(" · "))
            }
        }
    }
}

@Composable
private fun Line(label: String, value: String) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(label, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
        Text(
            value,
            Modifier.weight(1f),
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.End,
        )
    }
}

/** 04:00 local time today, or yesterday before 04:00, matching the stand-in's day. */
private fun dayStart(now: Long): Long {
    val zone = ZoneId.systemDefault()
    var start = ZonedDateTime.ofInstant(java.time.Instant.ofEpochMilli(now), zone).with(LocalTime.of(4, 0))
    if (start.toInstant().toEpochMilli() > now) start = start.minusDays(1)
    return start.toInstant().toEpochMilli()
}
