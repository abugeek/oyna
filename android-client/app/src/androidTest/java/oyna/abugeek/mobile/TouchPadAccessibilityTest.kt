package oyna.abugeek.mobile

import android.graphics.Rect
import android.view.View
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.oyna_viewer_ffi.OrientationFfi
import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle

/**
 * The on-screen gamepad's accessibility tree, on a device (plan 06 M6).
 *
 * The tree is built by `ExploreByTouchHelper`, which only exists on Android, so
 * a JVM test would prove the model and not the wiring. This asks the view for
 * its node provider the way TalkBack does and reads back what a screen reader
 * would announce.
 */
@RunWith(AndroidJUnit4::class)
class TouchPadAccessibilityTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext

    private fun overlay(
        layout: TouchLayoutHandle = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE),
        onReading: (GamepadReading) -> Unit = {},
    ): TouchPadOverlay {
        val view = TouchPadOverlay(context, onReading)
        // A real size, because the nodes are laid out in view pixels.
        view.measure(
            View.MeasureSpec.makeMeasureSpec(1000, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(1000, View.MeasureSpec.EXACTLY),
        )
        view.layout(0, 0, 1000, 1000)
        view.setLayout(layout)
        return view
    }

    /**
     * The nodes a screen reader would read, asked for the way TalkBack asks.
     *
     * The framework provider, not the compat wrapper: the wrapper's
     * `createAccessibilityNodeInfo` returns null on this version, and the
     * framework one is what the accessibility service actually calls. The ids
     * come from the same model the view builds its tree from, because a node
     * read back from the provider is sealed and cannot be walked.
     */
    private fun nodes(
        view: TouchPadOverlay,
        layout: TouchLayoutHandle,
    ): List<AccessibilityNodeInfo> {
        val provider = view.accessibilityNodeProvider
        assertNotNull("the overlay has no accessibility node provider", provider)
        return TouchPadAccessibility.nodes(layout.entries(), 1000, 1000).mapNotNull { node ->
            provider!!.createAccessibilityNodeInfo(node.id)
        }
    }

    private fun bounds(node: AccessibilityNodeInfo): Rect {
        val rect = Rect()
        @Suppress("DEPRECATION")
        node.getBoundsInParent(rect)
        return rect
    }

    private fun name(resource: Int): String = context.getString(resource)

    @Test
    fun everyVisibleControlIsANodeWithAName() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val children = nodes(overlay(layout), layout)
        // The default landscape layout shows every control but the look area
        // and the Guide button.
        assertEquals(13, children.size)
        for (child in children) {
            assertTrue("a node has no name", child.contentDescription.toString().isNotEmpty())
        }
    }

    @Test
    fun theNodesAreNamedAfterTheControls() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val names = nodes(overlay(layout), layout).map { it.contentDescription.toString() }.toSet()
        assertTrue(names.contains(name(R.string.touch_control_a)))
        assertTrue(names.contains(name(R.string.touch_control_left_stick)))
        assertTrue(names.contains(name(R.string.touch_control_dpad)))
    }

    @Test
    fun aButtonIsPressableAndAStickIsNot() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val byName = nodes(overlay(layout), layout).associateBy { it.contentDescription.toString() }
        val a = byName[name(R.string.touch_control_a)]
        assertNotNull(a)
        assertTrue("the A button is not clickable", a!!.isClickable)
        assertTrue(a.actionList.any { it.id == AccessibilityNodeInfo.ACTION_CLICK })
        val stick = byName[name(R.string.touch_control_left_stick)]
        assertNotNull(stick)
        // A click on a stick would be a deflection the person did not make.
        assertTrue("the left stick is clickable", !stick!!.isClickable)
    }

    @Test
    fun aNodeSitsWhereTheControlIsDrawn() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val a = nodes(overlay(layout), layout).first {
            it.contentDescription.toString() == name(R.string.touch_control_a)
        }
        val box = bounds(a)
        // The default landscape A button is on the right, below the middle.
        assertTrue("the A button is not on the right: $box", box.centerX() > 500)
        assertTrue("the A button has no size: $box", box.width() > 0 && box.height() > 0)
    }

    @Test
    fun theLargerControlsPresetGrowsTheNodes() {
        fun aWidth(layout: TouchLayoutHandle): Int {
            val a = nodes(overlay(layout), layout).first {
                it.contentDescription.toString() == name(R.string.touch_control_a)
            }
            return bounds(a).width()
        }
        val plain = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val bigger = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE).also {
            it.setScale(150u)
        }
        assertEquals(aWidth(plain) * 1.5, aWidth(bigger).toDouble(), 2.0)
    }

    @Test
    fun aHiddenControlIsNotInTheTree() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val names = nodes(overlay(layout), layout).map { it.contentDescription.toString() }
        // The Guide button is hidden by default: a platform may reserve it.
        assertTrue(names.none { it == name(R.string.touch_control_guide) })
        assertTrue(names.none { it == name(R.string.touch_control_look_area) })
    }

    @Test
    fun aClickOnAButtonSendsAPressAndARelease() {
        val readings = mutableListOf<GamepadReading>()
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val view = overlay(layout) { readings.add(it) }
        val provider = view.accessibilityNodeProvider!!
        // The id TalkBack would carry from the node it read.
        val id = TouchPadAccessibility.nodes(layout.entries(), 1000, 1000)
            .first { it.control == TouchControlFfi.A }
            .id
        assertTrue(
            "the A button did not take the click",
            provider.performAction(id, AccessibilityNodeInfo.ACTION_CLICK, null),
        )
        // The press is immediate; the release is posted, so it needs the main
        // looper to run past it.
        Thread.sleep(200)
        InstrumentationRegistry.getInstrumentation().waitForIdleSync()
        assertTrue("no reading was sent", readings.isNotEmpty())
        assertTrue(
            "the press never reached the pad",
            readings.any { it.buttons and PadButtons.A != 0 },
        )
        assertTrue(
            "the button was never released",
            readings.last().buttons and PadButtons.A == 0,
        )
    }

    @Test
    fun theTreeCoversEveryControlTheLayoutCanShow() {
        // A control added to the Rust enum without a name would be announced as
        // nothing; this walks the whole enum through the label table.
        for (control in TouchControlFfi.entries) {
            assertTrue("no name for $control", TouchPadAccessibility.labelOf(control) != 0)
        }
    }
}
