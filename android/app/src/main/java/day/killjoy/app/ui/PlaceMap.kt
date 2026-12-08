package day.killjoy.app.ui

import android.content.Context
import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.PI
import kotlin.math.atan
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.ln
import kotlin.math.log2
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sinh
import kotlin.math.tan
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import org.json.JSONArray

/** One geographic circle to display on [PlaceMap]. */
data class MapCircle(
    val lat: Double,
    val lon: Double,
    val radiusM: Double,
    val matched: Boolean = false,
    val pendingRemove: Boolean = false,
    val label: String? = null,
)

/** Map viewport centered at ([lat], [lon]) with fractional Web Mercator [zoom]. */
data class MapCamera(
    val lat: Double,
    val lon: Double,
    val zoom: Double,
)

/** One geocoding hit from OpenStreetMap Nominatim. */
data class MapSearchResult(
    val displayName: String,
    val shortName: String,
    val lat: Double,
    val lon: Double,
)

/**
 * Pure EPSG:3857 Web Mercator projection helpers (unit-testable without Android).
 * One tile is [TILE_DP] logical dp wide; retina `@2x` tiles (512 px) are drawn
 * into that 256 dp square for sharp HiDPI rendering.
 */
object MapProjection {
    const val TILE_DP = 256.0
    const val MIN_LAT = -85.05112878
    const val MAX_LAT = 85.05112878
    const val MIN_ZOOM = 3.0
    const val MAX_ZOOM = 18.0
    private const val EARTH_CIRCUMFERENCE_M = 40_075_016.686

    fun clampLat(lat: Double): Double = lat.coerceIn(MIN_LAT, MAX_LAT)

    fun wrapLon(lon: Double): Double {
        var x = (lon + 180.0) % 360.0
        if (x < 0.0) x += 360.0
        return x - 180.0
    }

    fun worldSizeDp(zoom: Double): Double = TILE_DP * 2.0.pow(zoom)

    /** Converts geographic coordinates to continuous world coordinates in dp at [zoom]. */
    fun latLonToWorld(lat: Double, lon: Double, zoom: Double): Pair<Double, Double> {
        val clampedLat = clampLat(lat)
        val latRad = Math.toRadians(clampedLat)
        val scale = worldSizeDp(zoom)
        val x = (wrapLon(lon) + 180.0) / 360.0 * scale
        val y = (1.0 - ln(tan(latRad) + 1.0 / cos(latRad)) / PI) / 2.0 * scale
        return x to y
    }

    /** Inverse of [latLonToWorld]. */
    fun worldToLatLon(worldX: Double, worldY: Double, zoom: Double): Pair<Double, Double> {
        val scale = worldSizeDp(zoom)
        val lon = wrapLon(worldX / scale * 360.0 - 180.0)
        val n = PI - 2.0 * PI * (worldY / scale).coerceIn(0.0, 1.0)
        val lat = Math.toDegrees(atan(sinh(n)))
        return clampLat(lat) to lon
    }

    /** Ground distance in meters represented by 1 logical dp at ([lat], [zoom]). */
    fun metersPerDp(lat: Double, zoom: Double): Double {
        val cosLat = cos(Math.toRadians(clampLat(lat))).coerceAtLeast(0.01)
        return (EARTH_CIRCUMFERENCE_M * cosLat) / worldSizeDp(zoom)
    }

    /** Exact on-screen radius in logical dp for a circle of [radiusM] meters at ([lat], [zoom]). */
    fun radiusToDp(lat: Double, radiusM: Double, zoom: Double): Double =
        radiusM / metersPerDp(lat, zoom)

