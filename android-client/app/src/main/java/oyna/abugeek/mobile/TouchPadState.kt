package oyna.abugeek.mobile

import uniffi.oyna_viewer_ffi.LeftStickModeFfi
import uniffi.oyna_viewer_ffi.RightSideModeFfi
import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchEntryFfi

/**
 * The pointer a screen reader's press uses.
 *
 * Negative, because a real `MotionEvent` pointer id is never negative, so a
 * press from the accessibility tree cannot collide with a finger.
 */
private const val ACCESSIBILITY_POINTER = -1

/**
 * The on-screen gamepad's pointer bookkeeping, with no Android in it.
 *
 * The overlay view draws and forwards touches; this decides which control owns
 * which pointer and what the pad is reading. Keeping it out of the view is what
 * makes the ownership rule testable on the JVM, which is the plan's check for
 * 06-M2.
 *
 * Each control owns the pointer that started on it until it lifts, so a stick,
 * a button and a trigger work at once. The layout, its defaults and its
 * validation are Rust; this only reads them.
 */
class TouchPadState(
    entries: List<TouchEntryFfi>,
    private val leftStickMode: LeftStickModeFfi = LeftStickModeFfi.FLOATING,
    private val rightSideMode: RightSideModeFfi = RightSideModeFfi.RIGHT_STICK,
) {
    /** One point in view pixels. */
    data class Point(val x: Float, val y: Float)

    private val entries = entries.filter { it.placement.visible }
    private val byControl = entries.associateBy { it.control }

    /** Which control owns each pointer. */
    private val owners = mutableMapOf<Int, TouchControlFfi>()

    /** Where each pointer is now. */
    private val points = mutableMapOf<Int, Point>()

    /** The controls a pointer is holding down. */
    private val held = mutableSetOf<TouchControlFfi>()

    /** Where a floating left stick started, or `null` when it is not floating. */
    var floatingOrigin: Point? = null
        private set

    /** The look area's movement since the last read, in view pixels. */
    private var lookAccumX = 0f
    private var lookAccumY = 0f
    private var lastLookPoint: Point? = null

    private var width = 1f
    private var height = 1f

    /** The viewport the placements are fractions of. */
    fun setViewport(width: Int, height: Int) {
        this.width = width.coerceAtLeast(1).toFloat()
        this.height = height.coerceAtLeast(1).toFloat()
    }

    /** How many pointers are down. */
    val pointerCount: Int get() = owners.size

    /** The controls currently held, for the view to draw as pressed. */
    fun heldControls(): Set<TouchControlFfi> = held.toSet()

    /** The control a pointer owns, if any. */
    fun ownerOf(pointerId: Int): TouchControlFfi? = owners[pointerId]

    /**
     * A pointer went down. Returns whether a control took it.
     *
     * A pointer that lands on nothing is not claimed, so the view can pass it
     * to the video surface as a click.
     */
    fun down(pointerId: Int, x: Float, y: Float): Boolean {
        if (owners.containsKey(pointerId)) return false
        val control = controlAt(x, y) ?: return false
        owners[pointerId] = control
        points[pointerId] = Point(x, y)
        if (control == TouchControlFfi.LEFT_STICK && leftStickMode == LeftStickModeFfi.FLOATING) {
            floatingOrigin = Point(x, y)
        }
        if (control == TouchControlFfi.LOOK_AREA) {
            lastLookPoint = Point(x, y)
        }
        held.add(control)
        return true
    }

    /** A pointer moved. Returns whether it was owned. */
    fun move(pointerId: Int, x: Float, y: Float): Boolean {
        val control = owners[pointerId] ?: return false
        points[pointerId] = Point(x, y)
        if (control == TouchControlFfi.LOOK_AREA && rightSideMode == RightSideModeFfi.RELATIVE_MOUSE) {
            // A running total, not a per-event delta: a frame that arrives late
            // must still move the pointer by everything the thumb did, or a
            // fast flick would lose part of its travel.
            lastLookPoint?.let { previous ->
                lookAccumX += x - previous.x
                lookAccumY += y - previous.y
            }
            lastLookPoint = Point(x, y)
        }
        return true
    }

    /**
     * The look area's movement since the last call, in view pixels, or `null`.
     *
     * Only in relative-mouse mode: in right-stick mode the look area feeds the
     * stick instead, and a caller that read both would move the pointer and the
     * view at once.
     */
    fun takeLookDelta(): Point? {
        if (lookAccumX == 0f && lookAccumY == 0f) return null
        val delta = Point(lookAccumX, lookAccumY)
        lookAccumX = 0f
        lookAccumY = 0f
        return delta
    }

    /** A pointer lifted. Returns whether it was owned. */
    fun up(pointerId: Int): Boolean {
        val control = owners.remove(pointerId) ?: return false
        points.remove(pointerId)
        // A control stays held while any other pointer is on it, which is what
        // makes a two-thumb press on one button behave.
        if (owners.values.none { it == control }) {
            held.remove(control)
            if (control == TouchControlFfi.LEFT_STICK) floatingOrigin = null
            if (control == TouchControlFfi.LOOK_AREA) lastLookPoint = null
        }
        return true
    }

    /**
     * Presses a control as a screen reader would, and leaves it held.
     *
     * A press and a release in one step would send no reading at all: the host
     * needs to see the button go down and then up, which is what a game reads.
     * The caller reads [reading] between the two.
     *
     * Returns whether the control took the press. A control that is not on
     * screen, or whose centre is covered by a smaller one, does not.
     */
    fun press(control: TouchControlFfi): Boolean {
        val entry = byControl[control] ?: return false
        val rect = rectOf(entry) ?: return false
        if (!down(ACCESSIBILITY_POINTER, rect.centreX, rect.centreY)) return false
        if (ownerOf(ACCESSIBILITY_POINTER) != control) {
            up(ACCESSIBILITY_POINTER)
            return false
        }
        return true
    }

    /** Releases a press made by [press]. Returns whether anything was held. */
    fun releasePress(): Boolean = up(ACCESSIBILITY_POINTER)

    /** Releases every pointer, for a session ending or the overlay hiding. */
    fun releaseAll() {
        owners.clear()
        points.clear()
        held.clear()
        floatingOrigin = null
        lastLookPoint = null
        lookAccumX = 0f
        lookAccumY = 0f
    }

    /**
     * The control at a point, or `null`.
     *
     * The smallest control wins, so a face button drawn over the look area is
     * still a button. The look area is the fallback: it only takes a pointer
     * nothing else wanted, which is what makes "drag anywhere on the right half
     * to aim" work without swallowing the buttons.
     */
    fun controlAt(x: Float, y: Float): TouchControlFfi? {
        val candidates = entries
            .filter { it.control != TouchControlFfi.LOOK_AREA }
            .mapNotNull { entry -> rectOf(entry)?.let { entry.control to it } }
            .filter { (_, rect) -> rect.contains(x, y) }
            .sortedBy { (_, rect) -> rect.area }
        candidates.firstOrNull()?.let { return it.first }
        val look = byControl[TouchControlFfi.LOOK_AREA] ?: return null
        val rect = rectOf(look) ?: return null
        if (rect.contains(x, y)) return TouchControlFfi.LOOK_AREA
        return null
    }

    /**
     * The pad reading these pointers describe.
     *
     * Sticks are `-1...1` with Y up and triggers `0...1`, which is what the
     * shared mapper wants; the deadzone is the mapper's, not this class's.
     */
    fun reading(): GamepadReading {
        var buttons = 0
        for (control in held) {
            when (control) {
                TouchControlFfi.A -> buttons = buttons or PadButtons.A
                TouchControlFfi.B -> buttons = buttons or PadButtons.B
                TouchControlFfi.X -> buttons = buttons or PadButtons.X
                TouchControlFfi.Y -> buttons = buttons or PadButtons.Y
                TouchControlFfi.LEFT_BUMPER -> buttons = buttons or PadButtons.LEFT_SHOULDER
                TouchControlFfi.RIGHT_BUMPER -> buttons = buttons or PadButtons.RIGHT_SHOULDER
                TouchControlFfi.VIEW -> buttons = buttons or PadButtons.BACK
                TouchControlFfi.MENU -> buttons = buttons or PadButtons.START
                TouchControlFfi.GUIDE -> buttons = buttons or PadButtons.GUIDE
                TouchControlFfi.DPAD -> buttons = buttons or dpadButtons()
                else -> {}
            }
        }
        val left = stick(TouchControlFfi.LEFT_STICK)
        // The dedicated right stick wins when it is held; otherwise the look
        // area feeds it, which is what makes "drag anywhere on the right half"
        // work. In relative-mouse mode the look area drives the pointer instead
        // (plan 06 M5), so it does not also move the stick.
        val right = when {
            TouchControlFfi.RIGHT_STICK in owners.values -> stick(TouchControlFfi.RIGHT_STICK)
            rightSideMode == RightSideModeFfi.RIGHT_STICK -> stick(TouchControlFfi.LOOK_AREA)
            else -> 0f to 0f
        }
        return GamepadReading(
            buttons = buttons,
            leftTrigger = if (TouchControlFfi.LEFT_TRIGGER in held) 1f else 0f,
            rightTrigger = if (TouchControlFfi.RIGHT_TRIGGER in held) 1f else 0f,
            leftStickX = left.first,
            leftStickY = left.second,
            rightStickX = right.first,
            rightStickY = right.second,
        )
    }

    // MARK: Geometry

    /** A control's rectangle in view pixels; the rule is [touchRect]. */
    private fun rectOf(entry: TouchEntryFfi): TouchRect? =
        touchRect(entry, width.toInt(), height.toInt())

    /**
     * A stick's `-1...1` reading from the pointer holding it.
     *
     * The offset is normalised by the stick's own radius and clamped to the unit
     * circle, so a thumb that slides past the edge reads as fully deflected
     * rather than as a value the mapper would have to clamp.
     */
    private fun stick(control: TouchControlFfi): Pair<Float, Float> {
        val pointer = owners.entries.firstOrNull { it.value == control }?.key ?: return 0f to 0f
        val point = points[pointer] ?: return 0f to 0f
        val entry = byControl[control] ?: return 0f to 0f
        val rect = rectOf(entry) ?: return 0f to 0f
        val origin = if (control == TouchControlFfi.LEFT_STICK) {
            floatingOrigin ?: Point(rect.centreX, rect.centreY)
        } else {
            Point(rect.centreX, rect.centreY)
        }
        val radius = minOf(rect.width, rect.height) / 2f
        if (radius <= 0f) return 0f to 0f
        var dx = (point.x - origin.x) / radius
        // Screen Y points down; the mapper wants Y up.
        var dy = -(point.y - origin.y) / radius
        val length = kotlin.math.sqrt(dx * dx + dy * dy)
        if (length > 1f) {
            dx /= length
            dy /= length
        }
        return dx to dy
    }

    /**
     * The D-pad's bits from the pointer's offset.
     *
     * Eight-way, with a deadzone in the middle so a thumb resting on the pad
     * does not read as a direction. The diagonal band is the outer half of each
     * quadrant, which is what a person expects from a D-pad.
     */
    private fun dpadButtons(): Int {
        val pointer = owners.entries.firstOrNull { it.value == TouchControlFfi.DPAD }?.key ?: return 0
        val point = points[pointer] ?: return 0
        val entry = byControl[TouchControlFfi.DPAD] ?: return 0
        val rect = rectOf(entry) ?: return 0
        val radius = minOf(rect.width, rect.height) / 2f
        if (radius <= 0f) return 0
        val dx = (point.x - rect.centreX) / radius
        val dy = -(point.y - rect.centreY) / radius
        if (kotlin.math.abs(dx) < DPAD_DEADZONE && kotlin.math.abs(dy) < DPAD_DEADZONE) return 0
        var buttons = 0
        if (dx > DPAD_DEADZONE) buttons = buttons or PadButtons.DPAD_RIGHT
        if (dx < -DPAD_DEADZONE) buttons = buttons or PadButtons.DPAD_LEFT
        if (dy > DPAD_DEADZONE) buttons = buttons or PadButtons.DPAD_UP
        if (dy < -DPAD_DEADZONE) buttons = buttons or PadButtons.DPAD_DOWN
        return buttons
    }

    private companion object {
        /** How far from the D-pad's centre a direction starts. */
        const val DPAD_DEADZONE = 0.35f
    }
}

