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
 * The on-screen gamepad's editor, which is the plan's check for 06-M4.
 *
 * These run on the JVM because the editor's own logic is not about Android: a
 * drag keeps the grip, the eye wins over the body, and a pinch is relative to
 * the size it started from. The clamping and the schema are Rust and are tested
 * there; this fake stands in for the handle so the editor can be exercised
 * without the native library.
 */
class TouchPadEditorTest {
    /** A layout that stores what it is told, without Rust's clamping. */
    private class FakeLayout(entries: List<TouchEntryFfi>) : TouchLayoutEdits {
        private val stored = entries.toMutableList()

        override fun entries(): List<TouchEntryFfi> = stored.toList()

        override fun placement(control: TouchControlFfi): TouchPlacementFfi? =
            stored.firstOrNull { it.control == control }?.placement

        override fun moveControl(control: TouchControlFfi, x: Float, y: Float): Boolean {
            val index = stored.indexOfFirst { it.control == control }
            if (index < 0) return false
            stored[index] = stored[index].copy(
                placement = stored[index].placement.copy(x = x, y = y),
            )
            return true
        }

        override fun resizeControl(control: TouchControlFfi, percent: UShort): Boolean {
            val index = stored.indexOfFirst { it.control == control }
            if (index < 0) return false
            stored[index] = stored[index].copy(
                placement = stored[index].placement.copy(scalePercent = percent),
            )
            return true
        }

        override fun setVisible(control: TouchControlFfi, visible: Boolean): Boolean {
            val index = stored.indexOfFirst { it.control == control }
            if (index < 0) return false
            stored[index] = stored[index].copy(
                placement = stored[index].placement.copy(visible = visible),
            )
            return true
        }

        override fun reset() {
            stored.clear()
            stored.addAll(defaults)
        }

