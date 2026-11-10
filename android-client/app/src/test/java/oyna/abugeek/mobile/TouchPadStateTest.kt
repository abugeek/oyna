package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.oyna_viewer_ffi.LeftStickModeFfi
import uniffi.oyna_viewer_ffi.RightSideModeFfi
import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchEntryFfi
import uniffi.oyna_viewer_ffi.TouchPlacementFfi

/**
 * The on-screen gamepad's pointer ownership, which is the plan's check for
 * 06-M2.
 *
 * These run on the JVM because the rule is not about Android: a control owns
 * the pointer that started on it until it lifts, and the reading follows from
 * that. The view only draws and forwards.
 */
class TouchPadStateTest {
    private fun placement(
        x: Float,
        y: Float,
        width: Float,
        height: Float,
        visible: Boolean = true,
    ) = TouchPlacementFfi(
        x = x,
        y = y,
        width = width,
        height = height,
        scalePercent = 100u,
        opacityPercent = 45u,
        visible = visible,
    )

    private fun entry(control: TouchControlFfi, x: Float, y: Float, w: Float, h: Float) =
        TouchEntryFfi(control = control, placement = placement(x, y, w, h))

    /** A 1000×1000 viewport with the controls at known places. */
    private fun state(
        leftStickMode: LeftStickModeFfi = LeftStickModeFfi.FIXED,
        rightSideMode: RightSideModeFfi = RightSideModeFfi.RIGHT_STICK,
    ) = TouchPadState(
        entries = listOf(
            entry(TouchControlFfi.LEFT_STICK, 0.15f, 0.75f, 0.2f, 0.2f),
            entry(TouchControlFfi.RIGHT_STICK, 0.85f, 0.75f, 0.2f, 0.2f),
            entry(TouchControlFfi.LOOK_AREA, 0.75f, 0.5f, 0.5f, 1.0f),
            entry(TouchControlFfi.DPAD, 0.15f, 0.25f, 0.16f, 0.16f),
            entry(TouchControlFfi.A, 0.86f, 0.30f, 0.08f, 0.08f),
            entry(TouchControlFfi.B, 0.78f, 0.38f, 0.08f, 0.08f),
            entry(TouchControlFfi.LEFT_BUMPER, 0.2f, 0.1f, 0.1f, 0.06f),
            entry(TouchControlFfi.RIGHT_TRIGGER, 0.8f, 0.03f, 0.1f, 0.06f),
        ),
        leftStickMode = leftStickMode,
        rightSideMode = rightSideMode,
    ).also { it.setViewport(1000, 1000) }

    @Test
    fun aPointerIsOwnedByTheControlItLandsOn() {
        val pad = state()
        assertTrue(pad.down(0, 860f, 300f))
        assertEquals(TouchControlFfi.A, pad.ownerOf(0))
        assertEquals(PadButtons.A, pad.reading().buttons and PadButtons.A)
    }

    @Test
    fun aPointerKeepsItsControlWhileItSlidesOff() {
        val pad = state()
        pad.down(0, 860f, 300f)
        // A thumb that rolls off the button is still pressing it: releasing on
        // a slide would drop a held button mid-jump.
        assertTrue(pad.move(0, 100f, 900f))
        assertEquals(TouchControlFfi.A, pad.ownerOf(0))
        assertEquals(PadButtons.A, pad.reading().buttons and PadButtons.A)
    }

    @Test
    fun aSecondPointerTakesADifferentControl() {
        val pad = state()
        assertTrue(pad.down(0, 150f, 750f))
        assertTrue(pad.down(1, 860f, 300f))
        assertEquals(TouchControlFfi.LEFT_STICK, pad.ownerOf(0))
        assertEquals(TouchControlFfi.A, pad.ownerOf(1))
        assertEquals(2, pad.pointerCount)
        assertEquals(PadButtons.A, pad.reading().buttons and PadButtons.A)
    }

    @Test
    fun aButtonOverTheLookAreaWins() {
        val pad = state()
        // A sits inside the look area's rectangle; the smaller control wins, or
        // the buttons would be unreachable.
        assertEquals(TouchControlFfi.A, pad.controlAt(860f, 300f))
    }

    @Test
    fun theLookAreaOnlyTakesAPointerNothingElseWanted() {
        val pad = state()
        assertEquals(TouchControlFfi.LOOK_AREA, pad.controlAt(600f, 500f))
        // The look area is the right half, so it is a target even where the
        // right stick is drawn: a thumb that lands beside the stick still aims.
        assertEquals(TouchControlFfi.LOOK_AREA, pad.controlAt(600f, 200f))
    }

    @Test
    fun theLookAreaFeedsTheRightStickUnlessTheRightSideIsRelativeMouse() {
        // The look area is the right half, centred at (750, 500) with a 250 px
        // radius, so 125 px right is half deflection.
        val pad = state()
        pad.down(0, 750f, 500f)
        pad.move(0, 875f, 500f)
        assertEquals(0.5f, pad.reading().rightStickX, 0.001f)

        // In relative-mouse mode the look area drives the pointer instead, so
        // it must not also move the stick (plan 06 M5).
        val mouse = state(rightSideMode = RightSideModeFfi.RELATIVE_MOUSE)
        mouse.down(0, 750f, 500f)
        mouse.move(0, 875f, 500f)
        assertEquals(0f, mouse.reading().rightStickX, 0.001f)
    }

    @Test
    fun aPointerThatLandsOnNothingIsNotClaimed() {
        val pad = state()
        // Left of the look area and clear of every control: the picture.
        assertFalse(pad.down(0, 400f, 500f))
        assertEquals(0, pad.pointerCount)
    }

