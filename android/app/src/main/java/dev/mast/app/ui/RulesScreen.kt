package dev.mast.app.ui

import android.telecom.TelecomManager
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.mast.app.MastApp
import dev.mast.app.platform.Apps
import dev.mast.app.platform.InstalledApp

/** What the app picker is choosing an app for. */
private enum class Picking { Block, Limit, Allow }

/**
 * Rules for the stand-in core: block an app, lock now, a daily limit. Each is
 * built as `core/rule` data and checked by the Rust core before it's accepted.
 * There is no way to remove one here: rules retire on their own terms.
 */
@Composable
fun RulesScreen() {
    val context = LocalContext.current
    val standIn = MastApp.standIn
    val apps = remember { Apps.launchable(context) }
    var picking by remember { mutableStateOf<Picking?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var changes by remember { mutableIntStateOf(0) } // bumped when a rule is accepted

    var limitApp by remember { mutableStateOf<InstalledApp?>(null) }
    var limitMinutes by remember { mutableStateOf("30") }
    var lockMinutes by remember { mutableStateOf("15") }
    val defaultDialer = remember { context.getSystemService(TelecomManager::class.java)?.defaultDialerPackage }
    var allowed by remember { mutableStateOf(setOfNotNull(defaultDialer)) }

    fun report(result: Result<Unit>) {
        error = result.exceptionOrNull()?.let { "The core rejected this rule: ${it.message}" }
        if (result.isSuccess) changes++
    }

    val choosing = picking
    if (choosing != null) {
        AppPicker(apps, onCancel = { picking = null }) { app ->
            picking = null
            when (choosing) {
                Picking.Block -> report(standIn.blockApp(app.app, app.label))
                Picking.Limit -> limitApp = app
                Picking.Allow -> allowed = allowed + app.app
            }
        }
        return
    }

    Column(Modifier.verticalScroll(rememberScrollState()).padding(top = 8.dp)) {
        Quiet(
            "These rules go to a stand-in for the core and last until Mast's process stops. They can't be removed early.",
            Modifier.padding(bottom = 24.dp),
        )
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(bottom = 24.dp))
        }

        Section("Block an app") {
            OutlinedButton(onClick = { picking = Picking.Block }) { Text("Choose an app to block") }
        }

        Section("Daily limit") {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(limitApp?.label ?: "No app chosen", Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                TextButton(onClick = { picking = Picking.Limit }) { Text("Choose") }
            }
            MinutesField(limitMinutes) { limitMinutes = it }
            OutlinedButton(
                enabled = limitApp != null,
                onClick = {
                    val app = limitApp ?: return@OutlinedButton
                    report(standIn.setDailyLimit(app.app, app.label, limitMinutes.toIntOrNull() ?: 0))
                },
            ) { Text("Set limit") }
        }

        Section("Lock now") {
            MinutesField(lockMinutes) { lockMinutes = it }
            Quiet(
                "Allowed during the lock: " +
                    allowed.joinToString { Apps.label(context, it) }.ifEmpty { "nothing" },
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton(onClick = { picking = Picking.Allow }) { Text("Allow an app") }
                OutlinedButton(onClick = {
                    report(standIn.lockNow(lockMinutes.toIntOrNull() ?: 0, allowed, System.currentTimeMillis()))
                }) { Text("Lock now") }
            }
        }

        Section("Rules in force") {
            changes // read so the list refreshes when a rule is accepted
            val rules = standIn.rules()
            if (rules.isEmpty()) Quiet("None yet.")
            for (rule in rules) {
                Text(rule.summary, style = MaterialTheme.typography.bodyLarge)
                Text(
                    rule.json,
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(bottom = 12.dp),
                )
            }
            Quiet("Shown as the Rust core normalized them.")
        }
    }
}

@Composable
private fun MinutesField(value: String, onChange: (String) -> Unit) {
    OutlinedTextField(
        value = value,
        onValueChange = { onChange(it.filter(Char::isDigit).take(4)) },
        label = { Text("Minutes") },
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        modifier = Modifier.width(160.dp),
    )
}

@Composable
private fun AppPicker(apps: List<InstalledApp>, onCancel: () -> Unit, onPick: (InstalledApp) -> Unit) {
    Column {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Choose an app", Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
            TextButton(onClick = onCancel) { Text("Cancel") }
        }
        LazyColumn {
            items(apps, key = { it.app }) { app ->
                Column(
                    Modifier
                        .fillMaxWidth()
                        .clickable { onPick(app) }
                        .padding(vertical = 12.dp),
                ) {
                    Text(app.label, style = MaterialTheme.typography.bodyLarge)
                    Quiet(app.app)
                }
            }
        }
    }
}
