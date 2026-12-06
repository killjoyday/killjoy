package dev.mast.app.ui

import android.content.ActivityNotFoundException
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import dev.mast.app.platform.Requirement

/** Onboarding: each permission Mast needs, why, and a way to grant it. */
@Composable
fun SetupScreen() {
    val context = LocalContext.current
    rememberNow() // re-reads every permission each second, so returning from Settings shows the change
    val missing = Requirement.missing(context)
    Column(Modifier.verticalScroll(rememberScrollState())) {
        Text(
            if (missing.isEmpty()) "Everything Mast needs is granted." else "Mast needs ${missing.size} more permissions.",
            style = MaterialTheme.typography.headlineSmall,
            modifier = Modifier.padding(top = 8.dp, bottom = 24.dp),
        )
        for (requirement in Requirement.entries) {
            val granted = requirement !in missing
            Row(
                Modifier.fillMaxWidth().padding(bottom = 24.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(requirement.title, style = MaterialTheme.typography.titleMedium)
                    Quiet(requirement.why)
                }
                if (granted) {
                    Text("Granted", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
                } else {
                    OutlinedButton(onClick = {
                        try {
                            context.startActivity(requirement.settingsIntent(context))
                        } catch (_: ActivityNotFoundException) {
                            context.startActivity(android.content.Intent(android.provider.Settings.ACTION_SETTINGS))
                        }
                    }) { Text("Open") }
                }
            }
        }
        Spacer(Modifier.height(24.dp))
    }
}