    /**
     * Picks a camera that frames every circle in [circles] cleanly inside a
     * viewport of ([widthDp] x [heightDp]) with [paddingDp] margin.
     */
    fun fitCircles(
        circles: List<MapCircle>,
        widthDp: Double = 320.0,
        heightDp: Double = 220.0,
        paddingDp: Double = 32.0,
    ): MapCamera {
        if (circles.isEmpty()) return MapCamera(0.0, 0.0, 2.5)

        var minLat = Double.POSITIVE_INFINITY
        var maxLat = Double.NEGATIVE_INFINITY
        var minLon = Double.POSITIVE_INFINITY
        var maxLon = Double.NEGATIVE_INFINITY
        for (c in circles) {
            val dLat = c.radiusM / 111_320.0
            val cosLat = cos(Math.toRadians(clampLat(c.lat))).coerceAtLeast(0.05)
            val dLon = c.radiusM / (111_320.0 * cosLat)
            minLat = min(minLat, clampLat(c.lat - dLat))
            maxLat = max(maxLat, clampLat(c.lat + dLat))
            minLon = min(minLon, c.lon - dLon)
            maxLon = max(maxLon, c.lon + dLon)
        }
        val centerLat = clampLat((minLat + maxLat) / 2.0)
        val centerLon = wrapLon((minLon + maxLon) / 2.0)

        // Compute span at zoom 0 in dp, then solve for the highest zoom that fits both axes.
        val (x1, y1) = latLonToWorld(maxLat, minLon, 0.0)
        val (x2, y2) = latLonToWorld(minLat, maxLon, 0.0)
        val spanX = kotlin.math.abs(x2 - x1).coerceAtLeast(1e-7)
        val spanY = kotlin.math.abs(y2 - y1).coerceAtLeast(1e-7)
        val availW = (widthDp - paddingDp * 2.0).coerceAtLeast(64.0)
        val availH = (heightDp - paddingDp * 2.0).coerceAtLeast(64.0)
        val zoomX = log2(availW / spanX)
        val zoomY = log2(availH / spanY)
        val zoom = min(zoomX, zoomY).coerceIn(MIN_ZOOM, 16.8)
        return MapCamera(centerLat, centerLon, zoom)
    }

    /** Picks a clean metric scale bar length (meters) and its width in dp. */
    fun scaleBar(lat: Double, zoom: Double, maxWidthDp: Double = 88.0): Pair<Double, Double> {
        val mPerDp = metersPerDp(lat, zoom)
        val maxMeters = mPerDp * maxWidthDp
        val steps = listOf(
            10.0, 20.0, 50.0, 100.0, 200.0, 500.0,
            1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0, 50_000.0, 100_000.0, 500_000.0,
        )
        val chosen = steps.lastOrNull { it <= maxMeters } ?: steps.first()
        return chosen to (chosen / mPerDp)
    }
}

/**
 * In-memory + disk-cached slippy tile loader for OpenStreetMap raster tiles.
 * Uses a single cache namespace (`osm-v1`) and tints tiles cleanly for dark mode
 * at draw time so light and dark themes share cached tiles.
 */
private object MapTileStore {
    private const val USER_AGENT = "Killjoy/0.1.0 (https://killjoy.day)"
    private val memory = object : LruCache<String, ImageBitmap>(160) {}
    private val inFlight = ConcurrentHashMap<String, Boolean>()
    private val fetchPermits = Semaphore(2)
    private val cleanedLegacyCache = AtomicBoolean(false)

    private fun key(z: Int, x: Int, y: Int): String = "$z/$x/$y"

    fun peek(z: Int, x: Int, y: Int): ImageBitmap? = memory.get(key(z, x, y))

    private fun cleanLegacyCartoCache(context: Context) {
        if (!cleanedLegacyCache.compareAndSet(false, true)) return
        val root = File(context.cacheDir, "map-tiles")
        runCatching { File(root, "light").deleteRecursively() }
        runCatching { File(root, "dark").deleteRecursively() }
    }

    suspend fun load(context: Context, z: Int, x: Int, y: Int): ImageBitmap? {
        val k = key(z, x, y)
        memory.get(k)?.let { return it }
        if (inFlight.putIfAbsent(k, true) != null) return null
        return try {
            withContext(Dispatchers.IO) {
                cleanLegacyCartoCache(context)
                val cacheDir = File(context.cacheDir, "map-tiles/osm-v1/$z/$x")
                val cacheFile = File(cacheDir, "$y.png")
                if (cacheFile.isFile && cacheFile.length() > 0L) {
                    val bmp = BitmapFactory.decodeFile(cacheFile.absolutePath)?.asImageBitmap()
                    if (bmp != null) {
                        memory.put(k, bmp)
                        return@withContext bmp
                    }
                }
                fetchPermits.withPermit {
                    val urls = listOf(
                        "https://tile.openstreetmap.org/$z/$x/$y.png",
                        "https://tile.openstreetmap.de/$z/$x/$y.png",
                    )
                    for (url in urls) {
                        val bytes = fetchBytes(url) ?: continue
                        val bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
                            ?: continue
                        runCatching {
                            cacheDir.mkdirs()
                            cacheFile.writeBytes(bytes)
                        }
                        memory.put(k, bmp)
                        return@withPermit bmp
                    }
                    null
                }
            }
        } finally {
            inFlight.remove(k)
        }
    }

