package day.killjoy.app.ui

import android.Manifest
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DatePicker
import androidx.compose.material3.DatePickerDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SelectableDates
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TimePicker
import androidx.compose.material3.rememberDatePickerState
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import day.killjoy.app.BuildCapabilities
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.Apps
import day.killjoy.app.platform.ContextObserver
import day.killjoy.app.platform.InstalledApp
import day.killjoy.app.platform.Requirement
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import uniffi.killjoy_ffi.DeviceException
import uniffi.killjoy_ffi.DeviceInfoView
import uniffi.killjoy_ffi.DraftAction
import uniffi.killjoy_ffi.DraftDevice
import uniffi.killjoy_ffi.DraftFocus
import uniffi.killjoy_ffi.DraftNetwork
import uniffi.killjoy_ffi.DraftPlace
import uniffi.killjoy_ffi.DraftSchedule
import uniffi.killjoy_ffi.ExitHow
import uniffi.killjoy_ffi.Limit
import uniffi.killjoy_ffi.Per
import uniffi.killjoy_ffi.PlaceView
import uniffi.killjoy_ffi.PlaceZoneInput
import uniffi.killjoy_ffi.RuleDraft
import uniffi.killjoy_ffi.siteOf

internal fun unknownCondition(allow: Boolean): String =
    if (allow) "This exception won’t apply while Killjoy can’t check this condition."
    else "Killjoy will treat this condition as met until it can check again."

/** Which list of apps the picker is filling in. */
private enum class Picking { Covered, StillOpen, Earners }

/**
 * The rule editor. The sentence at the top is the rule as it stands, and
 * changes as choices are made; the core checks the rule on every change and
 * its own words are shown when something is missing.
 */
