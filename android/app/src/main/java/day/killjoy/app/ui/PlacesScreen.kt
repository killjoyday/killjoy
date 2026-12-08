package day.killjoy.app.ui

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import day.killjoy.app.BuildCapabilities
import day.killjoy.app.KilljoyApp
import day.killjoy.app.core.Killjoy
import day.killjoy.app.platform.ContextObserver
import day.killjoy.app.platform.ServiceState
import java.util.Locale
import kotlin.math.abs
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.killjoy_ffi.ContextStatusView
import uniffi.killjoy_ffi.PlaceView
import uniffi.killjoy_ffi.PlaceZoneInput
import uniffi.killjoy_ffi.PlaceZoneView

private class PlacesSnapshot(
    val places: List<PlaceView>,
    val context: ContextStatusView,
)

private val placeSuggestions = listOf("Home", "Office", "Gym", "Library", "School")
private val radiusPresets = listOf(50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0)
private const val MIN_RADIUS_M = 25.0
private const val MAX_RADIUS_M = 5_000.0

/**
 * Saved places (each a set of lat/lon + radius circles shown on a real map,
 * plus optional Wi-Fi networks) and live sensor readings.
 */
@Composable
fun PlacesScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Killjoy.revision.collectAsState()
    val now = rememberNow(5_000)
    val snapshot = rememberPolled(3_000, revision) {
        runCatching {
            PlacesSnapshot(Killjoy.device.places(), Killjoy.device.contextStatus())
        }.getOrNull()
    }
    // null = list screen; "" = new place; existing name = edit that place on map
    var editingPlaceName by rememberSaveable { mutableStateOf<String?>(null) }
    var editingIsExisting by rememberSaveable { mutableStateOf(false) }
    var confirmingRemove by remember { mutableStateOf<Pair<PlaceView, PlaceZoneView>?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    val locationLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        ContextObserver.onPermissionsChanged(context)
        Killjoy.rulesChanged()
    }

    fun requestLocationPermission() {
        locationLauncher.launch(
            arrayOf(
                Manifest.permission.ACCESS_FINE_LOCATION,
                Manifest.permission.ACCESS_COARSE_LOCATION,
            ),
        )
    }

    fun removeZone(placeName: String, zone: PlaceZoneInput) {
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { Killjoy.device.removePlaceZone(placeName, zone) }
            }
            busy = false
            result.onSuccess {
                confirmingRemove = null
                Killjoy.rulesChanged()
                KilljoyApp.enforcer.recheck()
            }.onFailure { err ->
                error = AccountWords.friendlyError(err.message)
            }
        }
    }

    val ctx = snapshot?.context
    val myFix = ctx?.locations?.firstOrNull { it.thisDevice }
    val userLoc: Pair<Double, Double>? = when {
        myFix?.lat != null && myFix.lon != null -> myFix.lat!! to myFix.lon!!
        ServiceState.lastFixLat != null && ServiceState.lastFixLon != null ->
            ServiceState.lastFixLat!! to ServiceState.lastFixLon!!
        else -> null
    }
    val userAcc: Double? = myFix?.accuracyM ?: ServiceState.lastFixAccuracyM

    editingPlaceName?.let { targetName ->
        val existingPlace = if (editingIsExisting) {
            snapshot?.places?.firstOrNull { it.name.equals(targetName, ignoreCase = true) }
        } else {
            null
        }
        BackHandler {
            editingPlaceName = null
            editingIsExisting = false
        }
        PlaceMapEditor(
            initialName = targetName,
            existingPlace = existingPlace,
            userLocation = userLoc,
            userAccuracyM = userAcc,
            now = now,
            onClose = {
                editingPlaceName = null
                editingIsExisting = false
            },
        )
        return
    }

    val hasFine = ContextObserver.hasFineLocationPermission(context)
    val hasLoc = ContextObserver.hasLocationPermission(context)
    val hasBg = ContextObserver.hasBackgroundLocationPermission(context)
    val locEnabled = ContextObserver.isLocationEnabled(context)

    Page(
        title = "Places and sensors",
        onBack = nav::back,
        footer = {
            PrimaryButton("New place") {
                editingIsExisting = false
                editingPlaceName = ""
            }
        },
    ) {
        // Live sensor strip
        val insidePlaces = ctx?.insidePlaces.orEmpty()
        val wifiEntry = ctx?.entries?.firstOrNull { it.key == "network" }?.value ?: ServiceState.currentWifi
        val focusEntry = ctx?.entries?.firstOrNull { it.key == "focus_mode" }?.value ?: ServiceState.currentFocus

        Box(
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .border(1.dp, colors.line, RoundedCornerShape(14.dp))
                .background(colors.wash)
                .padding(16.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Right now", style = KilljoyType.strong, color = colors.ink)
                    if (insidePlaces.isNotEmpty()) {
                        StatusBadge("At ${joined(insidePlaces, limit = 2)}", colors.ink, colors.page)
                    } else {
                        Quiet("Outside saved places")
                    }
                }
                Divider()
                val wifiLabel = when {
                    !BuildCapabilities.location -> "Unavailable in this build"
                    wifiEntry == null && !hasFine -> "Hidden (needs location)"
                    wifiEntry.isNullOrBlank() -> "Not on Wi-Fi"
                    else -> wifiEntry
                }
                Fact("Wi-Fi", wifiLabel, if (BuildCapabilities.location && !wifiEntry.isNullOrBlank()) colors.ink else colors.soft)
                Fact(
                    "Focus mode",
                    if (focusEntry == "dnd") "Do Not Disturb on" else "Off",
                    if (focusEntry == "dnd") colors.ink else colors.soft,
                )
                val locationLabel = when {
                    !BuildCapabilities.location -> "Unavailable in this build"
                    !hasLoc -> "Permission off"
                    !locEnabled -> "Location off in Android"
                    userLoc != null -> {
                        val acc = userAcc?.let { " (±${it.roundToInt()} m)" }.orEmpty()
                        "Active$acc"
                    }
                    ctx?.needsLocation == true -> "Waiting for fix"
                    else -> "Standby"
                }
                Fact(
                    "Location",
                    locationLabel,
                    when {
                        !BuildCapabilities.location -> colors.soft
                        (!hasLoc || !locEnabled) && error == null && confirmingRemove == null -> colors.pink
                        userLoc != null -> colors.ink
                        else -> colors.soft
                    },
                )
                if (!BuildCapabilities.location) {
                    Quiet("This version of Killjoy can't tell where this phone is or read its Wi-Fi network. Rules that depend on a place or Wi-Fi fail closed on this phone.")
                } else if (!hasFine) {
                    Quiet("Location access lets Killjoy match GPS areas and read the current Wi-Fi network name. Only your latest position is kept; no history is stored.")
                    TextAction("Allow location access") { requestLocationPermission() }
                } else if (!locEnabled) {
                    TextAction("Turn on device location") {
                        context.startActivity(Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS))
                    }
                } else if (ctx?.needsLocation == true && !hasBg && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    Quiet("Allow background location (“Allow all the time”) so place rules stay accurate when Killjoy is in the background.")
                    TextAction("Open location permission") {
                        val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
                            data = Uri.fromParts("package", context.packageName, null)
                        }
                        context.startActivity(intent)
                    }
                }
            }
        }

        confirmingRemove?.let { (place, zoneView) ->
            Gap(16.dp)
            RemoveZoneConfirmationCard(
                placeName = place.name,
                zone = zoneView.zone,
                ruleCount = place.ruleCount,
                busy = busy,
                highlightRemove = error == null,
                onConfirm = { removeZone(place.name, zoneView.zone) },
                onCancel = { confirmingRemove = null },
            )
        }

        error?.let {
            Gap(12.dp)
            ErrorText(it)
        }

        Heading("Saved places")
        val places = snapshot?.places
        when {
            places == null -> Quiet("Loading…")
            places.isEmpty() -> {
                Text(
                    "No places yet. Each saved place is a set of one or more areas (latitude, longitude, and radius) demarcated on the map, with optional Wi-Fi matching.",
                    style = KilljoyType.body,
                    color = colors.soft,
                )
                Gap(12.dp)
                Quiet("Quick start:")
                Gap(8.dp)
                ChipRow {
                    for (name in placeSuggestions) {
                        Chip("+ $name", selected = false) {
                            editingIsExisting = false
                            editingPlaceName = name
                        }
                    }
                }
            }
            else -> {
                for (place in places) {
                    PlaceCard(
                        place = place,
                        userLocation = userLoc,
                        userAccuracyM = userAcc,
                        now = now,
                        onEdit = {
                            editingIsExisting = true
                            editingPlaceName = place.name
                        },
                        onRemoveZone = { zoneView -> confirmingRemove = place to zoneView },
                    )
                    Gap(14.dp)
                }
            }
        }
    }
}