    private fun fetchBytes(urlStr: String): ByteArray? = runCatching {
        val conn = (URL(urlStr).openConnection() as HttpURLConnection).apply {
            connectTimeout = 6_000
            readTimeout = 8_000
            requestMethod = "GET"
            setRequestProperty("User-Agent", USER_AGENT)
        }
        try {
            if (conn.responseCode in 200..299) {
                conn.inputStream.use { it.readBytes() }
            } else {
                null
            }
        } finally {
            conn.disconnect()
        }
    }.getOrNull()
}

/**
 * Invert + 180° hue-rotation color filter so standard OpenStreetMap tiles
 * render as a cohesive dark-mode map (preserving blue water and green parks).
 */
private val DarkMapColorFilter: ColorFilter = ColorFilter.colorMatrix(
    ColorMatrix(
        floatArrayOf(
            0.517f, -1.287f, -0.130f, 0f, 240f,
            -0.383f, -0.387f, -0.130f, 0f, 242f,
            -0.383f, -1.287f, 0.770f, 0f, 246f,
            0f, 0f, 0f, 1f, 0f,
        ),
    ),
)

/** Searches addresses and places via OpenStreetMap Nominatim (no API key required). */
suspend fun searchMapPlaces(query: String): Result<List<MapSearchResult>> = withContext(Dispatchers.IO) {
    runCatching {
        val trimmed = query.trim()
        if (trimmed.isEmpty()) return@runCatching emptyList()
        val encoded = URLEncoder.encode(trimmed, "UTF-8")
        val url = URL("https://nominatim.openstreetmap.org/search?format=json&limit=5&q=$encoded")
        val conn = (url.openConnection() as HttpURLConnection).apply {
            connectTimeout = 7_000
            readTimeout = 9_000
            requestMethod = "GET"
            setRequestProperty("User-Agent", "Killjoy/0.1.0 (https://killjoy.day)")
            setRequestProperty("Accept", "application/json")
        }
        val body = try {
            if (conn.responseCode !in 200..299) {
                error("Map search returned HTTP ${conn.responseCode}")
            }
            conn.inputStream.bufferedReader().use { it.readText() }
        } finally {
            conn.disconnect()
        }
        val arr = JSONArray(body)
        buildList {
            for (i in 0 until arr.length()) {
                val obj = arr.getJSONObject(i)
                val lat = obj.optString("lat").toDoubleOrNull() ?: continue
                val lon = obj.optString("lon").toDoubleOrNull() ?: continue
                val display = obj.optString("display_name").ifBlank { "$lat, $lon" }
                val short = display.split(",").take(2).joinToString(",").trim().ifBlank { display }
                add(MapSearchResult(displayName = display, shortName = short, lat = lat, lon = lon))
            }
        }
    }
}

/**
 * Real slippy-tile map showing saved [circles], an optional [activeCircle] being
 * placed/resized, and an optional [userLocation] beacon.
 *
 * When [interactive] is true, supports pan, pinch-to-zoom, tap-to-place pin,
 * zoom buttons, and a "My location" jump button.
 */
