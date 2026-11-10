package oyna.abugeek.mobile

import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchEntryFfi

/**
 * One control as a screen reader sees it (plan 06 M6).
 *
 * The overlay is a single `View` that draws everything and reads raw
 * `MotionEvent`s, which is invisible to TalkBack: there is nothing to focus and
 * nothing to announce. This turns the layout into a list of nodes with a name
 * and a rectangle, so a person using a screen reader can find the A button and
 * press it.
 *
 * The rectangles come from [touchRect], the same rule the finger hits, so the
 * two cannot drift apart.
 */
data class TouchPadNode(
    /** Stable within one layout: the control's ordinal. */
    val id: Int,
    val control: TouchControlFfi,
    val rect: TouchRect,
    /** The control's name, as a string resource so it is translated. */
    val labelRes: Int,
)

/**
 * The accessibility tree of an on-screen gamepad.
 *
 * Hidden controls are left out: a control the person hid is not on the screen,
 * and announcing it would be a lie. The look area is included but sorted last,
 * because it is a region rather than a button and it covers the right half.
 */
object TouchPadAccessibility {
    /** The nodes of a layout, in reading order. */
    fun nodes(entries: List<TouchEntryFfi>, width: Int, height: Int): List<TouchPadNode> {
        if (width <= 0 || height <= 0) return emptyList()
        return entries
            .filter { it.placement.visible }
            .mapNotNull { entry ->
                val rect = touchRect(entry, width, height) ?: return@mapNotNull null
                TouchPadNode(
                    id = entry.control.ordinal,
                    control = entry.control,
                    rect = rect,
                    labelRes = labelOf(entry.control),
                )
            }
            // The look area is the fallback, not a wall: it comes last so a
            // swipe reaches the buttons before the region that contains them.
            .sortedWith(compareBy({ it.control == TouchControlFfi.LOOK_AREA }, { it.id }))
    }

    /**
     * The node under a point, or `null`.
     *
     * The smallest control wins, which is the same rule the finger follows: a
     * button drawn on top of a stick is reachable, and the stick is not
     * unreachable because of it.
     */
    fun nodeAt(nodes: List<TouchPadNode>, x: Float, y: Float): TouchPadNode? =
        nodes.filter { it.rect.contains(x, y) }.minByOrNull { it.rect.area }

    /** The control's name, for a screen reader. */
    fun labelOf(control: TouchControlFfi): Int = when (control) {
        TouchControlFfi.LEFT_STICK -> R.string.touch_control_left_stick
        TouchControlFfi.RIGHT_STICK -> R.string.touch_control_right_stick
        TouchControlFfi.LOOK_AREA -> R.string.touch_control_look_area
        TouchControlFfi.DPAD -> R.string.touch_control_dpad
        TouchControlFfi.A -> R.string.touch_control_a
        TouchControlFfi.B -> R.string.touch_control_b
        TouchControlFfi.X -> R.string.touch_control_x
        TouchControlFfi.Y -> R.string.touch_control_y
        TouchControlFfi.LEFT_BUMPER -> R.string.touch_control_left_bumper
        TouchControlFfi.RIGHT_BUMPER -> R.string.touch_control_right_bumper
        TouchControlFfi.LEFT_TRIGGER -> R.string.touch_control_left_trigger
        TouchControlFfi.RIGHT_TRIGGER -> R.string.touch_control_right_trigger
        TouchControlFfi.VIEW -> R.string.touch_control_view
        TouchControlFfi.MENU -> R.string.touch_control_menu
        TouchControlFfi.GUIDE -> R.string.touch_control_guide
    }
}
