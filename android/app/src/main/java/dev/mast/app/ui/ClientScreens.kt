package dev.mast.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import dev.mast.app.core.Mast
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.mast_ffi.DeviceInfoView
import uniffi.mast_ffi.DeviceStatus
import uniffi.mast_ffi.PairingPreviewView
import uniffi.mast_ffi.dataWords
import uniffi.mast_ffi.describeGrant

private class ClientsData(val status: DeviceStatus, val clients: List<DeviceInfoView>, val canInvite: Boolean = false)

/** Whether a client can't act any more because it was removed, or because its access ran out. */
private fun DeviceInfoView.endedBy(now: Long): String? = when {
    valid -> null
    expiresAt?.let { it <= now } == true -> "Expired"
    else -> "Removed"
}

/** The devices, apps and agents on the account, each with what it may do. */
@Composable
fun DevicesScreen(nav: Nav) {
    val revision by Mast.revision.collectAsState()
    val data = rememberPolled(4_000, revision) {
        ClientsData(Mast.device.status(), Mast.device.devices(), Mast.device.canInvitePerson())
    }
    val now = rememberNow(15_000)

    Page(
        title = "Devices, apps and agents",
        onBack = nav::back,
        footer = data?.takeIf { it.status.account != null && !it.status.removed }?.let {
            { PrimaryButton("Link a device, app or agent") { nav.go(Route.AdmitDevice) } }
        },
    ) {
        if (data == null) return@Page
        val status = data.status
        val account = status.account

        if (account == null) {
            Text(
                "Only this phone is here. Link an account so your rules and daily limits count across all of your devices.",
                style = MastType.body,
                color = colors.fog,
            )
            Gap(20.dp)
            PrimaryButton("Join an existing account") { nav.go(Route.JoinAccount) }
            Gap(6.dp)
            TextAction("Create a new account") { nav.go(Route.CreateAccount) }
            TextAction("Join someone's account as a new person") { nav.go(Route.JoinAsPerson) }
            return@Page
        }

        if (status.removed) {
            RemovedDeviceNotice(onRejoin = { nav.go(Route.JoinAccount) }, onJoinAsPerson = { nav.go(Route.JoinAsPerson) })
            Gap(20.dp)
        } else {
            val (syncLabel, tone) = AccountWords.syncState(status, now)
            Fact("Sync", syncLabel, toneColor(tone))
            Fact("Relay", AccountWords.relayHost(account.relay))
            if (!account.connected && status.relayError != null) {
                Gap(4.dp)
                Text(AccountWords.friendlyError(status.relayError), style = MastType.small, color = colors.flare)
            }
            Gap(8.dp)
            Divider()
        }

        val current = data.clients.filter { it.valid }
        val me = status.personId
        // Devices by whose they are; apps and agents say whose when it isn't yours.
        val people = People.groups(me, data.clients)
        for (person in people) {
            Heading(person.heading, Modifier.semantics { heading() })
            for (client in person.devices) ClientRow(client, now, null) { nav.go(Route.DeviceDetail(client.id)) }
        }
        if (data.canInvite && !status.removed) {
            TextAction("Add a person") { nav.go(Route.InvitePerson) }
        }
        val groups = listOf(
            "Apps" to current.filter { it.kind == "app" },
            "Agents" to current.filter { it.kind == "agent" },
            "Removed and expired" to data.clients.filter { !it.valid },
        )
        for ((name, group) in groups) {
            if (group.isEmpty()) continue
            Heading(name, Modifier.semantics { heading() })
            for (client in group) {
                val whose = if (client.personId == me) null else People.owner(me, client, data.clients)
                ClientRow(client, now, whose) { nav.go(Route.DeviceDetail(client.id)) }
            }
        }
        if (current.none { it.kind != "device" }) {
            Gap(12.dp)
            Quiet("Apps and agents you link appear here with what each may do. An agent can only suggest changes unless you let it do more.")
        }
    }
}