@Composable
fun RuleEditor(nav: Nav, start: Route.Editor) {
    val context = LocalContext.current
    var draft by start.currentDraft
    var exitOpen by rememberSaveable { mutableStateOf(false) }
    var scopeOpen by rememberSaveable { mutableStateOf(false) }
    var actionOpen by rememberSaveable { mutableStateOf(draft.action !is DraftAction.Block) }
    // A one-off rule's length. Its end is worked out from this when the rule starts.
    var forMinutes by rememberSaveable { mutableStateOf(start.forMinutes) }
    var picking by remember { mutableStateOf<Picking?>(null) }
    var showJson by rememberSaveable { mutableStateOf(false) }
    val now = rememberNow(10_000)
    val revision by Killjoy.revision.collectAsState()
    val editorMeta = rememberPolled(4_000, revision) {
        val devices = runCatching { Killjoy.device.devices().filter { it.valid && it.kind == "device" } }.getOrDefault(emptyList())
        val places = runCatching { Killjoy.device.places() }.getOrDefault(emptyList())
        val meId = devices.firstOrNull { it.thisDevice }?.id ?: runCatching { Killjoy.device.status().deviceId }.getOrNull()
        EditorMeta(devices = devices, places = places, thisDeviceId = meId)
    }
    val linkedDevices = editorMeta?.devices.orEmpty()
    val savedPlaces = editorMeta?.places.orEmpty()
    val thisDeviceId = editorMeta?.thisDeviceId
    val words = remember(linkedDevices, thisDeviceId) {
        val byId = linkedDevices.associate { it.id to it.name.ifBlank { it.id.take(10) } }
        RuleWords(deviceName = { byId[it] }, thisDeviceId = thisDeviceId) { Apps.label(context, it) }
    }
    // If the user jumped out to Places to create their first place and came back, select it automatically.
    LaunchedEffect(savedPlaces) {
        val place = draft.onlyPlace
        if (place != null && place.name.isBlank() && savedPlaces.isNotEmpty()) {
            draft = draft.copy(onlyPlace = place.copy(name = savedPlaces.first().name))
        }
    }

    val allow = draft.allow
    val lock = draft.action as? DraftAction.LockOut
    val built = draft.copy(until = forMinutes?.let { now + it * 60_000L })
    val checked = remember(built) {
        try {
            Result.success(Killjoy.device.preview(built, now))
        } catch (problem: DeviceException) {
            Result.failure(problem)
        }
    }
    val problem = checked.exceptionOrNull()?.message

    var startError by remember(draft, forMinutes) { mutableStateOf<String?>(null) }
    val earn = draft.exit?.how as? ExitHow.Earn
    // Kept here so that coming back from the app picker lands where it was left.
    val scroll = rememberScrollState()
    picking?.let { which ->
        AppPicker(
            title = when {
                which == Picking.StillOpen -> "Allowed during lock"
                which == Picking.Earners -> "Earning apps"
                draft.everythingExcept -> "Everything except"
                allow -> "Always allowed"
                else -> "Apps and sites"
            },
            apps = when (which) {
                Picking.Covered -> draft.apps
                Picking.StillOpen -> lock?.allow.orEmpty()
                Picking.Earners -> earn?.apps.orEmpty()
            },
            categories = when (which) {
                Picking.Covered -> draft.categories
                Picking.StillOpen -> null
                Picking.Earners -> earn?.categories.orEmpty()
            },
            // Sites are for what a rule covers. A lock's list and what earns a way through are apps.
            sites = draft.sites.takeIf { which == Picking.Covered },
            onDone = { apps, categories, sites ->
                draft = when (which) {
                    Picking.Covered -> draft.copy(apps = apps, categories = categories, sites = sites)
                    Picking.StillOpen -> draft.copy(action = (lock ?: DraftAction.LockOut(emptyList(), true)).copy(allow = apps))
                    Picking.Earners -> draft.copy(exit = draft.exit?.copy(how = (earn ?: ExitHow.Earn(emptyList(), emptyList(), 30u)).copy(apps = apps, categories = categories)))
                }
                picking = null
            },
        )
        return
    }
    val severalDevices = linkedDevices.size > 1

    /** Starts the rule and returns its id, keeping the choices in place if saving fails. */
    fun begin(): String? {
        val at = System.currentTimeMillis()
        val id = try {
            Killjoy.device.addRule(draft.copy(until = forMinutes?.let { at + it * 60_000L }), at)
        } catch (error: DeviceException) {
            startError = "Couldn’t start this rule. " + (error.message?.takeIf { it.isNotBlank() } ?: "Try again.")
            return null
        }
        Killjoy.rulesChanged()
        KilljoyApp.enforcer.recheck(at)
        return id
    }

    fun open(id: String) = nav.reset(Route.Rules, Route.Rule(id))

    Page(
        onBack = nav::back,
        scrollState = scroll,
        header = {
            // Keep the controls reachable with large text or a long list of targets.
            val maxHeight = LocalConfiguration.current.screenHeightDp.dp / 4
            Column(Modifier.heightIn(max = maxHeight).verticalScroll(rememberScrollState())) {
                // The rule as it stands, kept in view while the choices below change it.
                Quiet(start.heading, Modifier.padding(top = 4.dp, bottom = 6.dp))
                Text(words.sentence(built, now), style = KilljoyType.sentence, color = colors.ink)
                Text(
                    problem ?: words.removal(built, now),
                    style = KilljoyType.small,
                    color = if (problem != null) colors.pink else colors.soft,
                    modifier = Modifier.padding(top = 6.dp),
                )
            }
        },
        footer = {
            startError?.let { ErrorText(it, Modifier.padding(bottom = 8.dp)) }
            // Anything that can't be undone at once takes a deliberate hold to start.
            val binding = !allow && (draft.retireDelayMs > 0uL || forMinutes != null || draft.keepUntil != null)
            if (binding) {
                StartRuleButton(enabled = problem == null) { begin()?.let { id -> { open(id) } } }
            } else {
                PrimaryButton("Start rule", enabled = problem == null) { begin()?.let(::open) }
            }
        },
    ) {
        if (lock != null) {
            Text("Allowed during lock", style = KilljoyType.title, color = colors.ink, modifier = Modifier.padding(top = 20.dp, bottom = 10.dp))
            Chosen(lock.allow, emptyList(), "Calls and always-allowed apps only.") { picking = Picking.StillOpen }
            if (BuildCapabilities.deviceAdmin) {
                Toggle("Turn screen off", "Lock the screen when the rule starts.", lock.screenOff) { on ->
                    draft = draft.copy(action = lock.copy(screenOff = on))
                }
                if (lock.screenOff && !Requirement.DeviceAdmin.isGranted(context)) {
                    Quiet("To turn the screen off, enable device admin. Apps will still be blocked without it.")
                    TextAction("Enable device admin") { openSettings(context, Requirement.DeviceAdmin) }
                }
            } else if (lock.screenOff) {
                Quiet("This version blocks apps but can’t turn the screen off.")
            }
        } else {
            Text(if (allow) "Always allowed" else "Apps and sites", style = KilljoyType.title, color = colors.ink, modifier = Modifier.padding(top = 20.dp, bottom = 10.dp))
            if (!allow) {
                ChipRow {
                    Chip("Selected", !draft.everythingExcept) { draft = draft.copy(everythingExcept = false) }
                    Chip("Everything except", draft.everythingExcept) { draft = draft.copy(everythingExcept = true) }
                }
                Gap(8.dp)
            }
            Chosen(draft.apps, draft.categories, if (draft.everythingExcept) "No exceptions." else "None selected.", draft.sites) {
                picking = Picking.Covered
            }
        }

        Heading("When")
        if (!allow) {
            Toggle("Usage limit", "Block once a time, open, or pickup limit is reached.", draft.limit != null) { on ->
                draft = draft.copy(limit = if (on) Limit.Time(45u, Per.Day) else null)
            }
            draft.limit?.let { limit ->
                LimitControls(
                    limit, draft.limitHereOnly, draft.dayStarts.toInt(), severalDevices,
                    onHereOnly = { draft = draft.copy(limitHereOnly = it) },
                ) { draft = draft.copy(limit = it) }
            }
        }
        Toggle("Schedule", "Active during specific times and days.", draft.schedules.isNotEmpty()) { on ->
            draft = draft.copy(schedules = if (on) listOf(everyDay(9 * 60, 17 * 60)) else emptyList())
        }
        draft.schedules.forEachIndexed { index, schedule ->
            key(index) {
                if (index > 0) Quiet("Additional schedule", Modifier.padding(top = 4.dp))
                ScheduleControls(schedule) { changed ->
                    draft = draft.copy(schedules = draft.schedules.toMutableList().also { it[index] = changed })
                }
                if (draft.schedules.size > 1) {
                    TextAction("Remove schedule", color = colors.soft) {
                        draft = draft.copy(schedules = draft.schedules.filterIndexed { at, _ -> at != index })
                    }
                }
            }
        }
        if (draft.schedules.isNotEmpty() && draft.schedules.size < 6) {
            TextAction("Add schedule") { draft = draft.copy(schedules = draft.schedules + everyDay(18 * 60, 22 * 60)) }
        }
        if (!allow) {
            Toggle("Fixed duration", "Starts now and ends automatically. Can't be removed early.", forMinutes != null) { on ->
                forMinutes = if (on) 50 else null
            }
            forMinutes?.let { minutes -> LengthControls(minutes, now) { forMinutes = it } }
        }

        val scoped = draft.onlyPlace != null || draft.onlyNetwork != null ||
            draft.onlyFocus != null || draft.onlyDevice != null
        if (!scoped) {
            TextAction(if (scopeOpen) "Hide extra conditions" else "More conditions and devices") {
                scopeOpen = !scopeOpen
            }
        }
        if (scoped || scopeOpen) {
            ScopeControls(
                draft = draft,
                places = savedPlaces,
                devices = linkedDevices,
                thisDeviceId = thisDeviceId,
                severalDevices = severalDevices,
                onManagePlaces = { nav.go(Route.Places) },
                onChange = { draft = it },
            )
        }

        if (
            draft.limit == null &&
            draft.schedules.isEmpty() &&
            forMinutes == null &&
            !scoped
        ) {
            Quiet("With no conditions, this rule applies all the time.", Modifier.padding(top = 6.dp))
        }
        if (countsByDay(draft)) {
            DayStart(draft.dayStarts.toInt()) { draft = draft.copy(dayStarts = it.toUShort()) }
        }

        if (!allow) {
            Heading("What happens")
            val action = draft.action
            if (action is DraftAction.Block) {
                TextAction(if (actionOpen) "Keep blocking" else "Block access · Change action") {
                    actionOpen = !actionOpen
                }
            }
            if (actionOpen || action !is DraftAction.Block) {
                Option("Block", "Block access and return to the home screen.", action is DraftAction.Block, {
                    draft = draft.copy(action = DraftAction.Block(close = false))
                })
                Option("Pause first", "Show a short countdown before opening.", action is DraftAction.Wait, {
                    if (action !is DraftAction.Wait) draft = draft.copy(action = DraftAction.Wait(15u), exit = null)
                }) {
                    val seconds = (action as? DraftAction.Wait)?.seconds?.toInt() ?: 15
                    ChipRow {
                        for (choice in listOf(5, 10, 15, 30, 60, 120)) {
                            Chip(spokenShort(choice), seconds == choice) { draft = draft.copy(action = DraftAction.Wait(choice.toUInt())) }
                        }
                    }
                }
                Option("Ask for a reason", "Prompt for a reason before opening.", action is DraftAction.Intent, {
                    draft = draft.copy(action = DraftAction.Intent, exit = null)
                })
                Option("Notify only", "Show a notification without blocking.", action is DraftAction.Inform, {
                    draft = draft.copy(action = DraftAction.Inform, exit = null)
                })
                Option("Lock phone", "Block everything except calls and allowed apps.", action is DraftAction.LockOut, {
                    draft = draft.copy(action = DraftAction.LockOut(emptyList(), true), everythingExcept = true, apps = emptyList(), categories = emptyList(), sites = emptyList())
                })
                if (action is DraftAction.Other) Quiet("This rule uses \"${action.name}\", which isn't supported on Android.")
            }

            // Something that already lets you through has no use for a way through.
            if (action is DraftAction.Block || action is DraftAction.LockOut) {
                if (draft.exit == null && !exitOpen) {
                    Heading("Temporary unlocks")
                    Quiet("None. This choice is fixed once the rule starts.")
                    TextAction("Add a way to unlock") { exitOpen = true }
                } else {
                    ExitControls(draft.exit, onPickEarners = { picking = Picking.Earners }) {
                        draft = draft.copy(exit = it)
                        if (it == null) exitOpen = false
                    }
                    if (draft.exit == null) TextAction("Keep blocked") { exitOpen = false }
                }
            }

            if (forMinutes == null) {
                Heading("Notice required")
                Text(
                    "Once you request removal, the rule stays active for this long before ending.",
                    style = KilljoyType.small,
                    color = colors.soft,
                )
                Gap(12.dp)
                ChipRow {
                    for ((ms, name) in removalChoices) {
                        Chip(name, draft.retireDelayMs == ms) { draft = draft.copy(retireDelayMs = ms) }
                    }
                }
                Gap(8.dp)
                Toggle("Earliest removal date", "Keep the rule until at least this date.", draft.keepUntil != null) { on ->
                    draft = draft.copy(keepUntil = if (on) startOfDayIn(30, now) else null)
                }
                draft.keepUntil?.let { keep -> KeepUntilControls(keep, now) { draft = draft.copy(keepUntil = it) } }
            }
        }

        Gap(24.dp)
        OutlinedTextField(
            value = draft.name,
            onValueChange = { draft = draft.copy(name = it.take(60)) },
            label = { Text("Name") },
            placeholder = { Text(words.title(built.copy(name = ""), now), color = colors.soft) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Done),
            modifier = Modifier.fillMaxWidth(),
        )
        Gap(8.dp)
        TextAction(if (showJson) "Hide rule definition" else "View rule definition") { showJson = !showJson }
        if (showJson) {
            Text(
                checked.getOrNull() ?: problem.orEmpty(),
                style = KilljoyType.small.copy(fontFamily = FontFamily.Monospace, fontSize = 12.sp, lineHeight = 17.sp),
                color = colors.soft,
            )
        }
    }
}