@Composable
fun PlaceMap(
    camera: MapCamera,
    circles: List<MapCircle>,
    modifier: Modifier = Modifier,
    height: Dp = 280.dp,
    activeCircle: MapCircle? = null,
    userLocation: Pair<Double, Double>? = null,
    userAccuracyM: Double? = null,
    interactive: Boolean = true,
    locating: Boolean = false,
    onCameraChange: ((MapCamera) -> Unit)? = null,
    onTapLocation: ((lat: Double, lon: Double) -> Unit)? = null,
    onMyLocationClick: (() -> Unit)? = null,
) {
    val context = LocalContext.current
    val density = LocalDensity.current
    val dark = isSystemInDarkTheme()
    val scope = rememberCoroutineScope()
    var tileTick by remember { mutableIntStateOf(0) }

    val currentCamera by rememberUpdatedState(camera)
    val currentOnCamera by rememberUpdatedState(onCameraChange)
    val currentOnTap by rememberUpdatedState(onTapLocation)

    val lineColor = colors.line
    val washColor = colors.wash
    val sunColor = colors.sun
    val pinkColor = colors.pink
    val pageColor = colors.page
    val inkColor = colors.ink
    val softColor = colors.soft

    val tileZ = floor(camera.zoom).toInt().coerceIn(3, 18)
    val tilesAtZ = 1 shl tileZ

    // Prefetch visible tiles whenever camera changes.
    LaunchedEffect(camera.lat, camera.lon, tileZ) {
        val (cx, cy) = MapProjection.latLonToWorld(camera.lat, camera.lon, tileZ.toDouble())
        val centerTx = floor(cx / MapProjection.TILE_DP).toInt()
        val centerTy = floor(cy / MapProjection.TILE_DP).toInt()
        for (dy in -2..2) {
            val ty = centerTy + dy
            if (ty < 0 || ty >= tilesAtZ) continue
            for (dx in -2..2) {
                val tx = ((centerTx + dx) % tilesAtZ + tilesAtZ) % tilesAtZ
                if (MapTileStore.peek(tileZ, tx, ty) == null) {
                    scope.launch {
                        val loaded = MapTileStore.load(context, tileZ, tx, ty)
                        if (loaded != null) tileTick++
                    }
                }
            }
        }
    }

    val gestureMod = if (interactive) {
        Modifier
            .pointerInput(Unit) {
                detectTransformGestures { centroid, pan, zoomFactor, _ ->
                    val cam = currentCamera
                    val newZoom = (cam.zoom + log2(zoomFactor.toDouble())).coerceIn(MapProjection.MIN_ZOOM, MapProjection.MAX_ZOOM)
                    val dpPerPx = 1.0 / density.density
                    val (cx, cy) = MapProjection.latLonToWorld(cam.lat, cam.lon, cam.zoom)
                    val dxDp = (centroid.x - size.width / 2.0) * dpPerPx
                    val dyDp = (centroid.y - size.height / 2.0) * dpPerPx
                    // World point under centroid before zoom.
                    val anchorWorldX = cx + dxDp
                    val anchorWorldY = cy + dyDp
                    val scaleRatio = 2.0.pow(newZoom - cam.zoom)
                    val newCenterWorldX = anchorWorldX * scaleRatio - dxDp - pan.x * dpPerPx
                    val newCenterWorldY = anchorWorldY * scaleRatio - dyDp - pan.y * dpPerPx
                    val (newLat, newLon) = MapProjection.worldToLatLon(newCenterWorldX, newCenterWorldY, newZoom)
                    currentOnCamera?.invoke(MapCamera(newLat, newLon, newZoom))
                }
            }
            .pointerInput(Unit) {
                detectTapGestures { offset ->
                    val onTap = currentOnTap ?: return@detectTapGestures
                    val cam = currentCamera
                    val dpPerPx = 1.0 / density.density
                    val (cx, cy) = MapProjection.latLonToWorld(cam.lat, cam.lon, cam.zoom)
                    val tapWx = cx + (offset.x - size.width / 2.0) * dpPerPx
                    val tapWy = cy + (offset.y - size.height / 2.0) * dpPerPx
                    val (tapLat, tapLon) = MapProjection.worldToLatLon(tapWx, tapWy, cam.zoom)
                    onTap(tapLat, tapLon)
                }
            }
    } else {
        Modifier
    }

    val (scaleMeters, scaleDp) = MapProjection.scaleBar(camera.lat, camera.zoom)

    Box(
        modifier
            .fillMaxWidth()
            .height(height)
            .clip(RoundedCornerShape(14.dp))
            .border(1.dp, lineColor, RoundedCornerShape(14.dp))
            .background(washColor)
            .then(gestureMod)
            .semantics {
                contentDescription = if (interactive) {
                    "Interactive map. Tap to place area center, drag to pan, pinch to zoom."
                } else {
                    "Map showing ${circles.size} saved area${if (circles.size == 1) "" else "s"}"
                }
            },
    ) {
        Canvas(Modifier.fillMaxSize()) {
            // Observe tileTick so loaded tiles trigger a redraw.
            @Suppress("UNUSED_VARIABLE")
            val tick = tileTick

            val pxPerDp = density.density.toDouble()
            val viewW = size.width.toDouble()
            val viewH = size.height.toDouble()
            val (centerWx, centerWy) = MapProjection.latLonToWorld(camera.lat, camera.lon, camera.zoom)

            // Draw raster map tiles.
            val zoomScale = 2.0.pow(camera.zoom - tileZ)
            val tilePx = MapProjection.TILE_DP * zoomScale * pxPerDp
            val leftTile = floor((centerWx - viewW / 2.0 / pxPerDp) / (MapProjection.TILE_DP * zoomScale)).toInt() - 1
            val rightTile = floor((centerWx + viewW / 2.0 / pxPerDp) / (MapProjection.TILE_DP * zoomScale)).toInt() + 1
            val topTile = floor((centerWy - viewH / 2.0 / pxPerDp) / (MapProjection.TILE_DP * zoomScale)).toInt() - 1
            val bottomTile = floor((centerWy + viewH / 2.0 / pxPerDp) / (MapProjection.TILE_DP * zoomScale)).toInt() + 1

            for (ty in topTile..bottomTile) {
                if (ty < 0 || ty >= tilesAtZ) continue
                for (txRaw in leftTile..rightTile) {
                    val tx = ((txRaw % tilesAtZ) + tilesAtZ) % tilesAtZ
                    val screenLeft = ((txRaw * MapProjection.TILE_DP * zoomScale - centerWx) * pxPerDp + viewW / 2.0).roundToInt()
                    val screenTop = ((ty * MapProjection.TILE_DP * zoomScale - centerWy) * pxPerDp + viewH / 2.0).roundToInt()
                    val dstSize = IntSize(tilePx.roundToInt() + 1, tilePx.roundToInt() + 1)

                    val tileFilter = if (dark) DarkMapColorFilter else null
                    val bmp = MapTileStore.peek(tileZ, tx, ty)
                    if (bmp != null) {
                        drawImage(
                            image = bmp,
                            dstOffset = IntOffset(screenLeft, screenTop),
                            dstSize = dstSize,
                            colorFilter = tileFilter,
                        )
                    } else if (tileZ > 3) {
                        // Fall back to parent tile quadrant while loading so panning never flashes blank.
                        val parent = MapTileStore.peek(tileZ - 1, tx / 2, ty / 2)
                        if (parent != null) {
                            val halfW = parent.width / 2
                            val halfH = parent.height / 2
                            drawImage(
                                image = parent,
                                srcOffset = IntOffset((tx % 2) * halfW, (ty % 2) * halfH),
                                srcSize = IntSize(halfW, halfH),
                                dstOffset = IntOffset(screenLeft, screenTop),
                                dstSize = dstSize,
                                colorFilter = tileFilter,
                            )
                        }
                    }
                }
            }

            fun latLonToPx(lat: Double, lon: Double): Offset {
                val (wx, wy) = MapProjection.latLonToWorld(lat, lon, camera.zoom)
                val sx = (wx - centerWx) * pxPerDp + viewW / 2.0
                val sy = (wy - centerWy) * pxPerDp + viewH / 2.0
                return Offset(sx.toFloat(), sy.toFloat())
            }

            // Draw saved/existing place circles.
            for (c in circles) {
                val center = latLonToPx(c.lat, c.lon)
                val rPx = (MapProjection.radiusToDp(c.lat, c.radiusM, camera.zoom) * pxPerDp).toFloat()
                    .coerceAtLeast(6.dp.toPx())
                val strokeColor = when {
                    c.pendingRemove -> pinkColor
                    c.matched -> inkColor
                    else -> inkColor.copy(alpha = 0.85f)
                }
                drawCircle(
                    color = strokeColor.copy(alpha = if (c.matched) 0.24f else 0.16f),
                    radius = rPx,
                    center = center,
                )
                drawCircle(
                    color = strokeColor,
                    radius = rPx,
                    center = center,
                    style = Stroke(
                        width = 1.8.dp.toPx(),
                        pathEffect = if (c.pendingRemove) {
                            PathEffect.dashPathEffect(floatArrayOf(6.dp.toPx(), 4.dp.toPx()))
                        } else {
                            null
                        },
                    ),
                )
                drawCircle(pageColor, radius = 4.5.dp.toPx(), center = center)
                drawCircle(strokeColor, radius = 3.dp.toPx(), center = center)
            }

            // Draw active draft circle being placed/sized.
            activeCircle?.let { c ->
                val center = latLonToPx(c.lat, c.lon)
                val rPx = (MapProjection.radiusToDp(c.lat, c.radiusM, camera.zoom) * pxPerDp).toFloat()
                    .coerceAtLeast(8.dp.toPx())
                val activeStroke = if (dark) sunColor else inkColor
                drawCircle(
                    color = sunColor.copy(alpha = 0.25f),
                    radius = rPx,
                    center = center,
                )
                drawCircle(
                    color = activeStroke,
                    radius = rPx,
                    center = center,
                    style = Stroke(width = 2.4.dp.toPx()),
                )
                // Crosshair + beacon pin
                drawCircle(pageColor, radius = 7.dp.toPx(), center = center)
                drawCircle(activeStroke, radius = 4.5.dp.toPx(), center = center)
            }

            // Draw user's live GPS location beacon.
            userLocation?.let { (uLat, uLon) ->
                val pos = latLonToPx(uLat, uLon)
                if (userAccuracyM != null && userAccuracyM > 0.0) {
                    val accPx = (MapProjection.radiusToDp(uLat, userAccuracyM, camera.zoom) * pxPerDp).toFloat()
                        .coerceIn(10.dp.toPx(), 120.dp.toPx())
                    drawCircle(inkColor.copy(alpha = 0.14f), radius = accPx, center = pos)
                }
                drawCircle(Color.White, radius = 6.dp.toPx(), center = pos)
                drawCircle(Color(0xFF1D74F5), radius = 4.2.dp.toPx(), center = pos)
            }
        }

        // Bottom-left: metric scale bar & attribution
        Column(
            Modifier
                .align(Alignment.BottomStart)
                .padding(8.dp),
            verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            Row(
                Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .background(pageColor.copy(alpha = 0.86f))
                    .padding(horizontal = 6.dp, vertical = 3.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Box(
                    Modifier
                        .size(width = scaleDp.dp.coerceIn(22.dp, 88.dp), height = 2.dp)
                        .background(inkColor),
                )
                Text(formatRadius(scaleMeters), style = KilljoyType.tick, color = inkColor)
            }
            Text(
                "© OpenStreetMap",
                style = KilljoyType.tick,
                color = softColor,
                modifier = Modifier
                    .clip(RoundedCornerShape(4.dp))
                    .background(pageColor.copy(alpha = 0.72f))
                    .padding(horizontal = 5.dp, vertical = 1.dp),
            )
        }

        // Interactive overlay controls (top-right zoom, bottom-right my location)
        if (interactive) {
            Column(
                Modifier
                    .align(Alignment.TopEnd)
                    .padding(8.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                MapControlButton("+", "Zoom in") {
                    onCameraChange?.invoke(camera.copy(zoom = (camera.zoom + 1.0).coerceAtMost(MapProjection.MAX_ZOOM)))
                }
                MapControlButton("−", "Zoom out") {
                    onCameraChange?.invoke(camera.copy(zoom = (camera.zoom - 1.0).coerceAtLeast(MapProjection.MIN_ZOOM)))
                }
            }

            if (onMyLocationClick != null) {
                Box(
                    Modifier
                        .align(Alignment.BottomEnd)
                        .padding(8.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(pageColor.copy(alpha = 0.92f))
                        .border(1.dp, lineColor, RoundedCornerShape(10.dp))
                        .clickable(enabled = !locating, role = Role.Button, onClick = onMyLocationClick)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    Text(
                        if (locating) "Locating…" else "My location",
                        style = KilljoyType.tick,
                        color = inkColor,
                    )
                }
            }
        }
    }
}

@Composable
private fun MapControlButton(symbol: String, description: String, onClick: () -> Unit) {
    Box(
        Modifier
            .size(36.dp)
            .clip(CircleShape)
            .background(colors.page.copy(alpha = 0.92f))
            .border(1.dp, colors.line, CircleShape)
            .clickable(onClickLabel = description, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) {
        Text(symbol, style = KilljoyType.strong, color = colors.ink)
    }
}