@Composable
internal fun toneColor(tone: SyncTone) = when (tone) {
    SyncTone.Quiet -> colors.fog
    SyncTone.Active -> colors.tide
    SyncTone.Warn -> colors.brass
    SyncTone.Alert -> colors.flare
}

@Composable
private fun ClientRow(client: DeviceInfoView, now: Long, whose: String?, onClick: () -> Unit) {
    val ended = client.endedBy(now)
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(
                client.name.ifBlank { client.id },
                style = MastType.strong,
                color = if (ended == null) colors.ink else colors.fog,
                modifier = Modifier.weight(1f),
            )
            val tag = when {
                ended != null -> "$ended ${Grants.kindName(client.kind).lowercase()}"
                client.thisDevice -> "This phone"
                else -> Grants.kindName(client.kind)
            }
            Text(
                tag,
                style = MastType.small,
                color = when {
                    ended != null -> colors.flare
                    client.thisDevice -> colors.tide
                    else -> colors.fog
                },
            )
        }
        when {
            ended == "Expired" -> Quiet("Its access ended ${dayAndDate(client.expiresAt ?: now, now).replaceFirstChar(Char::lowercase)}.")
            ended != null -> Quiet("It can no longer read or change anything on your account.")
            client.kind == "device" -> {
                Quiet(AccountWords.capabilitiesLine(client.capabilities))
                if (!client.thisDevice) Quiet("Last seen ${AccountWords.lastSeen(client.lastHeartbeat, now).lowercase()}")
            }
            else -> {
                whose?.let { Quiet("$it ${Grants.kindName(client.kind).lowercase()}") }
                client.access?.let { Text(it, style = MastType.small, color = colors.ink) }
                client.expiresAt?.let { Quiet(Grants.expiryWords(it, now)) }
            }
        }
    }
}