    @Test
    fun aStickReadsItsOffsetWithYUp() {
        val pad = state()
        // The left stick is centred at (150, 750) with a 200 px box, so a
        // radius of 100.
        pad.down(0, 150f, 750f)
        pad.move(0, 200f, 700f)
        val reading = pad.reading()
        assertEquals(0.5f, reading.leftStickX, 0.001f)
        // Screen Y points down, so moving up is a positive stick Y.
        assertEquals(0.5f, reading.leftStickY, 0.001f)
    }

    @Test
    fun aStickIsClampedToTheUnitCircle() {
        val pad = state()
        pad.down(0, 150f, 750f)
        // Far outside the stick: the reading is a direction, not a distance.
        pad.move(0, 1150f, 750f)
        val reading = pad.reading()
        assertEquals(1f, reading.leftStickX, 0.001f)
        assertEquals(0f, reading.leftStickY, 0.001f)
    }

    @Test
    fun aFloatingStickStartsWhereTheThumbLands() {
        val pad = state(leftStickMode = LeftStickModeFfi.FLOATING)
        // The thumb lands inside the drawn stick, and the stick moves there.
        pad.down(0, 150f, 750f)
        assertEquals(TouchPadState.Point(150f, 750f), pad.floatingOrigin)
        pad.move(0, 200f, 750f)
        assertEquals(0.5f, pad.reading().leftStickX, 0.001f)
        pad.up(0)
        assertNull(pad.floatingOrigin)
    }

    @Test
    fun theDpadIsEightWayWithADeadzone() {
        val pad = state()
        // The D-pad is centred at (150, 250) with a 160 px box, so a radius of
        // 80 and a deadzone of 28 px.
        pad.down(0, 150f, 250f)
        assertEquals(0, pad.reading().buttons)
        pad.move(0, 150f, 200f)
        assertEquals(PadButtons.DPAD_UP, pad.reading().buttons)
        pad.move(0, 200f, 200f)
        assertEquals(
            PadButtons.DPAD_UP or PadButtons.DPAD_RIGHT,
            pad.reading().buttons,
        )
        pad.move(0, 100f, 250f)
        assertEquals(PadButtons.DPAD_LEFT, pad.reading().buttons)
    }

    @Test
    fun liftingOneOfTwoPointersOnTheSameControlKeepsItHeld() {
        val pad = state()
        pad.down(0, 860f, 300f)
        pad.down(1, 855f, 305f)
        assertEquals(TouchControlFfi.A, pad.ownerOf(1))
        pad.up(0)
        assertEquals(PadButtons.A, pad.reading().buttons and PadButtons.A)
        pad.up(1)
        assertEquals(0, pad.reading().buttons and PadButtons.A)
    }

    @Test
    fun releaseAllDropsEveryPointer() {
        val pad = state()
        pad.down(0, 150f, 750f)
        pad.down(1, 860f, 300f)
        pad.releaseAll()
        assertEquals(0, pad.pointerCount)
        assertEquals(0, pad.reading().buttons)
        assertEquals(0f, pad.reading().leftStickX, 0.001f)
    }

    @Test
    fun aHiddenControlIsNotDrawnAndNotHit() {
        val pad = TouchPadState(
            entries = listOf(
                TouchEntryFfi(
                    control = TouchControlFfi.GUIDE,
                    placement = placement(0.5f, 0.5f, 0.1f, 0.1f, visible = false),
                ),
            ),
        ).also { it.setViewport(1000, 1000) }
        assertNull(pad.controlAt(500f, 500f))
        assertFalse(pad.down(0, 500f, 500f))
    }

    @Test
    fun theLookAreaReportsItsTravelInRelativeMouseMode() {
        val pad = state(rightSideMode = RightSideModeFfi.RELATIVE_MOUSE)
        pad.down(0, 600f, 500f)
        pad.move(0, 640f, 470f)
        val delta = pad.takeLookDelta()
        assertEquals(40f, delta!!.x, 0.001f)
        assertEquals(-30f, delta.y, 0.001f)
        // Reading it clears it, so a caller that polls twice does not move the
        // pointer twice for one drag.
        assertNull(pad.takeLookDelta())
    }

    @Test
    fun theLookAreaAccumulatesAcrossEvents() {
        val pad = state(rightSideMode = RightSideModeFfi.RELATIVE_MOUSE)
        pad.down(0, 600f, 500f)
        // A fast flick arrives as several events; the total is what moves the
        // pointer, so a late frame does not lose part of the travel.
        pad.move(0, 610f, 500f)
        pad.move(0, 620f, 500f)
        pad.move(0, 630f, 500f)
        assertEquals(30f, pad.takeLookDelta()!!.x, 0.001f)
    }

    @Test
    fun theLookAreaReportsNothingInRightStickMode() {
        val pad = state(rightSideMode = RightSideModeFfi.RIGHT_STICK)
        pad.down(0, 600f, 500f)
        pad.move(0, 700f, 500f)
        assertNull(pad.takeLookDelta())
    }

    @Test
    fun liftingTheLookAreaStopsTheTravel() {
        val pad = state(rightSideMode = RightSideModeFfi.RELATIVE_MOUSE)
        pad.down(0, 600f, 500f)
        pad.move(0, 640f, 500f)
        pad.up(0)
        pad.takeLookDelta()
        // A new press starts from where the thumb lands, not from the old one.
        pad.down(1, 900f, 500f)
        pad.move(1, 910f, 500f)
        assertEquals(10f, pad.takeLookDelta()!!.x, 0.001f)
    }

    @Test
    fun theTriggersAndBumpersAreDigital() {
        val pad = state()
        pad.down(0, 200f, 100f)
        assertEquals(PadButtons.LEFT_SHOULDER, pad.reading().buttons)
        pad.down(1, 800f, 30f)
        assertEquals(1f, pad.reading().rightTrigger, 0.001f)
    }
}