        val defaults: List<TouchEntryFfi> = entries
    }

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
    ) = TouchEntryFfi(control = control, placement = placement(x, y, w, h, visible))

    private fun entries() = listOf(
        entry(TouchControlFfi.LEFT_STICK, 0.15f, 0.75f, 0.2f, 0.2f),
        entry(TouchControlFfi.RIGHT_STICK, 0.85f, 0.75f, 0.2f, 0.2f),
        entry(TouchControlFfi.DPAD, 0.15f, 0.25f, 0.16f, 0.16f),
        entry(TouchControlFfi.A, 0.86f, 0.30f, 0.08f, 0.08f),
        entry(TouchControlFfi.B, 0.78f, 0.38f, 0.08f, 0.08f),
        entry(TouchControlFfi.GUIDE, 0.5f, 0.5f, 0.1f, 0.1f, visible = false),
    )

    private fun editor() = TouchPadEditor(FakeLayout(entries()), 1000, 1000)

    @Test
    fun aDragMovesTheControlByTheDragNotToTheFinger() {
        val layout = FakeLayout(entries())
        val editor = TouchPadEditor(layout, 1000, 1000)
        // Grab the A button off-centre, at its left edge, and drag 100 px right
        // and 100 px down.
        assertTrue(editor.grab(TouchControlFfi.A, 830f, 300f))
        assertTrue(editor.dragTo(930f, 400f))
        // The grip is kept: the button moved by the drag, so its centre is
        // 0.10 right and 0.10 down of where it was, not under the finger.
        val placement = layout.placement(TouchControlFfi.A)!!
        assertEquals(0.96f, placement.x, 0.001f)
        assertEquals(0.40f, placement.y, 0.001f)
    }

    @Test
    fun aDragWithoutAGrabDoesNothing() {
        val editor = editor()
        assertFalse(editor.dragTo(500f, 500f))
        assertNull(editor.grabbed)
    }

    @Test
    fun releasingLetsGoOfTheControl() {
        val editor = editor()
        editor.grab(TouchControlFfi.A, 860f, 300f)
        editor.release()
        assertNull(editor.grabbed)
        assertFalse(editor.dragTo(500f, 500f))
    }

    @Test
    fun theSelectedControlsEyeWinsOverItsBody() {
        val editor = editor()
        assertTrue(editor.select(TouchControlFfi.A))
        val eye = editor.eyeRect(TouchControlFfi.A)
        assertNotNull(eye)
        assertEquals(
            EditHit.Eye(TouchControlFfi.A),
            editor.hit(eye!!.centreX, eye.centreY),
        )
    }

    @Test
    fun anUnselectedControlHasNoEyeToHit() {
        val editor = editor()
        // Nothing is selected, so the badge's place is just empty screen.
        val eye = editor.eyeRect(TouchControlFfi.A)!!
        assertNull(editor.hit(eye.centreX, eye.centreY))
    }

    @Test
    fun theBodyIsHitAwayFromTheEye() {
        val editor = editor()
        assertTrue(editor.select(TouchControlFfi.A))
        // The A button's lower-left, which is away from its top-right badge.
        assertEquals(EditHit.Body(TouchControlFfi.A), editor.hit(835f, 325f))
    }

    @Test
    fun aHiddenControlIsStillHittable() {
        val editor = editor()
        // The Guide button is hidden; its ghost is how it is shown again.
        assertEquals(EditHit.Body(TouchControlFfi.GUIDE), editor.hit(500f, 500f))
    }

    @Test
    fun aPointOnNothingIsNoHit() {
        val editor = editor()
        assertNull(editor.hit(400f, 600f))
    }

    @Test
    fun aTapSelectsTheControlItLandsOn() {
        val editor = editor()
        val hit = editor.hit(860f, 300f)
        assertEquals(EditHit.Body(TouchControlFfi.A), hit)
        assertTrue(editor.select((hit as EditHit.Body).control))
        assertEquals(TouchControlFfi.A, editor.selected)
    }

    @Test
    fun theEyeTogglesVisibility() {
        val layout = FakeLayout(entries())
        val editor = TouchPadEditor(layout, 1000, 1000)
        assertTrue(editor.toggleVisible(TouchControlFfi.A))
        assertFalse(layout.placement(TouchControlFfi.A)!!.visible)
        assertTrue(editor.toggleVisible(TouchControlFfi.A))
        assertTrue(layout.placement(TouchControlFfi.A)!!.visible)
    }

    @Test
    fun aPinchIsRelativeToTheSizeItStartedFrom() {
        val layout = FakeLayout(entries())
        val editor = TouchPadEditor(layout, 1000, 1000)
        assertTrue(editor.beginPinch(TouchControlFfi.A))
        assertTrue(editor.pinch(1.5f))
        assertEquals(150, layout.placement(TouchControlFfi.A)!!.scalePercent.toInt())
        // Pinching back to where it started returns the size it had, not half
        // of the new one.
        assertTrue(editor.pinch(1.0f))
        assertEquals(100, layout.placement(TouchControlFfi.A)!!.scalePercent.toInt())
        editor.endPinch()
        assertNull(editor.pinching)
    }

    @Test
    fun aPinchWithoutAStartDoesNothing() {
        val editor = editor()
        assertFalse(editor.pinch(1.5f))
    }

    @Test
    fun resetPutsTheArrangementBack() {
        val layout = FakeLayout(entries())
        val editor = TouchPadEditor(layout, 1000, 1000)
        editor.grab(TouchControlFfi.A, 860f, 300f)
        editor.dragTo(500f, 500f)
        editor.toggleVisible(TouchControlFfi.B)
        editor.reset()
        assertEquals(layout.defaults, layout.entries())
        assertNull(editor.grabbed)
    }

    @Test
    fun theEyeBadgeIsBigEnoughForAThumb() {
        val editor = editor()
        val eye = editor.eyeRect(TouchControlFfi.A)!!
        // 3 % of the shorter side each way: 60 px across on a 1000 px screen.
        assertEquals(60f, eye.width, 0.001f)
        assertEquals(60f, eye.height, 0.001f)
    }

    @Test
    fun theEyeBadgeSitsOutsideTheControlItHides() {
        val editor = editor()
        val eye = editor.eyeRect(TouchControlFfi.A)!!
        val body = touchRect(entries().first { it.control == TouchControlFfi.A }, 1000, 1000)!!
        // A badge drawn over the body would be a badge over the thing it hides.
        assertTrue("the badge covers the button", eye.top < body.top)
        assertTrue("the badge is not to the right", eye.left > body.left)
    }

    @Test
    fun theEyeBadgeStaysOnScreenForAControlInTheCorner() {
        val layout = FakeLayout(
            listOf(entry(TouchControlFfi.A, 0.99f, 0.01f, 0.08f, 0.08f)),
        )
        val editor = TouchPadEditor(layout, 1000, 1000)
        val eye = editor.eyeRect(TouchControlFfi.A)!!
        assertTrue(eye.left >= 0f && eye.top >= 0f)
        assertTrue(eye.right <= 1000f && eye.bottom <= 1000f)
    }
}