@Composable
private fun PlaceCard(
    place: PlaceView,
    userLocation: Pair<Double, Double>?,
    userAccuracyM: Double?,
    now: Long,
    onEdit: () -> Unit,
    onRemoveZone: (PlaceZoneView) -> Unit,
) {
    val circles = remember(place.zones) {
        place.zones.mapNotNull { zv ->
            val c = zv.zone as? PlaceZoneInput.Circle ?: return@mapNotNull null
            MapCircle(
                lat = c.lat,
                lon = c.lon,
                radiusM = c.radiusM,
                matched = zv.matched,
                pendingRemove = zv.removingAt != null,
            )
        }
    }
    val wifiCount = place.zones.count { it.zone is PlaceZoneInput.Wifi }
    val previewCamera = remember(circles) {
        MapProjection.fitCircles(circles, widthDp = 320.0, heightDp = 148.0, paddingDp = 24.0)
    }

    Box(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .border(1.dp, if (place.inside) colors.lineStrong else colors.line, RoundedCornerShape(14.dp))
            .padding(16.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(place.name, style = KilljoyType.title, color = colors.ink)
                    val parts = buildList {
                        if (circles.isNotEmpty()) add(if (circles.size == 1) "1 area" else "${circles.size} areas")
                        if (wifiCount > 0) add(if (wifiCount == 1) "1 Wi-Fi" else "$wifiCount Wi-Fi")
                        add(
                            when (place.ruleCount.toInt()) {
                                0 -> "No rules yet"
                                1 -> "1 rule"
                                else -> "${place.ruleCount} rules"
                            },
                        )
                    }
                    Quiet(parts.joinToString(" · "))
                }
                if (place.inside) {
                    StatusBadge("Here now", colors.ink, colors.wash)
                }
            }

            if (circles.isNotEmpty()) {
                PlaceMap(
                    camera = previewCamera,
                    circles = circles,
                    height = 148.dp,
                    userLocation = userLocation,
                    userAccuracyM = userAccuracyM,
                    interactive = false,
                    modifier = Modifier.clickable(onClickLabel = "Edit ${place.name} on map", role = Role.Button, onClick = onEdit),
                )
            }

            Divider()
            for (zoneView in place.zones) {
                ZoneRow(zoneView, now, onSelect = null) { onRemoveZone(zoneView) }
            }
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextAction("Edit areas on map") { onEdit() }
            }
        }
    }
}