/** One client's details, what it may do, and hold-to-remove for anything but this phone. */
@Composable
fun DeviceDetailScreen(nav: Nav, deviceId: String) {
    val revision by Mast.revision.collectAsState()
    val data = rememberPolled(4_000, revision, deviceId) { ClientsData(Mast.device.status(), Mast.device.devices()) }
    val now = rememberNow(15_000)
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    Page(onBack = nav::back) {
        if (data == null) return@Page
        val client = data.clients.firstOrNull { it.id == deviceId }
        if (client == null) {
            Text("Not found", style = MastType.headline, color = colors.ink, modifier = Modifier.padding(top = 4.dp, bottom = 12.dp))
            Quiet("Nothing with this id is on the account.")
            return@Page
        }
        val status = data.status
        val mine = client.personId == status.personId
        val kind = Grants.kindName(client.kind).lowercase()
        val ended = client.endedBy(now)
        Text(client.name.ifBlank { client.id }, style = MastType.headline, color = colors.ink, modifier = Modifier.padding(top = 4.dp, bottom = 6.dp))
        Text(
            when {
                ended == "Expired" -> "An $kind whose access has ended."
                ended != null -> "Removed from this account."
                client.thisDevice -> "This phone."
                client.kind == "device" && !mine -> "${People.owner(status.personId, client, data.clients)} device on your account."
                client.kind == "device" -> "A device on your account."
                else -> "An $kind on your account."
            }.replace("An device", "A device"),
            style = MastType.body,
            color = if (ended != null) colors.flare else colors.fog,
        )

        Heading("What it may do")
        Text(
            client.access ?: if (client.kind == "device") "Full device access." else "Its access isn't known on this phone yet.",
            style = MastType.body,
            color = if (ended == null) colors.ink else colors.fog,
        )
        if (client.kind != "device" || client.expiresAt != null) {
            Gap(6.dp)
            Quiet(Grants.expiryWords(client.expiresAt, now))
        }
        if (client.kind == "device" && ended == null && !mine) {
            Gap(6.dp)
            Quiet("It acts for another person on the account: their rules and usage are their own, and it can't speak for you.")
        } else if (client.kind == "device" && ended == null) {
            Gap(6.dp)
            Quiet("Every device on your account is an equal: it can read your usage and rules, add rules, ask to remove them on their own terms, and link or remove other devices.")
        }

        Gap(16.dp)
        Divider()
        Gap(8.dp)
        Fact("Status", ended ?: "Active", if (ended == null) colors.fog else colors.flare)
        Fact("Whose", People.owner(status.personId, client, data.clients))
        if (client.kind == "device") Fact("Last seen", AccountWords.lastSeen(client.lastHeartbeat, now))
        client.capabilities?.let { caps ->
            Fact("Platform", AccountWords.platformName(caps.platform))
            Fact("Observes", if (caps.observe.isEmpty()) "Nothing" else AccountWords.observeWords(caps.observe).replaceFirstChar(Char::uppercase))
            Fact("Enforces", if (caps.enforce.isEmpty()) "Nothing" else AccountWords.actionWords(caps.enforce).replaceFirstChar(Char::uppercase))
        }
        Fact("Id", client.id.take(12) + "…")
        Gap(8.dp)
        Divider()

        val canRemove = !client.thisDevice && client.valid && status.account != null && !status.removed
        if (canRemove && !client.canRemove) {
            Gap(20.dp)
            Quiet("${client.name.ifBlank { "This device" }} made this account, so this phone can't remove it.")
        } else if (canRemove) {
            Heading(if (client.kind == "device") "Remove this device" else "Remove this $kind")
            Text(
                if (client.kind == "device") {
                    "Removing ${client.name} revokes its access at once. The relay stops accepting its events, stream keys are rotated for your remaining devices, and it will stop syncing."
                } else {
                    "Removing ${client.name} revokes its access at once. It can no longer read anything new or send events, and rules it already added stay until they are removed on their own terms."
                },
                style = MastType.body,
                color = colors.ink,
            )
            error?.let {
                Gap(10.dp)
                Text(it, style = MastType.small, color = colors.flare)
            }
            Gap(16.dp)
            HoldButton(text = if (busy) "Removing…" else "Hold to remove", enabled = !busy) {
                busy = true
                error = null
                scope.launch {
                    val result = withContext(Dispatchers.IO) { runCatching { Mast.device.revokeDevice(client.id) } }
                    busy = false
                    result.onSuccess {
                        Mast.rulesChanged()
                        nav.back()
                    }.onFailure { problem -> error = AccountWords.friendlyError(problem.message) }
                }
            }
        } else if (client.thisDevice && client.valid && status.account != null && !status.removed) {
            Gap(20.dp)
            Quiet("A device can't remove itself. To remove this phone from the account, remove it from another linked device.")
        }
    }
}

/**
 * Admits whatever is showing a pairing code: first reads who it is, then for
 * a device links it with full access, and for an app or agent asks exactly
 * what it may do and says so in words before anything is allowed.
 */
