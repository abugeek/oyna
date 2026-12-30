package oyna.abugeek.mobile

import android.content.ContextWrapper
import android.content.SharedPreferences
import android.view.MotionEvent
import android.view.View
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.oyna_viewer_ffi.OrientationFfi
import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle

/**
 * The on-screen gamepad's editor, on a device (plan 06 M4).
 *
 * The editor's own logic is tested on the JVM; this drives the overlay with
 * real `MotionEvent`s, which is the part a JVM test cannot reach: the pointer
 * bookkeeping, the pinch's two fingers, and the layout being stored.
 */
@RunWith(AndroidJUnit4::class)
class TouchPadEditorViewTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext

    private fun overlay(
        layout: TouchLayoutHandle = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE),
        onReading: (GamepadReading) -> Unit = {},
        onLayoutChanged: () -> Unit = {},
    ): TouchPadOverlay {
        val view = TouchPadOverlay(context, onReading, null, onLayoutChanged)
        view.measure(
            View.MeasureSpec.makeMeasureSpec(1000, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(1000, View.MeasureSpec.EXACTLY),
        )
        view.layout(0, 0, 1000, 1000)
        view.setLayout(layout)
        view.setEditing(true)
        return view
    }

    /** One pointer. */
    private fun touch(action: Int, x: Float, y: Float): MotionEvent = MotionEvent.obtain(
        0L, 0L, action, x, y, 0,
    )

    /** Several pointers, with `actionIndex` naming the one that changed. */
    private fun touches(
        action: Int,
        points: List<Pair<Float, Float>>,
        actionIndex: Int = 0,
    ): MotionEvent {
        val properties = Array(points.size) {
            MotionEvent.PointerProperties().apply {
                id = it
                toolType = MotionEvent.TOOL_TYPE_FINGER
            }
        }
        val coords = Array(points.size) {
            MotionEvent.PointerCoords().apply {
                x = points[it].first
                y = points[it].second
                pressure = 1f
                size = 1f
            }
        }
        val masked = if (actionIndex == 0) {
            action
        } else {
            action or (actionIndex shl MotionEvent.ACTION_POINTER_INDEX_SHIFT)
        }
        return MotionEvent.obtain(
            0L, 0L, masked, points.size, properties, coords, 0, 0, 1f, 1f, 0, 0, 0, 0,
        )
    }

    /** The centre of a control in view pixels. */
    private fun centre(layout: TouchLayoutHandle, control: TouchControlFfi): Pair<Float, Float> {
        val placement = layout.placement(control)!!
        return placement.x * 1000f to placement.y * 1000f
    }

    @Test
    fun aDragMovesTheControlAndStoresTheLayout() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        var saves = 0
        val view = overlay(layout, onLayoutChanged = { saves += 1 })
        val before = layout.placement(TouchControlFfi.A)!!
        val (x, y) = centre(layout, TouchControlFfi.A)
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, x, y)))
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_MOVE, x - 200f, y - 100f)))
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_UP, x - 200f, y - 100f)))
        // The button moved by the drag: 200 px left and 100 px up of where it
        // was, which is 0.2 and 0.1 of a 1000 px screen.
        val moved = layout.placement(TouchControlFfi.A)!!
        assertEquals(before.x - 0.2f, moved.x, 0.001f)
        assertEquals(before.y - 0.1f, moved.y, 0.001f)
        // One save for the gesture, not one per move.
        assertEquals(1, saves)
    }

    @Test
    fun aPinchResizesTheControl() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val view = overlay(layout)
        val (x, y) = centre(layout, TouchControlFfi.A)
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, x, y)))
        // A second finger 100 px to the right.
        assertTrue(
            view.onTouchEvent(
                touches(
                    MotionEvent.ACTION_POINTER_DOWN,
                    listOf(x to y, x + 100f to y),
                    actionIndex = 1,
                ),
            ),
        )
        // Pulled to 200 px apart: twice the size.
        assertTrue(
            view.onTouchEvent(
                touches(MotionEvent.ACTION_MOVE, listOf(x to y, x + 200f to y)),
            ),
        )
        assertTrue(
            view.onTouchEvent(
                touches(
                    MotionEvent.ACTION_POINTER_UP,
                    listOf(x to y, x + 200f to y),
                    actionIndex = 1,
                ),
            ),
        )
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_UP, x, y)))
        assertEquals(200, layout.placement(TouchControlFfi.A)!!.scalePercent.toInt())
    }

    @Test
    fun aTapOnTheEyeHidesTheControl() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val view = overlay(layout)
        val (x, y) = centre(layout, TouchControlFfi.A)
        // Select it first: only the selected control has an eye.
        view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, x, y))
        view.onTouchEvent(touch(MotionEvent.ACTION_UP, x, y))
        assertEquals(TouchControlFfi.A, view.selectedControl())
        val editor = TouchPadEditor(HandleLayoutEdits(layout), 1000, 1000)
        editor.select(TouchControlFfi.A)
        val eye = editor.eyeRect(TouchControlFfi.A)!!
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, eye.centreX, eye.centreY)))
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_UP, eye.centreX, eye.centreY)))
        assertFalse(layout.placement(TouchControlFfi.A)!!.visible)
    }

    @Test
    fun resetPutsTheDefaultsBack() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val view = overlay(layout)
        val (x, y) = centre(layout, TouchControlFfi.A)
        view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, x, y))
        view.onTouchEvent(touch(MotionEvent.ACTION_MOVE, 500f, 500f))
        view.onTouchEvent(touch(MotionEvent.ACTION_UP, 500f, 500f))
        assertTrue(layout.placement(TouchControlFfi.A)!!.x < 0.8f)
        view.resetLayout()
        val defaults = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        assertEquals(defaults.entries(), layout.entries())
    }

    @Test
    fun anEditSurvivesTheStoreRoundTrip() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val view = overlay(layout)
        val (x, y) = centre(layout, TouchControlFfi.A)
        view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, x, y))
        view.onTouchEvent(touch(MotionEvent.ACTION_MOVE, 500f, 400f))
        view.onTouchEvent(touch(MotionEvent.ACTION_UP, 500f, 400f))
        // Instrumentation can run against a person's installed viewer.
        // Redirect this round trip before the store opens any preferences.
        val testPrefs = "touchpad-roundtrip-${System.nanoTime()}"
        val isolated = object : ContextWrapper(context) {
            override fun getSharedPreferences(name: String?, mode: Int): SharedPreferences =
                super.getSharedPreferences(testPrefs, mode)
        }
        try {
            TouchPadLayoutStore.save(isolated, layout)
            val read = TouchPadLayoutStore.load(isolated, OrientationFfi.LANDSCAPE)
            assertEquals(layout.entries(), read.entries())
        } finally {
            // Wait for the store's asynchronous apply before deleting the file.
            context.getSharedPreferences(testPrefs, android.content.Context.MODE_PRIVATE)
                .edit().clear().commit()
            context.deleteSharedPreferences(testPrefs)
        }
    }

    @Test
    fun enteringTheEditorReleasesThePadsPointers() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val readings = mutableListOf<GamepadReading>()
        val view = TouchPadOverlay(context, { readings.add(it) })
        view.measure(
            View.MeasureSpec.makeMeasureSpec(1000, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(1000, View.MeasureSpec.EXACTLY),
        )
        view.layout(0, 0, 1000, 1000)
        view.setLayout(layout)
        val (x, y) = centre(layout, TouchControlFfi.A)
        // Hold the A button, then open the editor.
        view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, x, y))
        assertTrue(readings.last().buttons and PadButtons.A != 0)
        view.setEditing(true)
        // The pad is not being played any more, so nothing is held.
        assertTrue(view.onTouchEvent(touch(MotionEvent.ACTION_UP, x, y)))
        assertTrue(readings.last().buttons and PadButtons.A == 0)
    }

    @Test
    fun theEditorDoesNotSendAnythingToTheHost() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val readings = mutableListOf<GamepadReading>()
        val view = overlay(layout, onReading = { readings.add(it) })
        val (x, y) = centre(layout, TouchControlFfi.A)
        view.onTouchEvent(touch(MotionEvent.ACTION_DOWN, x, y))
        view.onTouchEvent(touch(MotionEvent.ACTION_MOVE, x - 100f, y))
        view.onTouchEvent(touch(MotionEvent.ACTION_UP, x - 100f, y))
        // Arranging the pad is not playing: a drag must not press a button.
        // Entering the editor sends one neutral reading, which is the pad being
        // let go of; nothing after that may carry a button.
        assertTrue(
            "the editor pressed a button",
            readings.all { it.buttons == 0 && it.leftTrigger == 0f && it.rightTrigger == 0f },
        )
    }

    @Test
    fun leavingTheEditorStopsItDrawingHandles() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val view = overlay(layout)
        assertTrue(view.isEditing)
        view.setEditing(false)
        assertFalse(view.isEditing)
        assertNotNull(view.accessibilityNodeProvider)
    }
}