/**
 * Interactive map editor for a saved place's set of lat/lon + radius circles
 * (plus optional Wi-Fi matching).
 *
 * - When [existingPlace] is null: builds a set of one or more circles locally
 *   on the map, then saves the entire place in one batch.
 * - When [existingPlace] is non-null: displays all existing circles live on the
 *   map and lets the user drop & save additional circles (or remove existing
 *   ones) directly.
 */
@Composable
private fun PlaceMapEditor(
    initialName: String,
    existingPlace: PlaceView?,
    userLocation: Pair<Double, Double>?,
    userAccuracyM: Double?,
    now: Long,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val isExisting = existingPlace != null

    var name by rememberSaveable { mutableStateOf(existingPlace?.name ?: initialName) }
    val savedZones = existingPlace?.zones.orEmpty()
    val savedCircles = remember(savedZones) {
        savedZones.mapNotNull { zv ->
            val c = zv.zone as? PlaceZoneInput.Circle ?: return@mapNotNull null
            MapCircle(
                lat = c.lat,
                lon = c.lon,
                radiusM = c.radiusM,
                matched = zv.matched,
                pendingRemove = zv.removingAt != null,
            )
        }
    }

    // Staged circles & Wi-Fi when creating a brand-new place before saving.
    val stagedCircles = remember { mutableStateListOf<MapCircle>() }
    val stagedWifis = remember { mutableStateListOf<String>() }

    // Active pin + radius being placed on the map.
    var activeLat by rememberSaveable {
        mutableStateOf(
            savedCircles.firstOrNull()?.lat
                ?: userLocation?.first,
        )
    }
    var activeLon by rememberSaveable {
        mutableStateOf(
            savedCircles.firstOrNull()?.lon
                ?: userLocation?.second,
        )
    }
    var radiusM by rememberSaveable { mutableDoubleStateOf(150.0) }
    var latInput by rememberSaveable { mutableStateOf(activeLat?.let { formatDecimal(it) }.orEmpty()) }
    var lonInput by rememberSaveable { mutableStateOf(activeLon?.let { formatDecimal(it) }.orEmpty()) }
    var capturedAccuracy by rememberSaveable { mutableStateOf<Double?>(null) }

    var camera by remember {
        mutableStateOf(
            when {
                savedCircles.isNotEmpty() -> MapProjection.fitCircles(savedCircles, widthDp = 340.0, heightDp = 300.0)
                userLocation != null -> MapCamera(userLocation.first, userLocation.second, 15.8)
                else -> MapCamera(-33.8688, 151.2093, 12.0)
            },
        )
    }

    // Search bar state (Nominatim)
    var searchQuery by rememberSaveable { mutableStateOf("") }
    var searching by remember { mutableStateOf(false) }
    var searchResults by remember { mutableStateOf<List<MapSearchResult>>(emptyList()) }

    // Collapsible secondary sections
    var showManualCoords by rememberSaveable { mutableStateOf(false) }
    var showWifiSection by rememberSaveable { mutableStateOf(false) }
    var wifiInput by rememberSaveable { mutableStateOf("") }

    var locating by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var statusNote by remember { mutableStateOf<String?>(null) }
    var confirmingRemove by remember { mutableStateOf<PlaceZoneView?>(null) }
    var pendingPermAction by remember { mutableStateOf<String?>(null) } // "gps" or "wifi"

    fun setActivePin(lat: Double, lon: Double, recenter: Boolean = false, targetZoom: Double? = null) {
        val clampedLat = MapProjection.clampLat(lat)
        val wrappedLon = MapProjection.wrapLon(lon)
        activeLat = clampedLat
        activeLon = wrappedLon
        latInput = formatDecimal(clampedLat)
        lonInput = formatDecimal(wrappedLon)
        if (recenter) {
            val z = targetZoom ?: camera.zoom.coerceAtLeast(15.5)
            camera = MapCamera(clampedLat, wrappedLon, z)
        }
    }

    fun captureGps(recenter: Boolean = true) {
        locating = true
        error = null
        ContextObserver.requestSingleFix(context) { loc, err ->
            locating = false
            if (loc != null) {
                capturedAccuracy = if (loc.hasAccuracy()) loc.accuracy.toDouble() else null
                setActivePin(loc.latitude, loc.longitude, recenter = recenter, targetZoom = 16.0)
                statusNote = capturedAccuracy?.let { "Centered on your location (±${it.roundToInt()} m)" }
                    ?: "Centered on your location"
            } else {
                error = err ?: "Couldn't read your current location."
            }
        }
    }

    // On first open for a new place with no fix yet, silently grab GPS if permission is already granted.
    LaunchedEffect(Unit) {
        if (!isExisting && activeLat == null && ContextObserver.hasLocationPermission(context) && ContextObserver.isLocationEnabled(context)) {
            captureGps(recenter = true)
        }
    }

    fun captureWifi() {
        val current = ContextObserver.currentWifiSsid(context)
        if (current != null) {
            wifiInput = current
            error = null
        } else if (!ContextObserver.hasFineLocationPermission(context)) {
            error = "Allow location access so Android can read your current Wi-Fi network name."
        } else {
            error = "Connect to Wi-Fi first, or type the network name below."
        }
    }

    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        ContextObserver.onPermissionsChanged(context)
        when (pendingPermAction) {
            "gps" -> if (ContextObserver.hasLocationPermission(context)) captureGps() else error = "Location permission was denied."
            "wifi" -> captureWifi()
        }
        pendingPermAction = null
    }

    fun requestOrRun(action: String, block: () -> Unit) {
        if (ContextObserver.hasFineLocationPermission(context)) {
            block()
        } else {
            pendingPermAction = action
            permLauncher.launch(
                arrayOf(
                    Manifest.permission.ACCESS_FINE_LOCATION,
                    Manifest.permission.ACCESS_COARSE_LOCATION,
                ),
            )
        }
    }

    fun runSearch() {
        val q = searchQuery.trim()
        if (q.isEmpty() || searching) return
        searching = true
        error = null
        scope.launch {
            val res = searchMapPlaces(q)
            searching = false
            res.onSuccess { hits ->
                searchResults = hits
                if (hits.isEmpty()) error = "No places found for “$q”."
            }.onFailure { err ->
                error = err.message ?: "Map search failed."
            }
        }
    }

    fun addActiveCircle() {
        val lat = activeLat ?: camera.lat
        val lon = activeLon ?: camera.lon
        val newCircle = MapCircle(lat = lat, lon = lon, radiusM = radiusM)
        if (!isExisting) {
            stagedCircles += newCircle
            statusNote = "Added ${formatRadius(radiusM)} area (${stagedCircles.size} in set). Tap anywhere on the map to add another."
            // Clear active pin so it doesn't sit directly on top of the newly staged circle.
            activeLat = null
            activeLon = null
            latInput = ""
            lonInput = ""
            error = null
            return
        }
        val placeName = name.trim()
        if (placeName.isEmpty()) {
            error = "Enter a place name first."
            return
        }
        busy = true
        error = null
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                runCatching {
                    Killjoy.device.addPlaceZone(placeName, PlaceZoneInput.Circle(lat, lon, radiusM))
                }
            }
            busy = false
            res.onSuccess {
                Killjoy.rulesChanged()
                KilljoyApp.enforcer.recheck()
                statusNote = "Added ${formatRadius(radiusM)} area to $placeName."
                activeLat = null
                activeLon = null
                latInput = ""
                lonInput = ""
            }.onFailure { err ->
                error = AccountWords.friendlyError(err.message)
            }
        }
    }

    fun addWifiZone() {
        val trimmed = wifiInput.trim()
        if (trimmed.isEmpty()) return
        if (!isExisting) {
            if (trimmed !in stagedWifis) stagedWifis += trimmed
            wifiInput = ""
            statusNote = "Added Wi-Fi “$trimmed”."
            error = null
            return
        }
        val placeName = name.trim()
        busy = true
        error = null
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                runCatching { Killjoy.device.addPlaceZone(placeName, PlaceZoneInput.Wifi(trimmed)) }
            }
            busy = false
            res.onSuccess {
                Killjoy.rulesChanged()
                KilljoyApp.enforcer.recheck()
                wifiInput = ""
                statusNote = "Added Wi-Fi “$trimmed” to $placeName."
            }.onFailure { err ->
                error = AccountWords.friendlyError(err.message)
            }
        }
    }

    fun removeSavedZone(zone: PlaceZoneInput) {
        val placeName = existingPlace?.name ?: return
        busy = true
        error = null
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                runCatching { Killjoy.device.removePlaceZone(placeName, zone) }
            }
            busy = false
            res.onSuccess {
                confirmingRemove = null
                Killjoy.rulesChanged()
                KilljoyApp.enforcer.recheck()
            }.onFailure { err ->
                error = AccountWords.friendlyError(err.message)
            }
        }
    }

    fun saveNewPlace() {
        val placeName = name.trim()
        if (placeName.isEmpty()) {
            error = "Enter a name for this place."
            return
        }
        val circlesToSave = buildList {
            addAll(stagedCircles)
            val lat = activeLat
            val lon = activeLon
            if (lat != null && lon != null) {
                add(MapCircle(lat = lat, lon = lon, radiusM = radiusM))
            }
        }
        if (circlesToSave.isEmpty() && stagedWifis.isEmpty()) {
            error = if (BuildCapabilities.location) {
                "Tap on the map (or tap “My location”) to demarcate at least one area."
            } else {
                "Tap on the map to demarcate at least one area."
            }
            return
        }
        busy = true
        error = null
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                runCatching {
                    for (c in circlesToSave) {
                        Killjoy.device.addPlaceZone(placeName, PlaceZoneInput.Circle(c.lat, c.lon, c.radiusM))
                    }
                    for (ssid in stagedWifis) {
                        Killjoy.device.addPlaceZone(placeName, PlaceZoneInput.Wifi(ssid))
                    }
                }
            }
            busy = false
            res.onSuccess {
                Killjoy.rulesChanged()
                KilljoyApp.enforcer.recheck()
                onClose()
            }.onFailure { err ->
                error = AccountWords.friendlyError(err.message)
            }
        }
    }

    val allCommittedCircles = if (isExisting) savedCircles else stagedCircles.toList()
    val activeDraftCircle = if (activeLat != null && activeLon != null) {
        MapCircle(lat = activeLat!!, lon = activeLon!!, radiusM = radiusM)
    } else {
        null
    }
    val totalNewZones = stagedCircles.size + (if (activeDraftCircle != null) 1 else 0) + stagedWifis.size

    Page(
        title = if (isExisting) name else "New place",
        onBack = onClose,
        footer = {
            error?.let {
                ErrorText(it, Modifier.padding(bottom = 8.dp))
            }
            if (isExisting) {
                PrimaryButton("Done", enabled = !busy, onClick = onClose)
            } else {
                val label = when {
                    busy -> "Saving…"
                    totalNewZones <= 1 -> "Save place"
                    else -> "Save place ($totalNewZones zones)"
                }
                PrimaryButton(
                    label,
                    enabled = !busy && name.trim().isNotEmpty() && totalNewZones > 0,
                    onClick = ::saveNewPlace,
                )
            }
        },
    ) {
        if (!isExisting) {
            OutlinedTextField(
                value = name,
                onValueChange = { name = it.take(40); error = null },
                label = { Text("Place name") },
                placeholder = { Text("Home, Office, Gym…", color = colors.soft) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words, imeAction = ImeAction.Next),
                modifier = Modifier.fillMaxWidth(),
            )
            Gap(8.dp)
            ChipRow {
                for (suggestion in placeSuggestions) {
                    Chip(suggestion, name.equals(suggestion, ignoreCase = true)) {
                        name = suggestion
                        error = null
                    }
                }
            }
            Gap(14.dp)
        }

        // Address / place search
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = searchQuery,
                onValueChange = { searchQuery = it.take(120); if (it.isBlank()) searchResults = emptyList() },
                label = { Text("Search address or place") },
                placeholder = { Text("Street, suburb, or landmark", color = colors.soft) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { runSearch() }),
                modifier = Modifier.weight(1f),
            )
            TextAction(if (searching) "…" else "Find") { runSearch() }
        }
        if (searchResults.isNotEmpty()) {
            Gap(6.dp)
            Column(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .border(1.dp, colors.line, RoundedCornerShape(12.dp)),
            ) {
                searchResults.forEachIndexed { idx, hit ->
                    if (idx > 0) Divider()
                    Column(
                        Modifier
                            .fillMaxWidth()
                            .clickable(role = Role.Button) {
                                setActivePin(hit.lat, hit.lon, recenter = true, targetZoom = 16.0)
                                searchResults = emptyList()
                                searchQuery = hit.shortName
                                statusNote = "Pinned ${hit.shortName}. Adjust the radius below."
                            }
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                    ) {
                        Text(hit.shortName, style = KilljoyType.strong, color = colors.ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Quiet(hit.displayName)
                    }
                }
            }
        }

        Gap(12.dp)

        // Interactive real map
        PlaceMap(
            camera = camera,
            circles = allCommittedCircles,
            activeCircle = activeDraftCircle,
            height = 300.dp,
            userLocation = userLocation,
            userAccuracyM = userAccuracyM,
            interactive = true,
            locating = locating,
            onCameraChange = { camera = it },
            onTapLocation = { lat, lon ->
                capturedAccuracy = null
                setActivePin(lat, lon, recenter = false)
                statusNote = null
                error = null
            },
            onMyLocationClick = if (BuildCapabilities.location) {
                { requestOrRun("gps") { captureGps(recenter = true) } }
            } else {
                null
            },
        )
        Gap(8.dp)
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Quiet(
                if (activeDraftCircle != null) {
                    "${formatRadius(radiusM)} at ${formatCoords(activeDraftCircle.lat, activeDraftCircle.lon)}"
                } else {
                    "Tap anywhere on the map to drop an area"
                },
                Modifier.weight(1f),
            )
            if (allCommittedCircles.size > 1) {
                TextAction("Fit all") {
                    camera = MapProjection.fitCircles(allCommittedCircles, widthDp = 340.0, heightDp = 300.0)
                }
            }
        }
        statusNote?.let {
            Text(it, style = KilljoyType.small, color = colors.ink, modifier = Modifier.padding(top = 4.dp))
        }

        // Radius presets + smooth slider
        Gap(12.dp)
        Text("Area radius · ${formatRadius(radiusM)}", style = KilljoyType.strong, color = colors.ink)
        Gap(8.dp)
        ChipRow {
            for (preset in radiusPresets) {
                Chip(formatRadius(preset), radiusM.roundToInt() == preset.roundToInt()) {
                    radiusM = preset
                }
            }
        }
        Slider(
            value = radiusToSlider(radiusM),
            onValueChange = { radiusM = sliderToRadius(it) },
            colors = SliderDefaults.colors(
                thumbColor = colors.ink,
                activeTrackColor = colors.ink,
                inactiveTrackColor = colors.line,
            ),
            modifier = Modifier
                .fillMaxWidth()
                .semantics { contentDescription = "Area radius ${formatRadius(radiusM)}" },
        )

        // Add active circle to the set (supports demarcating multiple lat/lon+radiuses!)
        if (activeDraftCircle != null) {
            Gap(4.dp)
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextAction(
                    if (isExisting) "+ Add this area to $name" else "+ Add area & drop another",
                ) {
                    if (!busy) addActiveCircle()
                }
                TextAction("Clear pin", color = colors.soft) {
                    activeLat = null
                    activeLon = null
                    latInput = ""
                    lonInput = ""
                }
            }
        }

        // Areas list for this place
        if (isExisting) {
            Heading("Areas in $name")
            confirmingRemove?.let { zoneView ->
                RemoveZoneConfirmationCard(
                    placeName = name,
                    zone = zoneView.zone,
                    ruleCount = existingPlace?.ruleCount ?: 0u,
                    busy = busy,
                    highlightRemove = error == null,
                    onConfirm = { removeSavedZone(zoneView.zone) },
                    onCancel = { confirmingRemove = null },
                )
                Gap(10.dp)
            }
            if (savedZones.isEmpty()) {
                Quiet("No areas saved yet. Tap the map above to add one.")
            } else {
                for (zv in savedZones) {
                    ZoneRow(
                        zoneView = zv,
                        now = now,
                        onSelect = (zv.zone as? PlaceZoneInput.Circle)?.let { c ->
                            {
                                camera = MapProjection.fitCircles(
                                    listOf(MapCircle(c.lat, c.lon, c.radiusM)),
                                    widthDp = 340.0,
                                    heightDp = 300.0,
                                )
                            }
                        },
                        onRemove = { confirmingRemove = zv },
                    )
                }
            }
        } else if (stagedCircles.isNotEmpty() || stagedWifis.isNotEmpty()) {
            Heading("Areas in this place (${stagedCircles.size + stagedWifis.size})")
            stagedCircles.forEachIndexed { index, circle ->
                Row(
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .clickable(role = Role.Button) {
                            camera = MapProjection.fitCircles(listOf(circle), widthDp = 340.0, heightDp = 300.0)
                        }
                        .padding(vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    CircleZoneGlyph(colors.ink)
                    Column(Modifier.weight(1f)) {
                        Text("Area ${index + 1} · ${formatRadius(circle.radiusM)}", style = KilljoyType.strong, color = colors.ink)
                        Quiet(formatCoords(circle.lat, circle.lon))
                    }
                    TextAction("Remove", color = colors.soft) { stagedCircles.removeAt(index) }
                }
            }
            stagedWifis.forEachIndexed { index, ssid ->
                Row(
                    Modifier.fillMaxWidth().padding(vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    WifiZoneGlyph(colors.ink)
                    Column(Modifier.weight(1f)) {
                        Text(ssid, style = KilljoyType.strong, color = colors.ink)
                        Quiet("Wi-Fi network")
                    }
                    TextAction("Remove", color = colors.soft) { stagedWifis.removeAt(index) }
                }
            }
        }

        // Collapsible manual coordinates entry
        Gap(8.dp)
        TextAction(
            if (showManualCoords) "Hide coordinates" else "Enter coordinates manually",
            color = colors.soft,
        ) { showManualCoords = !showManualCoords }
        if (showManualCoords) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedTextField(
                    value = latInput,
                    onValueChange = { raw ->
                        val parts = raw.split(",")
                        if (parts.size == 2 && parts[0].trim().toDoubleOrNull() != null && parts[1].trim().toDoubleOrNull() != null) {
                            val la = parts[0].trim().toDouble()
                            val lo = parts[1].trim().toDouble()
                            setActivePin(la, lo, recenter = true)
                        } else {
                            latInput = raw.take(24)
                            val la = latInput.trim().toDoubleOrNull()
                            val lo = lonInput.trim().toDoubleOrNull()
                            if (la != null && lo != null && la in -90.0..90.0 && lo in -180.0..180.0) {
                                activeLat = la
                                activeLon = lo
                                camera = camera.copy(lat = la, lon = lo)
                            }
                        }
                    },
                    label = { Text("Latitude") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal, imeAction = ImeAction.Next),
                    modifier = Modifier.weight(1f),
                )
                OutlinedTextField(
                    value = lonInput,
                    onValueChange = { raw ->
                        lonInput = raw.take(24)
                        val la = latInput.trim().toDoubleOrNull()
                        val lo = lonInput.trim().toDoubleOrNull()
                        if (la != null && lo != null && la in -90.0..90.0 && lo in -180.0..180.0) {
                            activeLat = la
                            activeLon = lo
                            camera = camera.copy(lat = la, lon = lo)
                        }
                    },
                    label = { Text("Longitude") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal, imeAction = ImeAction.Done),
                    modifier = Modifier.weight(1f),
                )
            }
            Quiet("You can paste “lat, lon” from a maps app into Latitude.", Modifier.padding(top = 4.dp))
        }

        // Optional Wi-Fi matching
        TextAction(
            if (showWifiSection) "Hide Wi-Fi option" else "Also match a Wi-Fi network (optional)",
            color = colors.soft,
        ) { showWifiSection = !showWifiSection }
        if (showWifiSection) {
            OutlinedTextField(
                value = wifiInput,
                onValueChange = { wifiInput = it.take(64); error = null },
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
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                if (BuildCapabilities.location) {
                    TextAction("Use current Wi-Fi") { requestOrRun("wifi", ::captureWifi) }
                }
                if (wifiInput.trim().isNotEmpty()) {
                    TextAction("+ Add Wi-Fi") { if (!busy) addWifiZone() }
                }
            }
            Quiet(
                if (BuildCapabilities.location) {
                    "Optional: if you add a Wi-Fi network too, this place matches indoors even when GPS is weak."
                } else {
                    "This version of Killjoy can't read this phone's Wi-Fi network; a Wi-Fi network added here only matches on other devices."
                },
            )
        }
    }
}