@Composable
fun AdmitScreen(nav: Nav) {
    val scope = rememberCoroutineScope()
    var code by remember { mutableStateOf("") }
    var preview by remember { mutableStateOf<PairingPreviewView?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    // Not saveable: a later visit to this screen at the same depth would
    // otherwise open on the last result.
    var linked by remember { mutableStateOf<Pair<String, String>?>(null) }

    linked?.let { (name, kind) ->
        Page(title = "Linked", footer = { PrimaryButton("Done") { nav.back() } }) {
            Text("$name is now on your account.", style = MastType.sentence, color = colors.ink)
            Gap(12.dp)
            Text(
                if (kind == "device") {
                    "Keys have been shared with it. Its rules and usage will appear here as soon as it finishes syncing."
                } else {
                    "It can do what you allowed and nothing more. You can see or remove its access at any time under Devices, apps and agents."
                },
                style = MastType.body,
                color = colors.fog,
            )
        }
        return
    }

    val cleaned = AccountWords.cleanPairingCode(code)
    val found = preview
    if (found == null) {
        Page(
            title = "Link a device, app or agent",
            onBack = nav::back,
            footer = {
                error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
                PrimaryButton(if (busy) "Looking up the code…" else "Continue", enabled = !busy && AccountWords.isCompletePairingCode(cleaned)) {
                    busy = true
                    error = null
                    scope.launch {
                        val result = withContext(Dispatchers.IO) { runCatching { Mast.device.inspectPairing(cleaned) } }
                        busy = false
                        result.onSuccess { preview = it }.onFailure { error = AccountWords.friendlyError(it.message) }
                    }
                }
            },
        ) {
            Text("Enter the code it shows. You'll see what it is before anything is allowed.", style = MastType.body, color = colors.fog)
            Gap(16.dp)
            OutlinedTextField(
                value = code,
                onValueChange = { code = it.take(24); error = null },
                label = { Text("Pairing code") },
                placeholder = { Text("xxxx-xxxx-xxxx-xxxx", color = colors.fog) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false, imeAction = ImeAction.Done),
                modifier = Modifier.fillMaxWidth(),
            )
        }
        return
    }

    val name = found.name.ifBlank { "Unnamed ${found.kind}" }
    if (found.kind == "device") {
        Page(
            title = "Link $name",
            onBack = { preview = null },
            footer = {
                error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
                PrimaryButton(if (busy) "Linking…" else "Link this device", enabled = !busy) {
                    busy = true
                    error = null
                    scope.launch {
                        val result = withContext(Dispatchers.IO) { runCatching { Mast.device.acceptPairing(cleaned) } }
                        busy = false
                        result.onSuccess {
                            Mast.rulesChanged()
                            linked = it.name.ifBlank { name } to "device"
                        }.onFailure { error = AccountWords.friendlyError(it.message) }
                    }
                }
            },
        ) {
            Quiet("A device · ${found.clientId.take(12)}…")
            Heading("What this device will be able to do")
            Text(
                "Every device on your account is an equal. Once linked, it will be able to read your usage and rules, add new rules, ask to remove rules on their own terms, and link or remove other devices.",
                style = MastType.body,
                color = colors.ink,
            )
        }
        return
    }

    GrantScreen(found, name, busy, error, onBack = { preview = null }) { draft ->
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { Mast.device.admitClient(cleaned, found.kind, draft.choice(System.currentTimeMillis())) }
            }
            busy = false
            result.onSuccess {
                Mast.rulesChanged()
                linked = it.name.ifBlank { name } to found.kind
            }.onFailure {
                // The node's refusal, as it gave it.
                error = it.message ?: "Something went wrong."
            }
        }
    }
}

