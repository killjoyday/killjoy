package dev.mast.app.ui

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import dev.mast.app.platform.MastService
import dev.mast.app.platform.Requirement

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        MastService.start(this)
        setContent { MastTheme { MastScreens() } }
    }
}

private enum class Screen(val title: String) { Setup("Setup"), Status("Status"), Rules("Rules") }

@Composable
private fun MastScreens() {
    val context = LocalContext.current
    // Opens on setup until everything is granted, then on status.
    var screen by rememberSaveable {
        mutableStateOf(if (Requirement.missing(context).isEmpty()) Screen.Status else Screen.Setup)
    }
    Column(
        Modifier
            .fillMaxSize()
            .background(MaterialTheme.colorScheme.background)
            .safeDrawingPadding()
            .padding(horizontal = 24.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp), modifier = Modifier.padding(vertical = 8.dp)) {
            for (entry in Screen.entries) {
                TextButton(onClick = { screen = entry }) {
                    Text(
                        entry.title,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = if (entry == screen) FontWeight.SemiBold else FontWeight.Normal,
                        color = if (entry == screen) {
                            MaterialTheme.colorScheme.onBackground
                        } else {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        },
                    )
                }
            }
        }
        when (screen) {
            Screen.Setup -> SetupScreen()
            Screen.Status -> StatusScreen()
            Screen.Rules -> RulesScreen()
        }
    }
}
