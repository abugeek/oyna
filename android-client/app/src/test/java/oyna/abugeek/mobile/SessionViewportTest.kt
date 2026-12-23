package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionViewportTest {
    @Test
    fun fitModeMapsSurfaceCornersAccurately() {
        // 2400x1080 phone (20:9) with centered 1920x1080 surface (16:9).
        val transform = SessionViewport.computeTransform(
            containerWidth = 2400,
            containerHeight = 1080,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            scaleMode = DisplayScaleMode.FIT,
            requestedZoom = 1.0f,
            requestedPanX = 500f,
            requestedPanY = 500f,
        )
        assertEquals(1.0f, transform.totalScale, 0.001f)
        assertEquals(0f, transform.panX, 0.001f)
        assertEquals(0f, transform.panY, 0.001f)

        // Surface left = (2400 - 1920) / 2 = 240
        val center = SessionViewport.mapPoint(
            x = 1200f,
            y = 540f,
            surfaceLeft = 240f,
            surfaceTop = 0f,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            totalScale = transform.totalScale,
            panX = transform.panX,
            panY = transform.panY,
            inputWidth = 1920,
            inputHeight = 1080,
        )
        assertEquals(960, center.first)
        assertEquals(540, center.second)

        val topLeft = SessionViewport.mapPoint(
            x = 240f,
            y = 0f,
            surfaceLeft = 240f,
            surfaceTop = 0f,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            totalScale = transform.totalScale,
            panX = transform.panX,
            panY = transform.panY,
            inputWidth = 1920,
            inputHeight = 1080,
        )
        assertEquals(0, topLeft.first)
        assertEquals(0, topLeft.second)
    }

    @Test
    fun fillModeCoversWiderPhoneAndRemapsTouches() {
        // 2400x1080 phone with 1920x1080 video -> FILL scales by 2400/1920 = 1.25x.
        val transform = SessionViewport.computeTransform(
            containerWidth = 2400,
            containerHeight = 1080,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            scaleMode = DisplayScaleMode.FILL,
            requestedZoom = 1.0f,
            requestedPanX = 0f,
            requestedPanY = 0f,
        )
        assertEquals(1.25f, transform.baseScale, 0.001f)
        assertEquals(1.25f, transform.totalScale, 0.001f)
        assertEquals(0f, transform.maxPanX, 0.001f)
        // Rendered height = 1080 * 1.25 = 1350 -> maxPanY = (1350 - 1080) / 2 = 135
        assertEquals(135f, transform.maxPanY, 0.01f)

        // Left screen edge (x=0) maps directly to x=0 on host!
        val leftEdge = SessionViewport.mapPoint(
            x = 0f,
            y = 540f,
            surfaceLeft = 240f,
            surfaceTop = 0f,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            totalScale = transform.totalScale,
            panX = 0f,
            panY = 0f,
            inputWidth = 1920,
            inputHeight = 1080,
        )
        assertEquals(0, leftEdge.first)
        assertEquals(540, leftEdge.second)

        // Top screen edge (y=0) is 135px below rendered top (-135) -> v = 135/1350 = 0.1
        val topEdge = SessionViewport.mapPoint(
            x = 1200f,
            y = 0f,
            surfaceLeft = 240f,
            surfaceTop = 0f,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            totalScale = transform.totalScale,
            panX = 0f,
            panY = 0f,
            inputWidth = 1920,
            inputHeight = 1080,
        )
        assertEquals(960, topEdge.first)
        assertEquals(108, topEdge.second)
    }

    @Test
    fun zoomedAndPannedTouchMapsToExactHostPixel() {
        // 1920x1080 container with 1920x1080 surface at 2.0x zoom, panned right (+960 -> shows left edge).
        val transform = SessionViewport.computeTransform(
            containerWidth = 1920,
            containerHeight = 1080,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            scaleMode = DisplayScaleMode.FIT,
            requestedZoom = 2.0f,
            requestedPanX = 2000f, // clamps to +960
            requestedPanY = 2000f, // clamps to +540
        )
        assertEquals(960f, transform.panX, 0.01f)
        assertEquals(540f, transform.panY, 0.01f)

        // With pan=(+960, +540) at 2x, top-left quadrant [0..960, 0..540] of the host fills the screen.
        val screenCenter = SessionViewport.mapPoint(
            x = 960f,
            y = 540f,
            surfaceLeft = 0f,
            surfaceTop = 0f,
            surfaceWidth = 1920,
            surfaceHeight = 1080,
            totalScale = transform.totalScale,
            panX = transform.panX,
            panY = transform.panY,
            inputWidth = 1920,
            inputHeight = 1080,
        )
        // u = 960 / 3840 = 0.25 -> 480; v = 540 / 2160 = 0.25 -> 270
        assertEquals(480, screenCenter.first)
        assertEquals(270, screenCenter.second)
    }

    @Test
    fun audioOutputRouteFlagsMatchWireContract() {
        assertTrue(AudioOutputRoute.THIS_DEVICE.playsOnClient)
        assertTrue(AudioOutputRoute.THIS_DEVICE.mutesHost)

        assertFalse(AudioOutputRoute.HOST.playsOnClient)
        assertFalse(AudioOutputRoute.HOST.mutesHost)

        assertTrue(AudioOutputRoute.BOTH.playsOnClient)
        assertFalse(AudioOutputRoute.BOTH.mutesHost)

        assertEquals(AudioOutputRoute.BOTH, AudioOutputRoute.fromPref("both"))
        assertEquals(AudioOutputRoute.HOST, AudioOutputRoute.fromPref("host"))
        assertEquals(AudioOutputRoute.THIS_DEVICE, AudioOutputRoute.fromPref("unknown"))

        for (mode in TouchMode.entries) assertEquals(mode, TouchMode.fromPref(mode.prefValue))
        assertEquals(TouchMode.DIRECT, TouchMode.fromPref(null))
    }

    /** Only the code Oyna's own scanner read skips the question before adding. */
    @Test
    fun aLinkFromOutsideIsNotTakenAsScanned() {
        assertFalse(ScannedHere.has("oyna://p#one"))
        ScannedHere.mark("oyna://p#one")
        assertTrue(ScannedHere.has("oyna://p#one"))
        assertFalse(ScannedHere.has("oyna://p#two"))
    }
}