/** What an app or agent may do: a preset, its details, an expiry, and the whole of it in words. */
@Composable
private fun GrantScreen(
    found: PairingPreviewView,
    name: String,
    busy: Boolean,
    error: String?,
    onBack: () -> Unit,
    onAllow: (GrantDraft) -> Unit,
) {
    val kind = found.kind
    val presets = Grants.presetsFor(kind)
    var draft by remember(found.clientId) { mutableStateOf(presets.first().draft) }
    var details by rememberSaveable { mutableStateOf(false) }
    val now = rememberNow(60_000)
    val statement = remember(draft, kind) {
        runCatching { describeGrant(kind, draft.choice(now)) }.getOrElse { it.message ?: "" }
    }
    val matched = Grants.matching(kind, draft)

    Page(
        title = "Link $name",
        onBack = onBack,
        footer = {
            error?.let { Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 12.dp)) }
            PrimaryButton(if (busy) "Linking…" else "Allow this ${kind}", enabled = !busy) { onAllow(draft) }
        },
    ) {
        Quiet("${if (kind == "agent") "An agent" else "An app"} · ${found.clientId.take(12)}…")
        Gap(8.dp)
        Text(
            if (kind == "agent") {
                "An agent can read what you let it and suggest changes for you to accept. Give it more only if you want it to act without asking."
            } else {
                "An app can send its own events and suggest changes. Give it more only if it needs it."
            },
            style = MastType.body,
            color = colors.fog,
        )

        Heading("Access", Modifier.semantics { heading() })
        for (preset in presets) {
            val words = remember(preset, kind) { runCatching { describeGrant(kind, preset.draft.choice(now)) }.getOrDefault("") }
            val ends = preset.draft.expiry.ms?.let { " Ends after ${preset.draft.expiry.label}." }.orEmpty()
            Option(preset.label, words + ends, selected = matched == preset, onClick = { draft = preset.draft })
        }
        if (matched == null) Option("Your own choice", "Set in the details below.", selected = true, onClick = { details = true })

        TextAction(if (details) "Hide details" else "Details") { details = !details }
        if (details) {
            Text("It may read", style = MastType.strong, color = colors.ink, modifier = Modifier.padding(top = 8.dp, bottom = 4.dp))
            for (data in dataKinds) {
                val label = remember(data) { runCatching { dataWords(data) }.getOrDefault(data) }
                Check(label.replaceFirstChar(Char::uppercase), data in draft.read) { on ->
                    draft = draft.copy(read = if (on) draft.read + data else draft.read - data)
                }
            }
            Text("It may change", style = MastType.strong, color = colors.ink, modifier = Modifier.padding(top = 16.dp, bottom = 4.dp))
            Check("Add blocks", draft.addBlock) { draft = draft.copy(addBlock = it) }
            if (draft.addBlock) {
                Quiet("The longest its blocks may take to remove", Modifier.padding(start = 32.dp, top = 2.dp, bottom = 8.dp))
                ChipRow(Modifier.padding(start = 32.dp, bottom = 8.dp)) {
                    for (cap in BlockCap.entries) Chip(cap.label, draft.blockCap == cap) { draft = draft.copy(blockCap = cap) }
                }
            }
            Check("Add allows", draft.addAllow) { draft = draft.copy(addAllow = it) }
            Check("Start removing rules", draft.retire) { draft = draft.copy(retire = it) }
            Quiet("Rules still take their own time to remove, whoever asks.", Modifier.padding(top = 4.dp))
        }

        Heading("Access ends")
        ChipRow {
            for (expiry in Expiry.entries) {
                Chip(if (expiry == Expiry.Never) "Never" else "After ${expiry.label}", draft.expiry == expiry) { draft = draft.copy(expiry = expiry) }
            }
        }

        Gap(20.dp)
        Divider()
        Heading("What $name may do")
        Text(statement, style = MastType.sentence, color = colors.ink)
        Gap(8.dp)
        Text(Grants.expiryWords(draft.expiry.ms?.let { now + it }, now), style = MastType.body, color = colors.ink)
        Gap(8.dp)
        Quiet("Nothing is allowed until you tap Allow. You can remove its access later from Devices, apps and agents.")
    }
}

/** A choice that is on or off, read by TalkBack as a checkbox. */
@Composable
fun Check(title: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .toggleable(value = checked, role = Role.Checkbox, onValueChange = onChange)
            // A node with no children gets the checkbox's class, so TalkBack names the role.
            .clearAndSetSemantics { contentDescription = title }
            .padding(vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val shape = RoundedCornerShape(4.dp)
        Box(
            Modifier
                .size(18.dp)
                .border(2.dp, if (checked) colors.tide else colors.fog, shape)
                .then(if (checked) Modifier.padding(4.dp).background(colors.tide, shape) else Modifier),
        )
        Text(title, style = MastType.body, color = colors.ink, modifier = Modifier.weight(1f))
    }
}
