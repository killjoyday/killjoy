package dev.mast.app.ui

import android.content.Context
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.mast.app.core.Action
import dev.mast.app.core.Decision
import dev.mast.app.platform.Apps

/**
 * The block screen. It says what is blocked and why, and offers only a way
 * home (and, during a lock, the apps the lock allows). There is no way through.
 */
class BlockActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = goHome()
        })
        val app = intent.getStringExtra(EXTRA_APP)
        val rule = intent.getStringExtra(EXTRA_RULE) ?: "A rule"
        val action = intent.getStringExtra(EXTRA_ACTION)
        val until = intent.getLongExtra(EXTRA_UNTIL, 0).takeIf { it > 0 }
        val allowed = intent.getStringArrayExtra(EXTRA_ALLOWED).orEmpty().toList()
        setContent {
            MastTheme {
                BlockScreen(
                    what = app?.let { Apps.label(this, it) },
                    rule = rule,
                    lockedOut = action == "lock_out",
                    until = until,
                    allowed = allowed.map { it to Apps.label(this, it) },
                    onOpen = { openApp(it) },
                    onHome = { goHome() },
                )
            }
        }
    }

    private fun goHome() {
        startActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        finish()
    }

    private fun openApp(app: String) {
        packageManager.getLaunchIntentForPackage(app)?.let { startActivity(it) }
        finish()
    }

    companion object {
        private const val EXTRA_APP = "app"
        private const val EXTRA_RULE = "rule"
        private const val EXTRA_ACTION = "action"
        private const val EXTRA_UNTIL = "until"
        private const val EXTRA_ALLOWED = "allowed"

        /** [app] is null when the whole device is locked rather than one app blocked. */
        fun intent(context: Context, app: String?, restriction: Decision.Restricted): Intent =
            Intent(context, BlockActivity::class.java)
                .putExtra(EXTRA_APP, app)
                .putExtra(EXTRA_RULE, restriction.rule)
                .putExtra(EXTRA_ACTION, restriction.action.name)
                .putExtra(EXTRA_UNTIL, restriction.until ?: 0L)
                .putExtra(
                    EXTRA_ALLOWED,
                    (restriction.action as? Action.LockOut)?.allow.orEmpty().toTypedArray(),
                )
    }
}

@Composable
private fun BlockScreen(
    what: String?,
    rule: String,
    lockedOut: Boolean,
    until: Long?,
    allowed: List<Pair<String, String>>,
    onOpen: (String) -> Unit,
    onHome: () -> Unit,
) {
    val now = rememberNow()
    Column(
        Modifier
            .fillMaxSize()
            .background(MaterialTheme.colorScheme.background)
            .safeDrawingPadding()
            .padding(horizontal = 32.dp, vertical = 48.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            when {
                lockedOut -> "This phone is locked"
                what != null -> "$what is blocked"
                else -> "Blocked"
            },
            style = MaterialTheme.typography.headlineMedium,
        )
        Quiet(if (lockedOut) "$rule is in force." else "$rule applies to this app.")
        until?.let {
            val left = it - now
            Quiet(if (left > 0) "Until ${formatClock(it)}, ${formatDuration(left)} from now." else "This lock has ended.")
        }
        Spacer(Modifier.height(24.dp))
        if (lockedOut && allowed.isNotEmpty()) {
            Quiet("Allowed during the lock:")
            for ((app, label) in allowed) {
                TextButton(onClick = { onOpen(app) }) { Text(label) }
            }
            Spacer(Modifier.height(12.dp))
        }
        OutlinedButton(onClick = onHome) { Text("Go home") }
    }
}