private val removalChoices = listOf(
    0uL to "Immediate", 900_000uL to "15 min", 3_600_000uL to "1 hour", 86_400_000uL to "1 day",
    259_200_000uL to "3 days", 604_800_000uL to "7 days",
)

private class EditorMeta(
    val devices: List<DeviceInfoView>,
    val places: List<PlaceView>,
    val thisDeviceId: String?,
)

private val knownPlatforms = listOf("android", "linux", "windows", "macos", "ios")

/**
 * Place, Wi-Fi network, Focus mode (Do Not Disturb), and device/platform scope
 * controls inside the rule editor.
 */
@Composable
private fun ScopeControls(
    draft: RuleDraft,
    places: List<PlaceView>,
    devices: List<DeviceInfoView>,
    thisDeviceId: String?,
    severalDevices: Boolean,
    onManagePlaces: () -> Unit,
    onChange: (RuleDraft) -> Unit,
) {
    val context = LocalContext.current
    var wifiNote by remember { mutableStateOf<String?>(null) }
    var pendingWifiFill by remember { mutableStateOf(false) }

    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        ContextObserver.onPermissionsChanged(context)
        if (pendingWifiFill) {
            pendingWifiFill = false
            val current = ContextObserver.currentWifiSsid(context)
            if (current != null) {
                draft.onlyNetwork?.let { onChange(draft.copy(onlyNetwork = it.copy(ssid = current))) }
                wifiNote = null
            } else {
                wifiNote = "Connect to Wi-Fi or type the network name above."
            }
        }
    }

    fun requestLocationPerm() {
        permLauncher.launch(
            arrayOf(
                Manifest.permission.ACCESS_FINE_LOCATION,
                Manifest.permission.ACCESS_COARSE_LOCATION,
            ),
        )
    }

    // 1. Place condition
    Toggle("Place", "Only while at or away from a saved place.", draft.onlyPlace != null) { on ->
        onChange(
            draft.copy(
                onlyPlace = if (on) {
                    DraftPlace(
                        name = places.firstOrNull()?.name.orEmpty(),
                        away = false,
                        shared = false,
                    )
                } else {
                    null
                },
            ),
        )
    }
    draft.onlyPlace?.let { place ->
        Column(Modifier.padding(top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            ChipRow {
                Chip("At place", !place.away) { onChange(draft.copy(onlyPlace = place.copy(away = false))) }
                Chip("Away from place", place.away) { onChange(draft.copy(onlyPlace = place.copy(away = true))) }
            }
            if (places.isEmpty()) {
                Quiet("You haven't saved any places yet. Add a place (like Home or Office) to attach it here.")
                TextAction("Add a place", onClick = onManagePlaces)
            } else {
                ChipRow {
                    for (saved in places) {
                        val label = if (saved.inside) "${saved.name} · here" else saved.name
                        Chip(label, place.name.equals(saved.name, ignoreCase = true)) {
                            onChange(draft.copy(onlyPlace = place.copy(name = saved.name)))
                        }
                    }
                }
                val selectedPlace = places.firstOrNull { it.name.equals(place.name, ignoreCase = true) }
                if (selectedPlace != null) {
                    val mapCircles = selectedPlace.zones.mapNotNull { z ->
                        val c = z.zone as? PlaceZoneInput.Circle ?: return@mapNotNull null
                        MapCircle(c.lat, c.lon, c.radiusM, matched = z.matched, pendingRemove = z.removingAt != null)
                    }
                    if (mapCircles.isNotEmpty()) {
                        val previewCam = remember(mapCircles) {
                            MapProjection.fitCircles(mapCircles, widthDp = 320.0, heightDp = 132.0, paddingDp = 22.0)
                        }
                        PlaceMap(
                            camera = previewCam,
                            circles = mapCircles,
                            height = 132.dp,
                            interactive = false,
                            modifier = Modifier.clickable(onClickLabel = "Edit places on map", role = Role.Button, onClick = onManagePlaces),
                        )
                    }
                    val zoneDesc = selectedPlace.zones.joinToString(" · ") { z ->
                        when (val input = z.zone) {
                            is PlaceZoneInput.Circle -> "${formatRadius(input.radiusM)} area"
                            is PlaceZoneInput.Wifi -> "Wi-Fi ${input.ssid}"
                        }
                    }
                    if (zoneDesc.isNotEmpty()) Quiet(zoneDesc)
                    val needsGps = mapCircles.isNotEmpty()
                    if (needsGps && !BuildCapabilities.location) {
                        Quiet("This version can’t check your location. " + unknownCondition(draft.allow))
                    } else if (needsGps && !ContextObserver.hasLocationPermission(context)) {
                        Text(
                            "Location access is off. " + unknownCondition(draft.allow),
                            style = KilljoyType.small,
                            color = colors.ink,
                        )
                        TextAction("Allow location access") { requestLocationPerm() }
                    }
                }
                if (severalDevices) {
                    ChipRow {
                        Chip("This phone's location", !place.shared) {
                            onChange(draft.copy(onlyPlace = place.copy(shared = false)))
                        }
                        Chip("Any of my devices", place.shared) {
                            onChange(draft.copy(onlyPlace = place.copy(shared = true)))
                        }
                    }
                }
                TextAction("Manage places", onClick = onManagePlaces)
            }
        }
    }

    // 2. Wi-Fi network condition
    Toggle("Wi-Fi network", "Only while on or away from a specific Wi-Fi.", draft.onlyNetwork != null) { on ->
        wifiNote = null
        onChange(
            draft.copy(
                onlyNetwork = if (on) {
                    DraftNetwork(ssid = ContextObserver.currentWifiSsid(context).orEmpty(), away = false)
                } else {
                    null
                },
            ),
        )
    }
    draft.onlyNetwork?.let { net ->
        Column(Modifier.padding(top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            ChipRow {
                Chip("On Wi-Fi", !net.away) { onChange(draft.copy(onlyNetwork = net.copy(away = false))) }
                Chip("Away from Wi-Fi", net.away) { onChange(draft.copy(onlyNetwork = net.copy(away = true))) }
            }
            OutlinedTextField(
                value = net.ssid,
                onValueChange = {
                    wifiNote = null
                    onChange(draft.copy(onlyNetwork = net.copy(ssid = it.take(64))))
                },
                label = { Text("Wi-Fi network name (SSID)") },
                placeholder = { Text("OfficeWiFi", color = colors.soft) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(
                    capitalization = KeyboardCapitalization.None,
                    autoCorrectEnabled = false,
                    imeAction = ImeAction.Done,
                ),
                modifier = Modifier.fillMaxWidth(),
            )
            if (BuildCapabilities.location) {
                TextAction("Use current Wi-Fi") {
                    if (ContextObserver.hasFineLocationPermission(context)) {
                        val current = ContextObserver.currentWifiSsid(context)
                        if (current != null) {
                            onChange(draft.copy(onlyNetwork = net.copy(ssid = current)))
                            wifiNote = null
                        } else {
                            wifiNote = "Not connected to Wi-Fi right now."
                        }
                    } else {
                        pendingWifiFill = true
                        requestLocationPerm()
                    }
                }
                wifiNote?.let { Quiet(it) }
            } else {
                Quiet("This version can’t check your Wi-Fi network. " + unknownCondition(draft.allow))
            }
        }
    }

    // 3. Focus mode (Do Not Disturb)
    Toggle("Do Not Disturb", "Only when Do Not Disturb is on or off.", draft.onlyFocus != null) { on ->
        onChange(draft.copy(onlyFocus = if (on) DraftFocus.DND else null))
    }
    draft.onlyFocus?.let { focus ->
        Column(Modifier.padding(top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            ChipRow {
                Chip("While DND is on", focus == DraftFocus.DND) { onChange(draft.copy(onlyFocus = DraftFocus.DND)) }
                Chip("While DND is off", focus == DraftFocus.OFF) { onChange(draft.copy(onlyFocus = DraftFocus.OFF)) }
            }
        }
    }

    // 4. Device / platform scope
    Toggle("Where this rule applies", "Limit this rule to one device or platform.", draft.onlyDevice != null) { on ->
        val defaultDevice = thisDeviceId?.let { DraftDevice.Client(it) } ?: DraftDevice.Platform("android")
        onChange(draft.copy(onlyDevice = if (on) defaultDevice else null))
    }
    draft.onlyDevice?.let { current ->
        Column(Modifier.padding(top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Quiet("Devices")
            ChipRow {
                if (thisDeviceId != null) {
                    Chip("This phone", current == DraftDevice.Client(thisDeviceId)) {
                        onChange(draft.copy(onlyDevice = DraftDevice.Client(thisDeviceId)))
                    }
                }
                for (dev in devices) {
                    if (dev.thisDevice) continue
                    val label = dev.name.ifBlank { dev.id.take(10) }
                    Chip(label, current == DraftDevice.Client(dev.id)) {
                        onChange(draft.copy(onlyDevice = DraftDevice.Client(dev.id)))
                    }
                }
            }
            Quiet("Or by platform")
            ChipRow {
                for (p in knownPlatforms) {
                    Chip(platformLabel(p), current == DraftDevice.Platform(p)) {
                        onChange(draft.copy(onlyDevice = DraftDevice.Platform(p)))
                    }
                }
            }
        }
    }
}

private fun spokenShort(seconds: Int) = if (seconds < 60) "$seconds s" else "${seconds / 60} min"

/** A setting that is on or off, with a line saying what on means. */
@Composable
fun Toggle(title: String, detail: String, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .toggleable(value = on, role = Role.Switch, onValueChange = onChange)
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, style = KilljoyType.strong, color = colors.ink)
            Quiet(detail)
        }
        Switch(checked = on, onCheckedChange = null)
    }
}

/** The apps, kinds of app and sites chosen so far, and the way to change them. */
@Composable
private fun Chosen(apps: List<String>, categories: List<String>, empty: String, sites: List<String>? = null, onChange: () -> Unit) {
    Column(Modifier.fillMaxWidth()) {
        if (categories.isNotEmpty()) {
            Text(
                categories.joinToString(" · ") { categoryName(it).replaceFirstChar(Char::uppercase) },
                style = KilljoyType.body,
                color = colors.ink,
                modifier = Modifier.padding(vertical = 8.dp),
            )
        }
        for (site in sites.orEmpty()) {
            Column(Modifier.padding(vertical = 8.dp)) {
                Text(site, style = KilljoyType.body, color = colors.ink)
                Quiet(siteNote(site))
            }
        }
        for (app in apps) AppRow(app)
        val nothing = apps.isEmpty() && categories.isEmpty() && sites.isNullOrEmpty()
        if (nothing) Quiet(empty, Modifier.padding(vertical = 6.dp))
        TextAction(
            when {
                !nothing -> "Edit"
                sites != null -> "Select apps and sites"
                else -> "Select apps"
            },
            onClick = onChange,
        )
    }
}

/** Whether anything in the rule is counted over a day or a week, so that when the day starts matters. */
private fun countsByDay(draft: RuleDraft): Boolean {
    val per = when (val limit = draft.limit) {
        null -> null
        is Limit.Time -> limit.per
        is Limit.Opens -> limit.per
        is Limit.Unlocks -> limit.per
    }
    val exit = draft.exit
    return per == Per.Day || per == Per.Week || exit?.cap != null || exit?.how is ExitHow.Earn
}

/** The first moment of the day [days] from now. */
private fun startOfDayIn(days: Long, now: Long): Long =
    dateOf(now).plusDays(days).atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli()

/** When this rule's days begin, which is when its daily and weekly counts start again. */
@Composable
private fun DayStart(minute: Int, onChange: (Int) -> Unit) {
    var choosing by remember { mutableStateOf(false) }
    Row(Modifier.padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Quiet("Day resets at ${minuteOfDay(minute)}.", Modifier.weight(1f, fill = false))
        TextAction("Change") { choosing = true }
    }
    if (choosing) {
        TimeDialog(
            minute = minute,
            onDismiss = { choosing = false },
            onPick = {
                onChange(it)
                choosing = false
            },
        )
    }
}

/** The day before which a rule can't be removed: a few usual lengths, or a date. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun KeepUntilControls(keep: Long, now: Long, onChange: (Long) -> Unit) {
    var choosing by remember { mutableStateOf(false) }
    Column(Modifier.padding(top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ChipRow {
            for ((days, name) in listOf(7L to "1 week", 30L to "1 month", 90L to "3 months", 365L to "1 year")) {
                val day = startOfDayIn(days, now)
                Chip(name, keep == day) { onChange(day) }
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Until ${dayOfYear(keep, now)}", style = KilljoyType.body, color = colors.ink)
            TextAction("Choose date") { choosing = true }
        }
    }
    if (choosing) {
        // The picker works in UTC days; the rule wants the start of that day here.
        val tomorrow = dateOf(now).plusDays(1)
        val state = rememberDatePickerState(
            initialSelectedDateMillis = dateOf(keep).atStartOfDay(ZoneOffset.UTC).toInstant().toEpochMilli(),
            selectableDates = object : SelectableDates {
                override fun isSelectableDate(utcTimeMillis: Long): Boolean =
                    !Instant.ofEpochMilli(utcTimeMillis).atZone(ZoneOffset.UTC).toLocalDate().isBefore(tomorrow)

                override fun isSelectableYear(year: Int): Boolean = year >= tomorrow.year
            },
        )
        DatePickerDialog(
            onDismissRequest = { choosing = false },
            confirmButton = {
                TextAction("Set", Modifier.padding(horizontal = 16.dp)) {
                    state.selectedDateMillis?.let { picked ->
                        val date = Instant.ofEpochMilli(picked).atZone(ZoneOffset.UTC).toLocalDate()
                        onChange(date.atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli())
                    }
                    choosing = false
                }
            },
            dismissButton = { TextAction("Cancel", Modifier.padding(horizontal = 16.dp), color = colors.soft) { choosing = false } },
        ) {
            DatePicker(state, showModeToggle = false)
        }
    }
}

@Composable
private fun LimitControls(
    limit: Limit,
    hereOnly: Boolean,
    dayStarts: Int,
    severalDevices: Boolean,
    onHereOnly: (Boolean) -> Unit,
    onChange: (Limit) -> Unit,
) {
    val per = when (limit) {
        is Limit.Time -> limit.per
        is Limit.Opens -> limit.per
        is Limit.Unlocks -> limit.per
    }
    Column(Modifier.padding(start = 0.dp, top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ChipRow {
            Chip("Time", limit is Limit.Time) { onChange(Limit.Time(45u, per)) }
            Chip("Opens", limit is Limit.Opens) { onChange(Limit.Opens(5u, per)) }
            // A sitting begins with a pickup, so pickups can't be counted within one.
            Chip("Pickups", limit is Limit.Unlocks) { onChange(Limit.Unlocks(60u, if (per == Per.Sitting) Per.Day else per)) }
        }
        when (limit) {
            is Limit.Time -> Stepper(
                value = limit.minutes.toInt(),
                range = 1..1440,
                step = { if (it < 10) 1 else if (it < 60) 5 else if (it < 180) 15 else 30 },
                label = { duration(it * 60L) },
            ) { onChange(Limit.Time(it.toUInt(), per)) }
            is Limit.Opens -> Stepper(
                value = limit.count.toInt(),
                range = 1..200,
                step = { if (it < 10) 1 else 5 },
                label = { if (it == 1) "1 open" else "$it opens" },
            ) { onChange(Limit.Opens(it.toUInt(), per)) }
            is Limit.Unlocks -> Stepper(
                value = limit.count.toInt(),
                range = 1..500,
                step = { if (it < 20) 1 else 5 },
                label = { if (it == 1) "1 pickup" else "$it pickups" },
            ) { onChange(Limit.Unlocks(it.toUInt(), per)) }
        }
        if (limit is Limit.Unlocks) Quiet("Counts every time this phone is unlocked.")
        fun with(per: Per) = when (limit) {
            is Limit.Time -> Limit.Time(limit.minutes, per)
            is Limit.Opens -> Limit.Opens(limit.count, per)
            is Limit.Unlocks -> Limit.Unlocks(limit.count, per)
        }
        ChipRow {
            Chip("per day", per is Per.Day) { onChange(with(Per.Day)) }
            Chip("per week", per is Per.Week) { onChange(with(Per.Week)) }
            Chip("per hour", per is Per.Hour) { onChange(with(Per.Hour)) }
            Chip("rolling", per is Per.Rolling) { onChange(with(Per.Rolling(120u))) }
            if (limit !is Limit.Unlocks) Chip("per session", per is Per.Sitting) { onChange(with(Per.Sitting)) }
        }
        if (per is Per.Rolling) {
            ChipRow {
                for (minutes in listOf(30, 60, 120, 180, 360, 720)) {
                    Chip(duration(minutes * 60L), per.minutes.toInt() == minutes) { onChange(with(Per.Rolling(minutes.toUInt()))) }
                }
            }
            Quiet("Counts usage over a sliding window instead of resetting at a fixed time.")
        } else {
            Quiet(
                when (per) {
                    Per.Day -> "Resets daily at ${minuteOfDay(dayStarts)}."
                    Per.Week -> "Resets Mondays at ${minuteOfDay(dayStarts)}."
                    Per.Sitting -> "One session runs from unlock until the screen locks."
                    else -> "Resets every hour."
                },
            )
        }
        if (severalDevices && limit !is Limit.Unlocks && (per == Per.Day || per == Per.Week || per == Per.Hour)) {
            ChipRow {
                Chip("All devices", !hereOnly) { onHereOnly(false) }
                Chip("This phone only", hereOnly) { onHereOnly(true) }
            }
        }
    }
}

@Composable
private fun ScheduleControls(schedule: DraftSchedule, onChange: (DraftSchedule) -> Unit) {
    var editing by remember { mutableStateOf<Boolean?>(null) } // true: the start, false: the end
    val days = schedule.days.map { it.toInt() }.toSet().ifEmpty { (1..7).toSet() }
    fun withDays(days: Set<Int>) {
        // No days left would mean every day in the model, so the last one stays.
        if (days.isEmpty()) return
        val bytes = if (days.size == 7) byteArrayOf() else days.sorted().map { it.toByte() }.toByteArray()
        onChange(DraftSchedule(bytes, schedule.start, schedule.end))
    }
    Column(Modifier.padding(top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for (day in 1..7) {
                Chip(dayName(day).take(2), day in days, Modifier.weight(1f), compact = true, spoken = dayName(day), multiple = true) {
                    withDays(if (day in days) days - day else days + day)
                }
            }
        }
        ChipRow {
            Chip("Every day", days.size == 7) { withDays((1..7).toSet()) }
            Chip("Weekdays", days == setOf(1, 2, 3, 4, 5)) { withDays(setOf(1, 2, 3, 4, 5)) }
            Chip("Weekends", days == setOf(6, 7)) { withDays(setOf(6, 7)) }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            TimeField("From", schedule.start.toInt(), Modifier.weight(1f)) { editing = true }
            TimeField("To", schedule.end.toInt(), Modifier.weight(1f)) { editing = false }
        }
        if (schedule.end <= schedule.start) Quiet("Continues past midnight into the next day.")
    }
    editing?.let { start ->
        TimeDialog(
            minute = (if (start) schedule.start else schedule.end).toInt(),
            onDismiss = { editing = null },
            onPick = {
                onChange(
                    if (start) DraftSchedule(schedule.days, it.toUShort(), schedule.end)
                    else DraftSchedule(schedule.days, schedule.start, it.toUShort()),
                )
                editing = null
            },
        )
    }
}

@Composable
private fun TimeField(label: String, minute: Int, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Column(
        modifier
            .clip(RoundedCornerShape(12.dp))
            .clickable(onClickLabel = "Change", role = Role.Button, onClick = onClick)
            .padding(vertical = 6.dp),
    ) {
        Quiet(label)
        Text(minuteOfDay(minute), style = KilljoyType.headline, color = colors.ink)
    }
}

/** How long a one-off rule lasts: a few usual lengths, finer steps, or a time of day to end at. */
@Composable
private fun LengthControls(minutes: Int, now: Long, onChange: (Int) -> Unit) {
    var choosingEnd by remember { mutableStateOf(false) }
    Column(Modifier.padding(top = 4.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ChipRow {
            for (choice in listOf(15, 25, 50, 60, 120, 240)) {
                Chip(duration(choice * 60L), minutes == choice) { onChange(choice) }
            }
        }
        Stepper(
            value = minutes,
            range = 5..7 * 1440,
            step = { if (it < 60) 5 else if (it < 240) 15 else if (it < 1440) 60 else 720 },
            label = { duration(it * 60L) },
            onChange = onChange,
        )
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Ends ${dayAndClock(now + minutes * 60_000L, now)}", style = KilljoyType.body, color = colors.ink)
            TextAction("Choose end time") { choosingEnd = true }
        }
    }
    if (choosingEnd) {
        val zone = ZoneId.systemDefault()
        val current = Instant.ofEpochMilli(now + minutes * 60_000L).atZone(zone)
        TimeDialog(
            minute = current.hour * 60 + current.minute,
            onDismiss = { choosingEnd = false },
            onPick = { picked ->
                // The next time the clock reads this, today or tomorrow.
                val nowLocal = Instant.ofEpochMilli(now).atZone(zone)
                var end = nowLocal.toLocalDate().atTime(picked / 60, picked % 60).atZone(zone)
                if (!end.isAfter(nowLocal.plusMinutes(4))) end = end.plusDays(1)
                onChange(((end.toInstant().toEpochMilli() - now) / 60_000L).toInt().coerceAtLeast(5))
                choosingEnd = false
            },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TimeDialog(minute: Int, onDismiss: () -> Unit, onPick: (Int) -> Unit) {
    val state = rememberTimePickerState(
        initialHour = minute / 60 % 24,
        initialMinute = minute % 60,
        is24Hour = android.text.format.DateFormat.is24HourFormat(LocalContext.current),
    )
    // Material's alert dialog is narrower than the clock face, so this is a plain dialog.
    Dialog(onDismissRequest = onDismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Column(
            Modifier
                .clip(RoundedCornerShape(20.dp))
                .background(colors.page)
                .padding(start = 20.dp, end = 20.dp, top = 24.dp, bottom = 8.dp),
            horizontalAlignment = Alignment.End,
        ) {
            TimePicker(state)
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                TextAction("Cancel", color = colors.soft, onClick = onDismiss)
                TextAction("Set") { onPick(state.hour * 60 + state.minute) }
            }
        }
    }
}

/**
 * Chooses apps, kinds of app when [categories] isn't null, and sites when
 * [sites] isn't. The apps used most today come first, since those are the
 * ones rules are about. A site is added by typing its address where apps
 * are searched for.
 */
@Composable
fun AppPicker(
    title: String,
    apps: List<String>,
    categories: List<String>?,
    sites: List<String>? = null,
    done: String = "Done",
    error: String? = null,
    note: String? = null,
    onBack: (() -> Unit)? = null,
    onDone: (apps: List<String>, categories: List<String>, sites: List<String>) -> Unit,
) {
    val context = LocalContext.current
    var chosen by remember { mutableStateOf(apps.toSet()) }
    var kinds by remember { mutableStateOf(categories.orEmpty().toSet()) }
    // In the order they were added.
    var places by remember { mutableStateOf(sites.orEmpty()) }
    var search by rememberSaveable { mutableStateOf("") }
    // The kinds are a tree of 35, so they stay folded away until wanted, and
    // each kind with kinds under it opens onto them.
    var showKinds by rememberSaveable { mutableStateOf(false) }
    var opened by remember { mutableStateOf(setOf<String>()) }
    val installed = rememberPolled(600_000) { now ->
        val used = Killjoy.device.day(now).apps.associate { it.app to it.seconds.toLong() }
        val device = Killjoy.device
        // Apps Killjoy never blocks (the phone app, the home screen) aren't offered.
        Apps.launchable(context)
            .filterNot { KilljoyApp.enforcer.isExempt(it.app) }
            .sortedWith(compareByDescending<InstalledApp> { used[it.app] ?: 0L }.thenBy { it.label.lowercase() })
            .map { Triple(it, device.categoryOf(it.app), used[it.app] ?: 0L) }
    }
    // The sites with the most time today, to offer before anything is typed.
    val visited = rememberPolled(600_000, sites != null) { now ->
        if (sites == null) {
            emptyList()
        } else {
            Killjoy.device.day(now).apps
                .flatMap { it.sites }
                .groupBy({ it.domain }, { it.seconds.toLong() })
                .mapValues { it.value.sum() }
                .filterValues { it >= 60 }
                .entries.sortedByDescending { it.value }
                .take(5)
                .map { it.key to it.value }
        }
    }.orEmpty()
    // Going back keeps what was chosen, unless the caller has somewhere else for back to go.
    BackHandler { if (onBack != null) onBack() else onDone(chosen.toList(), kinds.toList(), places) }
    Page(
        onBack = onBack,
        scroll = false,
        footer = {
            error?.let { ErrorText(it, Modifier.padding(bottom = 8.dp)) }
            val count = chosen.size + kinds.size + places.size
            PrimaryButton(if (count == 0) done else "$done ($count)") { onDone(chosen.toList(), kinds.toList(), places) }
        },
    ) {
        Text(title, style = KilljoyType.headline, color = colors.ink, modifier = Modifier.padding(top = if (onBack != null) 4.dp else 20.dp, bottom = 12.dp))
        if (note != null) Text(note, style = KilljoyType.small, color = colors.soft, modifier = Modifier.padding(bottom = 12.dp))
        OutlinedTextField(
            value = search,
            onValueChange = { search = it },
            label = {
                Text(
                    when {
                        sites != null -> "Search apps or enter a domain"
                        categories != null -> "Search apps and categories"
                        else -> "Search apps"
                    },
                )
            },
            singleLine = true,
            // No capital letter or correction: an address is typed here as often as a name.
            keyboardOptions = KeyboardOptions(
                capitalization = KeyboardCapitalization.None,
                autoCorrectEnabled = false,
                imeAction = ImeAction.Search,
            ),
            modifier = Modifier.fillMaxWidth(),
        )
        val shown = installed.orEmpty().filter { search.isBlank() || it.first.label.contains(search.trim(), ignoreCase = true) }
        val catalogue = Catalogue.builtin
        // Kinds the account's own mappings made up ("put this app under
        // Birds"), which the catalogue's tree doesn't have, and any chosen
        // kind it doesn't have either.
        val accountKinds = remember { Killjoy.device.categories().map { it.path }.filter { catalogue.about(it) == null } }
        val ownKinds = (accountKinds + kinds.filter { catalogue.about(it) == null }).distinct().sorted()
        fun toggle(path: String) {
            kinds = if (path in kinds) kinds - path else kinds + path
        }
        fun toggleSite(site: String) {
            places = if (site in places) places - site else places + site
        }
        // What was typed, if it is a site's address, then the sites the
        // catalogue knows that it could be the start of.
        val wantedSites = remember(search, sites != null) {
            val wanted = search.trim().lowercase()
            if (sites == null || wanted.length < 2) {
                emptyList()
            } else {
                val typed = siteOf(wanted)
                val known = knownSites.entries
                    .filter { (domain, name) -> domain.startsWith(wanted) || name.lowercase().startsWith(wanted) }
                    .map { it.key }
                    .sortedBy { it.length }
                    .take(4)
                (listOfNotNull(typed) + known).distinct()
            }
        }
        LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
            if (installed == null) item { Quiet("Loading apps…", Modifier.padding(vertical = 12.dp)) }
            if (categories != null && search.isBlank()) {
                item {
                    Column {
                        Heading("Categories")
                        Quiet(
                            "Matches all apps in a category, including subcategories and future installs.",
                            Modifier.padding(bottom = 4.dp),
                        )
                    }
                }
                if (!showKinds) {
                    items(kinds.sorted(), key = { "chosen:$it" }) { path ->
                        KindRow(catalogue.name(path), catalogue.about(path), chosen = true) { toggle(path) }
                    }
                    item { TextAction(if (kinds.isEmpty()) "Browse categories" else "Edit categories") { showKinds = true } }
                } else {
                    items(ownKinds, key = { "own:$it" }) { path ->
                        KindRow(catalogue.name(path), null, chosen = path in kinds) { toggle(path) }
                    }
                    for (top in catalogue.top) {
                        val under = catalogue.under(top.path)
                        val expanded = top.path in opened || under.any { it.path in kinds }
                        item(key = "kind:${top.path}") {
                            KindRow(
                                top.name,
                                top.about,
                                chosen = top.path in kinds,
                                more = under.size.takeIf { it > 0 && !expanded },
                                onMore = { opened = opened + top.path },
                            ) { toggle(top.path) }
                        }
                        if (expanded) {
                            items(under, key = { "kind:${it.path}" }) { child ->
                                KindRow(
                                    child.name,
                                    child.about,
                                    chosen = child.path in kinds || top.path in kinds,
                                    included = top.path in kinds,
                                    indent = true,
                                ) { toggle(child.path) }
                            }
                        }
                    }
                }
                if (sites != null) {
                    item {
                        Column {
                            Heading("Websites")
                            Quiet(
                                "Enforced in supported browsers. Type a domain above to add one.",
                                Modifier.padding(bottom = 4.dp),
                            )
                        }
                    }
                    items(places, key = { "site:$it" }) { site ->
                        KindRow(site, siteNote(site), chosen = true) { toggleSite(site) }
                    }
                    items(visited.filter { it.first !in places }, key = { "visited:${it.first}" }) { (site, seconds) ->
                        KindRow(site, "${duration(seconds)} today", chosen = false) { toggleSite(site) }
                    }
                }
                item { Heading("Apps") }
            } else {
                items(wantedSites, key = { "site:$it" }) { site ->
                    KindRow(site, siteNote(site), chosen = site in places) { toggleSite(site) }
                }
                if (categories != null) {
                    val wanted = search.trim()
                    val matching = (catalogue.categories.map { it.path } + ownKinds).filter { catalogue.name(it).contains(wanted, ignoreCase = true) }
                    items(matching, key = { "found:$it" }) { path ->
                        val parent = kinds.firstOrNull { it != path && covers(it, path) }
                        KindRow(catalogue.name(path), catalogue.about(path), chosen = path in kinds || parent != null, included = parent != null) {
                            toggle(path)
                        }
                    }
                }
                item { Gap(12.dp) }
            }
            items(shown, key = { it.first.app }) { (app, category, used) ->
                val selected = app.app in chosen
                val covered = category != null && kinds.any { covers(it, category) }
                val detail = listOfNotNull(
                    category?.let { categoryName(it).replaceFirstChar(Char::uppercase) },
                    used.takeIf { it >= 60 }?.let { "${duration(it)} today" },
                ).joinToString(", ").ifEmpty { null }
                val spoken = listOfNotNull(
                    Apps.label(LocalContext.current, app.app),
                    detail,
                    "Included via category".takeIf { covered && !selected },
                ).joinToString(", ")
                Box(
                    Modifier
                        .toggleable(value = selected, role = Role.Checkbox) {
                            chosen = if (selected) chosen - app.app else chosen + app.app
                        }
                        // A node with no children gets the checkbox's class, so TalkBack names the role.
                        .clearAndSetSemantics { contentDescription = spoken },
                ) {
                    AppRow(app.app, detail = detail) {
                        Text(
                            when {
                                selected -> "Selected"
                                covered -> "Category"
                                else -> ""
                            },
                            style = KilljoyType.label,
                            color = if (selected) colors.ink else colors.soft,
                            maxLines = 1,
                            overflow = TextOverflow.Clip,
                        )
                    }
                }
            }
            if (installed != null && shown.isEmpty() && wantedSites.isEmpty()) {
                item {
                    Quiet(
                        if (sites != null) "No app matches \"${search.trim()}\". Enter a domain like example.com to add a site." else "No app matches \"${search.trim()}\".",
                        Modifier.padding(vertical = 16.dp),
                    )
                }
            }
        }
    }
}

/** Whether a rule on category [parent] covers [label]: `social` covers `social/messaging`. */
fun covers(parent: String, label: String): Boolean = label == parent || label.startsWith("$parent/")

/**
 * A kind of app to choose, with what belongs in it. [included] when a kind
 * above it is chosen, which covers it already. [more] counts the kinds under
 * it while they are folded away, and [onMore] opens them.
 */
@Composable
private fun KindRow(
    name: String,
    about: String?,
    chosen: Boolean,
    included: Boolean = false,
    indent: Boolean = false,
    more: Int? = null,
    onMore: () -> Unit = {},
    onToggle: () -> Unit,
) {
    Row(Modifier.fillMaxWidth().padding(start = if (indent) 24.dp else 0.dp), verticalAlignment = Alignment.CenterVertically) {
        Row(
            Modifier
                .weight(1f)
                .clip(RoundedCornerShape(12.dp))
                .toggleable(value = chosen, enabled = !included, role = Role.Checkbox) { onToggle() }
                // A node with no children gets the checkbox's class, so TalkBack names the role.
                // "Included" says why it can't be changed; the checkbox already says chosen.
                .clearAndSetSemantics { contentDescription = listOfNotNull(name, about, "Included".takeIf { included }).joinToString(", ") }
                .padding(vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(Modifier.weight(1f)) {
                Text(name, style = KilljoyType.body, color = colors.ink)
                about?.let { Quiet(it) }
            }
            Text(
                when {
                    included -> "Included"
                    chosen -> "Selected"
                    else -> ""
                },
                style = KilljoyType.label,
                color = if (chosen && !included) colors.ink else colors.soft,
            )
        }
        if (more != null) {
            val spoken = if (more == 1) "Show 1 subcategory under $name" else "Show $more subcategories under $name"
            Text(
                if (more == 1) "1 subcategory" else "$more subcategories",
                style = KilljoyType.label,
                color = colors.ink,
                textDecoration = TextDecoration.Underline,
                modifier = Modifier
                    .padding(start = 12.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .clickable(onClick = onMore)
                    .clearAndSetSemantics {
                        contentDescription = spoken
                        role = Role.Button
                        onClick { onMore(); true }
                    }
                    .padding(vertical = 12.dp),
            )
        }
    }
}