/**
 * A control's rectangle in view pixels.
 *
 * The centre is a fraction of each axis, but the size is a fraction of the
 * *shorter* side, so a control with equal width and height is a circle on any
 * screen. Sizing each axis separately would draw the sticks as ellipses on a
 * 20:9 phone; the rule is stated on `TouchPlacement` in
 * `crates/viewer/src/touch_pad.rs`, which is where the schema lives.
 *
 * Shared with the accessibility tree, so a screen reader's idea of where a
 * control is cannot drift from the one the finger hits.
 */
data class TouchRect(val left: Float, val top: Float, val right: Float, val bottom: Float) {
    val width: Float get() = right - left
    val height: Float get() = bottom - top
    val area: Float get() = width * height
    val centreX: Float get() = (left + right) / 2f
    val centreY: Float get() = (top + bottom) / 2f

    fun contains(x: Float, y: Float): Boolean =
        x >= left && x <= right && y >= top && y <= bottom
}

/** A control's rectangle in a view of `width` by `height` pixels. */
fun touchRect(entry: TouchEntryFfi, width: Int, height: Int): TouchRect? {
    val placement = entry.placement
    val unit = minOf(width, height)
    // The scale is what the larger-controls preset and the editor's pinch
    // change, so a control can be made easier to hit without moving it.
    val scale = placement.scalePercent.toFloat() / 100f
    val w = placement.width * scale * unit
    val h = placement.height * scale * unit
    if (w <= 0f || h <= 0f) return null
    val cx = placement.x * width
    val cy = placement.y * height
    return TouchRect(cx - w / 2f, cy - h / 2f, cx + w / 2f, cy + h / 2f)
}
