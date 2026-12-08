package day.killjoy.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class MapProjectionTest {
    @Test
    fun latLonRoundTripsThroughWebMercatorWorldCoordinates() {
        val points = listOf(
            -33.8688 to 151.2093, // Sydney
            37.7749 to -122.4194, // San Francisco
            51.5074 to -0.1278,   // London
            0.0 to 0.0,           // Null Island
        )
        for (zoom in listOf(3.0, 10.5, 15.0, 17.5)) {
            for ((lat, lon) in points) {
                val (wx, wy) = MapProjection.latLonToWorld(lat, lon, zoom)
                val (lat2, lon2) = MapProjection.worldToLatLon(wx, wy, zoom)
                assertEquals("lat mismatch at zoom $zoom", lat, lat2, 1e-6)
                assertEquals("lon mismatch at zoom $zoom", lon, lon2, 1e-6)
            }
        }
    }

    @Test
    fun radiusToDpScalesWithLatitudeAndZoom() {
        val eqZ15 = MapProjection.radiusToDp(0.0, 200.0, 15.0)
        val eqZ16 = MapProjection.radiusToDp(0.0, 200.0, 16.0)
        // Each zoom level doubles linear pixel/dp scale.
        assertEquals(eqZ15 * 2.0, eqZ16, 1e-6)

        // Higher latitude has larger Web Mercator scale for the same ground meters.
        val sydneyZ15 = MapProjection.radiusToDp(-33.8688, 200.0, 15.0)
        assertTrue(sydneyZ15 > eqZ15)
    }

    @Test
    fun fitCirclesCentersAndFramesMultipleCircles() {
        val circles = listOf(
            MapCircle(lat = -33.8688, lon = 151.2093, radiusM = 200.0),
            MapCircle(lat = -33.8750, lon = 151.2150, radiusM = 300.0),
        )
        val cam = MapProjection.fitCircles(circles, widthDp = 320.0, heightDp = 200.0, paddingDp = 24.0)
        assertTrue("center lat between circles", cam.lat in -33.876..-33.868)
        assertTrue("center lon between circles", cam.lon in 151.208..151.216)
        assertTrue("reasonable neighborhood zoom", cam.zoom in 12.0..16.5)

        // Every circle's center should project well within the viewport.
        val (cx, cy) = MapProjection.latLonToWorld(cam.lat, cam.lon, cam.zoom)
        for (c in circles) {
            val (wx, wy) = MapProjection.latLonToWorld(c.lat, c.lon, cam.zoom)
            assertTrue(kotlin.math.abs(wx - cx) < 160.0)
            assertTrue(kotlin.math.abs(wy - cy) < 100.0)
        }
    }

    @Test
    fun scaleBarPicksReadableMetricSteps() {
        val (meters, dp) = MapProjection.scaleBar(-33.8688, 15.0, maxWidthDp = 88.0)
        assertTrue(meters in 50.0..500.0)
        assertTrue(dp in 20.0..88.5)
    }
}
