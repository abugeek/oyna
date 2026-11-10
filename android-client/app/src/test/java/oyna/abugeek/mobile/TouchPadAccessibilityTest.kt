package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchEntryFfi
import uniffi.oyna_viewer_ffi.TouchPlacementFfi

/**
 * The on-screen gamepad as a screen reader sees it, which is the plan's check
 * for 06-M6.
 *
 * The overlay draws everything itself, so TalkBack would otherwise find one
 * anonymous view. These tests hold the tree to the same rules the finger
 * follows: the same rectangles, the smallest control wins, and a hidden control
 * is not announced.
 */
class TouchPadAccessibilityTest {
    private fun placement(
        x: Float,
        y: Float,
        width: Float,
        height: Float,
        visible: Boolean = true,
        scalePercent: UShort = 100u,
    ) = TouchPlacementFfi(
        x = x,
        y = y,
        width = width,
        height = height,
        scalePercent = scalePercent,
        opacityPercent = 45u,
        visible = visible,
    )

    private fun entry(
        control: TouchControlFfi,
        x: Float,
        y: Float,
        w: Float,
        h: Float,
        visible: Boolean = true,
        scalePercent: UShort = 100u,
    ) = TouchEntryFfi(
        control = control,
        placement = placement(x, y, w, h, visible, scalePercent),
    )

    /** A 1000×1000 viewport with the controls at known places. */
    private fun entries() = listOf(
        entry(TouchControlFfi.LEFT_STICK, 0.15f, 0.75f, 0.2f, 0.2f),
        entry(TouchControlFfi.RIGHT_STICK, 0.85f, 0.75f, 0.2f, 0.2f),
        entry(TouchControlFfi.LOOK_AREA, 0.75f, 0.5f, 0.5f, 1.0f),
        entry(TouchControlFfi.DPAD, 0.15f, 0.25f, 0.16f, 0.16f),
        entry(TouchControlFfi.A, 0.86f, 0.30f, 0.08f, 0.08f),
        entry(TouchControlFfi.B, 0.78f, 0.38f, 0.08f, 0.08f),
        entry(TouchControlFfi.LEFT_BUMPER, 0.2f, 0.1f, 0.1f, 0.06f),
        entry(TouchControlFfi.RIGHT_TRIGGER, 0.8f, 0.03f, 0.1f, 0.06f),
    )

    @Test
    fun everyControlHasItsOwnName() {
        val labels = TouchControlFfi.entries.map { TouchPadAccessibility.labelOf(it) }
        assertEquals(TouchControlFfi.entries.size, labels.toSet().size)
        // A zero resource id is what a missing string looks like; a control
        // added without a name would be announced as nothing.
        assertTrue(labels.all { it != 0 })
    }

    @Test
    fun everyVisibleControlBecomesANode() {
        val nodes = TouchPadAccessibility.nodes(entries(), 1000, 1000)
        assertEquals(entries().size, nodes.size)
        assertEquals(
            entries().map { it.control }.toSet(),
            nodes.map { it.control }.toSet(),
        )
    }

    @Test
    fun aHiddenControlIsNotAnnounced() {
        val entries = entries().map {
            if (it.control == TouchControlFfi.GUIDE) {
                TouchEntryFfi(it.control, placement(0.5f, 0.5f, 0.1f, 0.1f, visible = false))
            } else {
                it
            }
        } + entry(TouchControlFfi.GUIDE, 0.5f, 0.5f, 0.1f, 0.1f, visible = false)
        val nodes = TouchPadAccessibility.nodes(entries, 1000, 1000)
        assertTrue(nodes.none { it.control == TouchControlFfi.GUIDE })
    }

    @Test
    fun theLookAreaComesLast() {
        val nodes = TouchPadAccessibility.nodes(entries(), 1000, 1000)
        // The look area covers the right half; a swipe must reach the buttons
        // inside it before the region that contains them.
        assertEquals(TouchControlFfi.LOOK_AREA, nodes.last().control)
    }

    @Test
    fun aNodeSitsWhereTheFingerWouldHit() {
        val nodes = TouchPadAccessibility.nodes(entries(), 1000, 1000)
        val a = nodes.first { it.control == TouchControlFfi.A }
        // Centre 0.86, 0.30 of a 1000×1000 view, 0.08 of the shorter side.
        assertEquals(860f, a.rect.centreX, 0.001f)
        assertEquals(300f, a.rect.centreY, 0.001f)
        assertEquals(80f, a.rect.width, 0.001f)
        assertEquals(80f, a.rect.height, 0.001f)
    }

    @Test
    fun theSmallestControlUnderAPointWins() {
        val nodes = TouchPadAccessibility.nodes(entries(), 1000, 1000)
        // The A button is drawn over the look area; a screen reader must find
        // the button, not the region behind it.
        val hit = TouchPadAccessibility.nodeAt(nodes, 860f, 300f)
        assertNotNull(hit)
        assertEquals(TouchControlFfi.A, hit!!.control)
    }

    @Test
    fun aPointOnNothingIsNoNode() {
        val nodes = TouchPadAccessibility.nodes(entries(), 1000, 1000)
        // The left half above the stick: no control is there.
        assertNull(TouchPadAccessibility.nodeAt(nodes, 100f, 500f))
    }

    @Test
    fun theLargerControlsPresetGrowsTheNodesToo() {
        val plain = TouchPadAccessibility.nodes(entries(), 1000, 1000)
        val bigger = TouchPadAccessibility.nodes(
            entries().map {
                TouchEntryFfi(
                    it.control,
                    it.placement.copy(scalePercent = 150u),
                )
            },
            1000,
            1000,
        )
        val plainA = plain.first { it.control == TouchControlFfi.A }
        val biggerA = bigger.first { it.control == TouchControlFfi.A }
        assertEquals(plainA.rect.width * 1.5f, biggerA.rect.width, 0.001f)
        // Bigger, not moved: the centre is the same.
        assertEquals(plainA.rect.centreX, biggerA.rect.centreX, 0.001f)
    }

    @Test
    fun aViewWithNoSizeHasNoNodes() {
        assertTrue(TouchPadAccessibility.nodes(entries(), 0, 0).isEmpty())
    }

    @Test
    fun aScreenReaderPressHoldsTheButtonAndThenLetsItGo() {
        val pad = TouchPadState(entries()).also { it.setViewport(1000, 1000) }
        assertTrue(pad.press(TouchControlFfi.A))
        assertEquals(PadButtons.A, pad.reading().buttons and PadButtons.A)
        assertTrue(pad.releasePress())
        assertEquals(0, pad.reading().buttons and PadButtons.A)
    }

    @Test
    fun aPressOnAHiddenControlIsRefused() {
        val pad = TouchPadState(
            listOf(entry(TouchControlFfi.GUIDE, 0.5f, 0.5f, 0.1f, 0.1f, visible = false)),
        ).also { it.setViewport(1000, 1000) }
        assertFalse(pad.press(TouchControlFfi.GUIDE))
        assertEquals(0, pad.reading().buttons)
    }

    @Test
    fun aPressDoesNotDisturbAFinger() {
        val pad = TouchPadState(entries()).also { it.setViewport(1000, 1000) }
        assertTrue(pad.down(0, 860f, 300f))
        assertTrue(pad.press(TouchControlFfi.B))
        // Both are held: the screen reader's press is its own pointer.
        assertEquals(PadButtons.A or PadButtons.B, pad.reading().buttons)
        pad.releasePress()
        assertEquals(PadButtons.A, pad.reading().buttons)
        assertEquals(TouchControlFfi.A, pad.ownerOf(0))
    }
}