@Composable
private fun RemoveZoneConfirmationCard(
    placeName: String,
    zone: PlaceZoneInput,
    ruleCount: UInt,
    busy: Boolean,
    highlightRemove: Boolean = true,
    onConfirm: () -> Unit,
    onCancel: () -> Unit,
) {
    Box(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .border(1.dp, colors.line, RoundedCornerShape(14.dp))
            .padding(16.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Remove area from $placeName?", style = KilljoyType.strong, color = colors.ink)
            Quiet(placeZoneSummary(zone))
            if (ruleCount > 0u) {
                Quiet(
                    "Rules using $placeName stay protected: removing a zone waits out each block's removal delay before loosening it.",
                )
            }
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                TextAction(if (busy) "Removing…" else "Remove", color = if (highlightRemove) colors.pink else colors.ink) {
                    if (!busy) onConfirm()
                }
                TextAction("Cancel", color = colors.soft, onClick = onCancel)
            }
        }
    }
}

@Composable
private fun ZoneRow(
    zoneView: PlaceZoneView,
    now: Long,
    onSelect: (() -> Unit)?,
    onRemove: () -> Unit,
) {
    val activeColor = if (zoneView.matched) colors.ink else colors.soft
    Row(
        Modifier
            .fillMaxWidth()
            .then(
                if (onSelect != null) {
                    Modifier.clip(RoundedCornerShape(10.dp)).clickable(role = Role.Button, onClick = onSelect)
                } else {
                    Modifier
                },
            )
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        when (zoneView.zone) {
            is PlaceZoneInput.Circle -> CircleZoneGlyph(activeColor)
            is PlaceZoneInput.Wifi -> WifiZoneGlyph(activeColor)
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            when (val zone = zoneView.zone) {
                is PlaceZoneInput.Circle -> {
                    Text(
                        "${formatRadius(zone.radiusM)} radius",
                        style = KilljoyType.strong,
                        color = colors.ink,
                    )
                    Quiet(formatCoords(zone.lat, zone.lon))
                }
                is PlaceZoneInput.Wifi -> {
                    Text(zone.ssid, style = KilljoyType.strong, color = colors.ink)
                    Quiet("Wi-Fi network")
                }
            }
            val removing = zoneView.removingAt
            if (removing != null && removing > now) {
                Text(
                    "Removing in ${timeLeft(removing - now)}",
                    style = KilljoyType.small,
                    color = colors.ink,
                )
            } else if (zoneView.matched) {
                Text("Matched now", style = KilljoyType.small, color = colors.ink)
            }
        }
        if (zoneView.removingAt == null) {
            Text(
                "Remove",
                style = KilljoyType.label,
                color = colors.soft,
                modifier = Modifier
                    .clip(RoundedCornerShape(8.dp))
                    .clickable(role = Role.Button, onClick = onRemove)
                    .padding(horizontal = 8.dp, vertical = 6.dp),
            )
        }
    }
}

