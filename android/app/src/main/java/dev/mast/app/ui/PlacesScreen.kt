package dev.mast.app.ui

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
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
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
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.mast.app.MastApp
import dev.mast.app.core.Mast
import dev.mast.app.platform.ContextObserver
import dev.mast.app.platform.ServiceState
import java.util.Locale
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.mast_ffi.ContextStatusView
import uniffi.mast_ffi.DeviceException
import uniffi.mast_ffi.PlaceView
import uniffi.mast_ffi.PlaceZoneInput
import uniffi.mast_ffi.PlaceZoneView

private class PlacesSnapshot(
    val places: List<PlaceView>,
    val context: ContextStatusView,
)

private enum class ZoneKind { Area, Wifi }

private val placeSuggestions = listOf("Home", "Office", "Gym", "Library", "School")
private val radiusPresets = listOf(50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0)
private const val MIN_RADIUS_M = 25.0
private const val MAX_RADIUS_M = 5_000.0

/**
 * Named places (each built from one or more GPS radius circles and/or Wi-Fi
 * networks) and live sensor readings for place-, Wi-Fi-, and focus-scoped rules.
 */
@Composable
fun PlacesScreen(nav: Nav) {
    val context = LocalContext.current
    val revision by Mast.revision.collectAsState()
    val now = rememberNow(5_000)
    val snapshot = rememberPolled(3_000, revision) {
        runCatching {
            PlacesSnapshot(Mast.device.places(), Mast.device.contextStatus())
        }.getOrNull()
    }
    var addingToPlace by rememberSaveable { mutableStateOf<String?>(null) } // "" for new place, or existing name
    var confirmingRemove by remember { mutableStateOf<Pair<PlaceView, PlaceZoneView>?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    val locationLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        ContextObserver.onPermissionsChanged(context)
        Mast.rulesChanged()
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
                runCatching { Mast.device.removePlaceZone(placeName, zone) }
            }
            busy = false
            result.onSuccess {
                confirmingRemove = null
                Mast.rulesChanged()
                MastApp.enforcer.recheck()
            }.onFailure { err ->
                error = AccountWords.friendlyError(err.message)
            }
        }
    }

    addingToPlace?.let { presetName ->
        BackHandler { addingToPlace = null }
        AddPlaceZoneView(
            initialName = presetName,
            onCancel = { addingToPlace = null },
            onSaved = {
                addingToPlace = null
                Mast.rulesChanged()
                MastApp.enforcer.recheck()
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
        footer = { PrimaryButton("Add place or zone") { addingToPlace = "" } },
    ) {
        // Live sensor strip
        val ctx = snapshot?.context
        val insidePlaces = ctx?.insidePlaces.orEmpty()
        val wifiEntry = ctx?.entries?.firstOrNull { it.key == "network" }?.value ?: ServiceState.currentWifi
        val focusEntry = ctx?.entries?.firstOrNull { it.key == "focus_mode" }?.value ?: ServiceState.currentFocus
        val myFix = ctx?.locations?.firstOrNull { it.thisDevice }

        Box(
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .border(1.dp, colors.line, RoundedCornerShape(14.dp))
                .background(colors.tideSoft.copy(alpha = 0.16f))
                .padding(16.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Right now", style = MastType.strong, color = colors.ink)
                    if (insidePlaces.isNotEmpty()) {
                        StatusBadge("At ${joined(insidePlaces, limit = 2)}", colors.tide, colors.tideSoft)
                    } else {
                        Quiet("Outside saved places")
                    }
                }
                Divider()
                val wifiLabel = when {
                    wifiEntry == null && !hasFine -> "Hidden (needs location)"
                    wifiEntry.isNullOrBlank() -> "Not on Wi-Fi"
                    else -> wifiEntry
                }
                Fact("Wi-Fi", wifiLabel, if (!wifiEntry.isNullOrBlank()) colors.ink else colors.fog)
                Fact(
                    "Focus mode",
                    if (focusEntry == "dnd") "Do Not Disturb on" else "Off",
                    if (focusEntry == "dnd") colors.brass else colors.fog,
                )
                val locationLabel = when {
                    !hasLoc -> "Permission off"
                    !locEnabled -> "Location off in Android"
                    myFix?.lat != null && myFix.lon != null -> {
                        val acc = myFix.accuracyM?.let { " (±${it.roundToInt()} m)" }.orEmpty()
                        "Active$acc"
                    }
                    ctx?.needsLocation == true -> "Waiting for fix"
                    else -> "Standby"
                }
                Fact(
                    "Location",
                    locationLabel,
                    when {
                        !hasLoc || !locEnabled -> colors.flare
                        myFix?.lat != null -> colors.tide
                        else -> colors.fog
                    },
                )
                if (!hasFine) {
                    Quiet("Location access lets Mast match GPS areas and read the current Wi-Fi network name. Only your latest position is kept; no history is stored.")
                    TextAction("Allow location access") { requestLocationPermission() }
                } else if (!locEnabled) {
                    TextAction("Turn on device location") {
                        context.startActivity(Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS))
                    }
                } else if (ctx?.needsLocation == true && !hasBg && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    Quiet("Allow background location (“Allow all the time”) so place rules stay accurate when Mast is in the background.")
                    TextAction("Open location permission") {
                        val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
                            data = Uri.fromParts("package", context.packageName, null)
                        }
                        context.startActivity(intent)
                    }
                }
            }
        }

        // Pending remove confirmation banner
        confirmingRemove?.let { (place, zoneView) ->
            Gap(16.dp)
            Box(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .border(1.dp, colors.flare.copy(alpha = 0.5f), RoundedCornerShape(14.dp))
                    .padding(16.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Remove zone from ${place.name}?", style = MastType.strong, color = colors.ink)
                    Quiet(placeZoneSummary(zoneView.zone))
                    if (place.ruleCount > 0u) {
                        Quiet(
                            "Rules that rely on ${place.name} stay protected: removing a zone waits out each block's removal delay before loosening it.",
                        )
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                        TextAction(if (busy) "Removing…" else "Remove zone", color = colors.flare) {
                            if (!busy) removeZone(place.name, zoneView.zone)
                        }
                        TextAction("Cancel", color = colors.fog) { confirmingRemove = null }
                    }
                }
            }
        }

        error?.let {
            Gap(12.dp)
            Text(it, style = MastType.small, color = colors.flare)
        }

        Heading("Saved places")
        val places = snapshot?.places
        when {
            places == null -> Quiet("Loading…")
            places.isEmpty() -> {
                Text(
                    "No places yet. Add a place like Home or Office using one or more GPS areas and Wi-Fi networks, then attach it to any rule.",
                    style = MastType.body,
                    color = colors.fog,
                )
                Gap(12.dp)
                Quiet("Quick start:")
                Gap(8.dp)
                ChipRow {
                    for (name in placeSuggestions) {
                        Chip("+ $name", selected = false) { addingToPlace = name }
                    }
                }
            }
            else -> {
                for (place in places) {
                    PlaceCard(
                        place = place,
                        now = now,
                        onAddZone = { addingToPlace = place.name },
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
    now: Long,
    onAddZone: () -> Unit,
    onRemoveZone: (PlaceZoneView) -> Unit,
) {
    Box(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .border(1.dp, if (place.inside) colors.tide.copy(alpha = 0.55f) else colors.line, RoundedCornerShape(14.dp))
            .padding(16.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(place.name, style = MastType.title, color = colors.ink)
                    val rulesText = when (place.ruleCount.toInt()) {
                        0 -> "Not used by any rule yet"
                        1 -> "Used by 1 rule"
                        else -> "Used by ${place.ruleCount} rules"
                    }
                    Quiet(rulesText)
                }
                if (place.inside) {
                    StatusBadge("Here now", colors.tide, colors.tideSoft)
                }
            }
            Divider()
            for (zoneView in place.zones) {
                ZoneRow(zoneView, now) { onRemoveZone(zoneView) }
            }
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextAction("+ Add area or Wi-Fi") { onAddZone() }
            }
        }
    }
}

