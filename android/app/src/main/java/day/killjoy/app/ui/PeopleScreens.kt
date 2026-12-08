package day.killjoy.app.ui

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import day.killjoy.app.core.Killjoy
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * On a root device: adds a person to the account. It shows an invitation
 * code; the new person enters it on their first device ("Join as a new
 * person"), which answers with a grant their new person key signed; then this
 * screen admits that device.
 */
@Composable
fun InvitePersonScreen(nav: Nav) {
    val scope = rememberCoroutineScope()
    var code by rememberSaveable { mutableStateOf<String?>(null) }
    var expiresAt by rememberSaveable { mutableStateOf(0L) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    // Not saveable, as on the link screen: a later visit opens on a new invitation.
    var admitted by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<String?>(null) }
    val now = rememberNow(1_000)

    fun invite() {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { Killjoy.device.invitePerson() } }
            busy = false
            result.onSuccess {
                code = it.code
                expiresAt = it.expiresAt
            }.onFailure { error = AccountWords.friendlyError(it.message) }
        }
    }

    fun withdraw(invitation: String) {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { Killjoy.device.withdrawInvitation(invitation) } }
            busy = false
            result.onSuccess {
                code = null
                notice = if (it.withdrawn) {
                    "Invitation withdrawn. The code is no longer valid."
                } else {
                    "Withdrawn locally. Couldn't reach the relay to close the code, but nobody can join without your approval."
                }
            }.onFailure { error = AccountWords.friendlyError(it.message) }
        }
    }

    fun admit(invitation: String) {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { Killjoy.device.admitPerson(invitation) } }
            busy = false
            result.onSuccess {
                Killjoy.rulesChanged()
                admitted = it.name.ifBlank { "Their device" }
            }.onFailure { error = AccountWords.friendlyError(it.message) }
        }
    }

    admitted?.let { name ->
        Page(title = "Person added", footer = { PrimaryButton("Done") { nav.back() } }) {
            Text("$name is now on your account as a new person's device.", style = KilljoyType.sentence, color = colors.ink)
            Gap(12.dp)
            Text(
                "Their rules and usage stay separate from yours. You can see their device under Devices, apps, and agents.",
                style = KilljoyType.body,
                color = colors.fog,
            )
        }
        return
    }

    val invitation = code
    if (invitation == null) {
        Page(
            title = "Add a person",
            onBack = nav::back,
            footer = {
                error?.let { Text(it, style = KilljoyType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
                PrimaryButton(if (busy) "Creating code…" else "Get invitation code", enabled = !busy, onClick = ::invite)
            },
        ) {
            Text(
                "Add someone else (such as a partner or child) to this account with their own rules and usage. Share the code with them, then admit their device here.",
                style = KilljoyType.body,
                color = colors.fog,
            )
            Gap(12.dp)
            Quiet("To add another device of your own, use \"Link device, app, or agent\" instead.")
            notice?.let {
                Gap(16.dp)
                Text(it, style = KilljoyType.body, color = colors.ink)
            }
        }
        return
    }

    val left = (expiresAt - now).coerceAtLeast(0L)
    Page(
        title = "Invitation code",
        onBack = nav::back,
        footer = {
            error?.let { Text(it, style = KilljoyType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
            if (left > 0L) {
                PrimaryButton(if (busy) "Admitting…" else "Admit person", enabled = !busy) { admit(invitation) }
                TextAction("Withdraw invitation", color = colors.fog) { if (!busy) withdraw(invitation) }
            } else {
                PrimaryButton(if (busy) "Creating code…" else "Get new code", enabled = !busy, onClick = ::invite)
            }
        },
    ) {
        Text(
            "Have them open Killjoy, choose \"Join as a new person\" (or run killjoy pair join), and enter this code:",
            style = KilljoyType.body,
            color = colors.fog,
        )
        Gap(28.dp)
        val formatted = AccountWords.formatPairingCode(invitation)
        Text(
            formatted,
            style = KilljoyType.headline.copy(fontSize = 34.sp, lineHeight = 42.sp, letterSpacing = 1.sp),
            color = colors.ink,
            // Read out letter by letter rather than as words.
            modifier = Modifier.semantics { contentDescription = "Invitation code: " + formatted.toList().joinToString(" ") },
        )
        Gap(16.dp)
        Text(
            if (left > 0L) "Expires in ${timeLeft(left)}." else "Code expired.",
            style = KilljoyType.strong,
            color = if (left > 0L) colors.tide else colors.flare,
        )
        Gap(12.dp)
        Quiet("Tap \"Admit person\" once their device is waiting. Only share this code with the person you're inviting—withdraw it if shared by mistake.")
    }
}