@Composable
private fun StatusBadge(text: String, fg: Color, bg: Color) {
    Box(
        Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .padding(horizontal = 10.dp, vertical = 4.dp),
    ) {
        Text(text, style = KilljoyType.tick, color = fg)
    }
}

@Composable
private fun CircleZoneGlyph(tint: Color) {
    Canvas(Modifier.size(26.dp)) {
        val c = center
        drawCircle(tint.copy(alpha = 0.16f), radius = size.minDimension * 0.46f, center = c)
        drawCircle(tint, radius = size.minDimension * 0.46f, center = c, style = Stroke(width = 1.6.dp.toPx()))
        drawCircle(tint, radius = size.minDimension * 0.16f, center = c)
    }
}

@Composable
private fun WifiZoneGlyph(tint: Color) {
    Canvas(Modifier.size(26.dp)) {
        val w = size.width
        val h = size.height
        val cx = w / 2f
        val cy = h * 0.78f
        drawCircle(tint, radius = 2.dp.toPx(), center = Offset(cx, cy))
        val stroke = Stroke(width = 1.7.dp.toPx(), cap = StrokeCap.Round)
        for (factor in listOf(0.32f, 0.58f, 0.84f)) {
            val r = w * factor * 0.52f
            drawArc(
                color = tint,
                startAngle = 225f,
                sweepAngle = 90f,
                useCenter = false,
                topLeft = Offset(cx - r, cy - r),
                size = androidx.compose.ui.geometry.Size(r * 2, r * 2),
                style = stroke,
            )
        }
    }
}

