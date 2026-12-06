package dev.mast.app.ui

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
import dev.mast.app.core.Mast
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
            val result = withContext(Dispatchers.IO) { runCatching { Mast.device.invitePerson() } }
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
            val result = withContext(Dispatchers.IO) { runCatching { Mast.device.withdrawInvitation(invitation) } }
            busy = false
            result.onSuccess {
                code = null
                notice = if (it.withdrawn) {
                    "Withdrawn. The code no longer works, and nobody joins with it."
                } else {
                    "Withdrawn on this phone. The relay couldn't be reached to close the code, but nobody is admitted without you."
                }
            }.onFailure { error = AccountWords.friendlyError(it.message) }
        }
    }

    fun admit(invitation: String) {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { Mast.device.admitPerson(invitation) } }
            busy = false
            result.onSuccess {
                Mast.rulesChanged()
                admitted = it.name.ifBlank { "Their device" }
            }.onFailure { error = AccountWords.friendlyError(it.message) }
        }
    }

    admitted?.let { name ->
        Page(title = "Added", footer = { PrimaryButton("Done") { nav.back() } }) {
            Text("$name is on your account, as a new person's first device.", style = MastType.sentence, color = colors.ink)
            Gap(12.dp)
            Text(
                "Their rules and usage are their own. Their device appears under Devices, apps and agents, listed apart from yours.",
                style = MastType.body,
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
                error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
                PrimaryButton(if (busy) "Making a code…" else "Get an invitation code", enabled = !busy, onClick = ::invite)
            },
        ) {
            Text(
                "Adds someone else to this account, such as a partner or a child, with their own rules and usage. You'll get a code to give them; they enter it on their phone, and then you admit them here.",
                style = MastType.body,
                color = colors.fog,
            )
            Gap(12.dp)
            Quiet("To link another device of your own, use \"Link a device, app or agent\" instead.")
            notice?.let {
                Gap(16.dp)
                Text(it, style = MastType.body, color = colors.ink)
            }
        }
        return
    }

    val left = (expiresAt - now).coerceAtLeast(0L)
    Page(
        title = "Give them this code",
        onBack = nav::back,
        footer = {
            error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
            if (left > 0L) {
                PrimaryButton(if (busy) "Admitting…" else "Admit them", enabled = !busy) { admit(invitation) }
                TextAction("Withdraw this invitation", color = colors.fog) { if (!busy) withdraw(invitation) }
            } else {
                PrimaryButton(if (busy) "Making a code…" else "Get a new code", enabled = !busy, onClick = ::invite)
            }
        },
    ) {
        Text(
            "On their phone, they open Mast and choose \"Join as a new person\" (on a computer, mast pair join) and enter this code:",
            style = MastType.body,
            color = colors.fog,
        )
        Gap(28.dp)
        val formatted = AccountWords.formatPairingCode(invitation)
        Text(
            formatted,
            style = MastType.headline.copy(fontSize = 34.sp, lineHeight = 42.sp, letterSpacing = 1.sp),
            color = colors.ink,
            // Read out letter by letter rather than as words.
            modifier = Modifier.semantics { contentDescription = "Invitation code: " + formatted.toList().joinToString(" ") },
        )
        Gap(16.dp)
        Text(
            if (left > 0L) "Expires in ${timeLeft(left)}." else "This code has expired.",
            style = MastType.strong,
            color = if (left > 0L) colors.tide else colors.flare,
        )
        Gap(12.dp)
        Quiet("Once their phone says it's waiting to be admitted, choose Admit them. The code lets whoever has it ask to join, so give it only to them. If it went to the wrong person, withdraw it.")
    }
}