@Composable
private fun ZoneRow(
    zoneView: PlaceZoneView,
    now: Long,
    onRemove: () -> Unit,
) {
    val activeColor = if (zoneView.matched) colors.tide else colors.fog
    Row(
        Modifier.fillMaxWidth().padding(vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        when (val zone = zoneView.zone) {
            is PlaceZoneInput.Circle -> CircleZoneGlyph(activeColor)
            is PlaceZoneInput.Wifi -> WifiZoneGlyph(activeColor)
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            when (val zone = zoneView.zone) {
                is PlaceZoneInput.Circle -> {
                    Text(
                        "${formatRadius(zone.radiusM)} radius",
                        style = MastType.strong,
                        color = colors.ink,
                    )
                    Quiet(formatCoords(zone.lat, zone.lon))
                }
                is PlaceZoneInput.Wifi -> {
                    Text(zone.ssid, style = MastType.strong, color = colors.ink)
                    Quiet("Wi-Fi network")
                }
            }
            val removing = zoneView.removingAt
            if (removing != null && removing > now) {
                Text(
                    "Removing in ${timeLeft(removing - now)}",
                    style = MastType.small,
                    color = colors.brass,
                )
            } else if (zoneView.matched) {
                Text("Matched now", style = MastType.small, color = colors.tide)
            }
        }
        if (zoneView.removingAt == null) {
            Text(
                "Remove",
                style = MastType.label,
                color = colors.fog,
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
        Text(text, style = MastType.tick, color = fg)
    }
}

@Composable
private fun CircleZoneGlyph(tint: Color) {
    Canvas(Modifier.size(28.dp)) {
        val c = center
        drawCircle(tint.copy(alpha = 0.16f), radius = size.minDimension * 0.46f, center = c)
        drawCircle(tint, radius = size.minDimension * 0.46f, center = c, style = Stroke(width = 1.6.dp.toPx()))
        drawCircle(tint, radius = size.minDimension * 0.16f, center = c)
    }
}

@Composable
private fun WifiZoneGlyph(tint: Color) {
    Canvas(Modifier.size(28.dp)) {
        val w = size.width
        val h = size.height
        val cx = w / 2f
        val cy = h * 0.78f
        drawCircle(tint, radius = 2.2.dp.toPx(), center = Offset(cx, cy))
        val stroke = Stroke(width = 1.8.dp.toPx(), cap = StrokeCap.Round)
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

/**
 * Full-screen editor for adding a GPS circle (with live radius preview) or a
 * Wi-Fi network zone to a new or existing place.
 */
@Composable
private fun AddPlaceZoneView(
    initialName: String,
    onCancel: () -> Unit,
    onSaved: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var name by rememberSaveable { mutableStateOf(initialName) }
    var kind by rememberSaveable { mutableStateOf(ZoneKind.Area) }
    var latText by rememberSaveable { mutableStateOf("") }
    var lonText by rememberSaveable { mutableStateOf("") }
    var radiusM by rememberSaveable { mutableDoubleStateOf(200.0) }
    var capturedAccuracy by rememberSaveable { mutableStateOf<Double?>(null) }
    var ssid by rememberSaveable { mutableStateOf("") }
    var locating by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    var pendingAction by remember { mutableStateOf<String?>(null) } // "gps" or "wifi"

    fun captureGps() {
        locating = true
        error = null
        ContextObserver.requestSingleFix(context) { loc, err ->
            locating = false
            if (loc != null) {
                latText = String.format(Locale.US, "%.6f", loc.latitude)
                lonText = String.format(Locale.US, "%.6f", loc.longitude)
                capturedAccuracy = if (loc.hasAccuracy()) loc.accuracy.toDouble() else null
            } else {
                error = err ?: "Couldn't read your current location."
            }
        }
    }

    fun captureWifi() {
        val current = ContextObserver.currentWifiSsid(context)
        if (current != null) {
            ssid = current
            error = null
        } else if (!ContextObserver.hasFineLocationPermission(context)) {
            error = "Allow location access so Android can share your Wi-Fi network name."
        } else {
            error = "Connect to Wi-Fi first, or type the network name below."
        }
    }

    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        ContextObserver.onPermissionsChanged(context)
        when (pendingAction) {
            "gps" -> if (ContextObserver.hasLocationPermission(context)) captureGps() else error = "Location permission was denied."
            "wifi" -> captureWifi()
        }
        pendingAction = null
    }

    fun requestOrRun(action: String, block: () -> Unit) {
        if (ContextObserver.hasFineLocationPermission(context)) {
            block()
        } else {
            pendingAction = action
            permLauncher.launch(
                arrayOf(
                    Manifest.permission.ACCESS_FINE_LOCATION,
                    Manifest.permission.ACCESS_COARSE_LOCATION,
                ),
            )
        }
    }

    val parsedLat = latText.trim().toDoubleOrNull()
    val parsedLon = lonText.trim().toDoubleOrNull()
    val canSave = name.trim().isNotEmpty() && when (kind) {
        ZoneKind.Area -> parsedLat != null && parsedLon != null &&
            parsedLat in -90.0..90.0 && parsedLon in -180.0..180.0 && radiusM >= MIN_RADIUS_M
        ZoneKind.Wifi -> ssid.trim().isNotEmpty()
    }

    fun save() {
        val placeName = name.trim()
        val zone = when (kind) {
            ZoneKind.Area -> {
                val lat = parsedLat ?: return
                val lon = parsedLon ?: return
                PlaceZoneInput.Circle(lat = lat, lon = lon, radiusM = radiusM)
            }
            ZoneKind.Wifi -> PlaceZoneInput.Wifi(ssid = ssid.trim())
        }
        busy = true
        error = null
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { Mast.device.addPlaceZone(placeName, zone) }
            }
            busy = false
            result.onSuccess {
                onSaved()
            }.onFailure { err ->
                error = AccountWords.friendlyError(err.message)
            }
        }
    }

    val heading = if (initialName.isBlank()) "Add place" else "Add zone to $initialName"
    Page(
        title = heading,
        onBack = onCancel,
        footer = {
            error?.let {
                Text(it, style = MastType.small, color = colors.flare, modifier = Modifier.padding(bottom = 10.dp))
            }
            PrimaryButton(if (busy) "Saving…" else "Save zone", enabled = canSave && !busy, onClick = ::save)
        },
    ) {
        Text(
            "A place can combine multiple areas and Wi-Fi networks — you're considered inside if any one of them matches.",
            style = MastType.body,
            color = colors.fog,
        )
        Gap(16.dp)
        OutlinedTextField(
            value = name,
            onValueChange = { name = it.take(40); error = null },
            label = { Text("Place name") },
            placeholder = { Text("Home, Office, Gym…", color = colors.fog) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words, imeAction = ImeAction.Next),
            modifier = Modifier.fillMaxWidth(),
        )
        if (initialName.isBlank()) {
            Gap(8.dp)
            ChipRow {
                for (suggestion in placeSuggestions) {
                    Chip(suggestion, name.equals(suggestion, ignoreCase = true)) {
                        name = suggestion
                        error = null
                    }
                }
            }
        }

        Heading("Zone type")
        ChipRow {
            Chip("Area (GPS radius)", kind == ZoneKind.Area) { kind = ZoneKind.Area; error = null }
            Chip("Wi-Fi network", kind == ZoneKind.Wifi) { kind = ZoneKind.Wifi; error = null }
        }

        if (kind == ZoneKind.Area) {
            Gap(16.dp)
            RadiusPreviewCard(
                radiusM = radiusM,
                lat = parsedLat,
                lon = parsedLon,
                accuracyM = capturedAccuracy,
            )
            Gap(12.dp)
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextAction(if (locating) "Getting location…" else "Use current location") {
                    if (!locating) requestOrRun("gps", ::captureGps)
                }
                capturedAccuracy?.let { acc ->
                    Quiet("GPS ±${acc.roundToInt()} m")
                }
            }

            Gap(8.dp)
            Text("Radius", style = MastType.strong, color = colors.ink)
            Gap(8.dp)
            ChipRow {
                for (preset in radiusPresets) {
                    Chip(formatRadius(preset), radiusM.roundToInt() == preset.roundToInt()) {
                        radiusM = preset
                    }
                }
            }
            Gap(6.dp)
            // Logarithmic slider across 25 m .. 5 km so small (50-300 m) and large (1-5 km)
            // radii both feel finely controllable.
            val sliderPos = radiusToSlider(radiusM)
            Slider(
                value = sliderPos,
                onValueChange = { pos -> radiusM = sliderToRadius(pos) },
                colors = SliderDefaults.colors(
                    thumbColor = colors.tide,
                    activeTrackColor = colors.tide,
                    inactiveTrackColor = colors.line,
                ),
                modifier = Modifier
                    .fillMaxWidth()
                    .semantics { contentDescription = "Radius ${formatRadius(radiusM)}" },
            )
            Quiet("Tip: 100–250 m works well for a building or house; add a Wi-Fi zone too for instant indoor detection.")

            Gap(14.dp)
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedTextField(
                    value = latText,
                    onValueChange = { raw ->
                        // Support pasting "lat, lon" directly from a maps app.
                        val parts = raw.split(",")
                        if (parts.size == 2 && parts[0].trim().toDoubleOrNull() != null && parts[1].trim().toDoubleOrNull() != null) {
                            latText = parts[0].trim()
                            lonText = parts[1].trim()
                            capturedAccuracy = null
                        } else {
                            latText = raw.take(24)
                            capturedAccuracy = null
                        }
                        error = null
                    },
                    label = { Text("Latitude") },
                    placeholder = { Text("-33.8688", color = colors.fog) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal, imeAction = ImeAction.Next),
                    modifier = Modifier.weight(1f),
                )
                OutlinedTextField(
                    value = lonText,
                    onValueChange = { lonText = it.take(24); capturedAccuracy = null; error = null },
                    label = { Text("Longitude") },
                    placeholder = { Text("151.2093", color = colors.fog) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal, imeAction = ImeAction.Done),
                    modifier = Modifier.weight(1f),
                )
            }
            Gap(4.dp)
            Quiet("You can also paste “lat, lon” from any maps app into Latitude.")
        } else {
            Gap(16.dp)
            OutlinedTextField(
                value = ssid,
                onValueChange = { ssid = it.take(64); error = null },
                label = { Text("Wi-Fi network name (SSID)") },
                placeholder = { Text("OfficeWiFi", color = colors.fog) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(
                    capitalization = KeyboardCapitalization.None,
                    autoCorrectEnabled = false,
                    imeAction = ImeAction.Done,
                ),
                modifier = Modifier.fillMaxWidth(),
            )
            Gap(4.dp)
            TextAction("Use current Wi-Fi network") {
                requestOrRun("wifi", ::captureWifi)
            }
            Quiet("Matches whenever this phone is connected to that Wi-Fi network. Uses zero GPS battery.")
        }
    }
}

/**
 * Nautical-chart style visual radius preview showing concentric range rings,
 * the active geofence radius, and the captured pin.
 */
@Composable
private fun RadiusPreviewCard(
    radiusM: Double,
    lat: Double?,
    lon: Double?,
    accuracyM: Double?,
) {
    val lineColor = colors.line
    val tideColor = colors.tide
    val tideSoft = colors.tideSoft
    val brassColor = colors.brass
    val pageColor = colors.page

    Box(
        Modifier
            .fillMaxWidth()
            .height(156.dp)
            .clip(RoundedCornerShape(14.dp))
            .border(1.dp, lineColor, RoundedCornerShape(14.dp))
            .background(tideSoft.copy(alpha = 0.22f)),
    ) {
        Canvas(Modifier.matchParentSize()) {
            val c = Offset(size.width / 2f, size.height / 2f)
            val maxR = size.minDimension * 0.43f

            // Subtle nautical chart grid
            val step = 28.dp.toPx()
            var x = c.x % step
            while (x < size.width) {
                drawLine(lineColor.copy(alpha = 0.45f), Offset(x, 0f), Offset(x, size.height), strokeWidth = 1f)
                x += step
            }
            var y = c.y % step
            while (y < size.height) {
                drawLine(lineColor.copy(alpha = 0.45f), Offset(0f, y), Offset(size.width, y), strokeWidth = 1f)
                y += step
            }

            // Outer reference ring (dashed)
            drawCircle(
                color = lineColor,
                radius = maxR,
                center = c,
                style = Stroke(
                    width = 1.2.dp.toPx(),
                    pathEffect = PathEffect.dashPathEffect(floatArrayOf(6.dp.toPx(), 4.dp.toPx())),
                ),
            )

            // Active geofence circle scaled smoothly with log radius
            val fraction = 0.28f + 0.68f * radiusToSlider(radiusM)
            val fenceR = maxR * fraction
            drawCircle(tideColor.copy(alpha = 0.18f), radius = fenceR, center = c)
            drawCircle(tideColor, radius = fenceR, center = c, style = Stroke(width = 2.dp.toPx()))

            // Accuracy halo when GPS captured
            if (accuracyM != null && accuracyM > 0.0 && radiusM > 0.0) {
                val accRatio = (accuracyM / radiusM).coerceIn(0.08, 1.0).toFloat()
                drawCircle(
                    brassColor.copy(alpha = 0.22f),
                    radius = (fenceR * accRatio).coerceAtLeast(8.dp.toPx()),
                    center = c,
                )
            }

            // Center beacon pin
            drawCircle(pageColor, radius = 6.dp.toPx(), center = c)
            drawCircle(brassColor, radius = 4.dp.toPx(), center = c)
        }

        Column(
            Modifier
                .align(Alignment.BottomStart)
                .padding(12.dp),
        ) {
            Text(
                "${formatRadius(radiusM)} radius",
                style = MastType.strong,
                color = colors.ink,
            )
            Quiet(
                if (lat != null && lon != null) formatCoords(lat, lon) else "Tap “Use current location” or enter coordinates",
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
    // Snap cleanly to readable numbers (5 m, 25 m, 50 m, 100 m, 250 m steps).
    val step = when {
        raw < 100.0 -> 5.0
        raw < 500.0 -> 25.0
        raw < 1000.0 -> 50.0
        raw < 2500.0 -> 100.0
        else -> 250.0
    }
    return ((raw / step).roundToInt() * step).coerceIn(MIN_RADIUS_M, MAX_RADIUS_M)
}

private fun formatCoords(lat: Double, lon: Double): String {
    val ns = if (lat >= 0) "N" else "S"
    val ew = if (lon >= 0) "E" else "W"
    return String.format(Locale.US, "%.4f°%s, %.4f°%s", kotlin.math.abs(lat), ns, kotlin.math.abs(lon), ew)
}