private fun radiusToSlider(radiusM: Double): Float {
    val clamped = radiusM.coerceIn(MIN_RADIUS_M, MAX_RADIUS_M)
    return (ln(clamped / MIN_RADIUS_M) / ln(MAX_RADIUS_M / MIN_RADIUS_M)).toFloat().coerceIn(0f, 1f)
}

private fun sliderToRadius(pos: Float): Double {
    val raw = MIN_RADIUS_M * (MAX_RADIUS_M / MIN_RADIUS_M).pow(pos.coerceIn(0f, 1f).toDouble())
    val step = when {
        raw < 100.0 -> 5.0
        raw < 500.0 -> 25.0
        raw < 1000.0 -> 50.0
        raw < 2500.0 -> 100.0
        else -> 250.0
    }
    return ((raw / step).roundToInt() * step).coerceIn(MIN_RADIUS_M, MAX_RADIUS_M)
}

private fun formatDecimal(value: Double): String = String.format(Locale.US, "%.6f", value)

private fun formatCoords(lat: Double, lon: Double): String {
    val ns = if (lat >= 0) "N" else "S"
    val ew = if (lon >= 0) "E" else "W"
    return String.format(Locale.US, "%.4f°%s, %.4f°%s", abs(lat), ns, abs(lon), ew)
}
