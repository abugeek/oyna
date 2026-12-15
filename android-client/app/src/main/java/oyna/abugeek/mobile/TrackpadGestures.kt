package oyna.abugeek.mobile

import kotlin.math.hypot

/**
 * The phone screen as a laptop trackpad, beside direct touch.
 *
 * One finger moves the pointer without pressing. A quick tap clicks, a tap
 * with two fingers right-clicks, and tap-then-hold drags (the second touch of
 * a double tap holds the button down until it lifts). Two-finger scrolling is
 * the session's existing scroll path, so it is not repeated here.
 *
 * No Android types: the activity feeds positions in pixels and times in
 * milliseconds, which keeps the rules testable on the JVM.
 */
class TrackpadGestures(
    private val slopPx: Float,
    private val tapMs: Long = 220,
    private val doubleTapMs: Long = 280,
    private val speed: Float = 1.6f,
) {
    sealed interface Action {
        /** Move the pointer by this many screen pixels, already scaled. */
        data class Move(val dx: Float, val dy: Float) : Action
        data class Click(val buttons: Int) : Action
        data class Press(val buttons: Int) : Action
        data class Release(val buttons: Int) : Action
    }

    private var downX = 0f
    private var downY = 0f
    private var lastX = 0f
    private var lastY = 0f
    private var downAt = 0L
    private var moved = false
    private var dragging = false
    private var lastTapAt = Long.MIN_VALUE / 2
    private var active = false

    fun down(x: Float, y: Float, at: Long): List<Action> {
        downX = x
        downY = y
        lastX = x
        lastY = y
        downAt = at
        moved = false
        active = true
        dragging = at - lastTapAt <= doubleTapMs
        return if (dragging) listOf(Action.Press(LEFT)) else emptyList()
    }

    fun move(x: Float, y: Float): List<Action> {
        if (!active) return emptyList()
        if (!moved && hypot(x - downX, y - downY) > slopPx) moved = true
        if (!moved) return emptyList()
        val dx = (x - lastX) * speed
        val dy = (y - lastY) * speed
        lastX = x
        lastY = y
        return if (dx != 0f || dy != 0f) listOf(Action.Move(dx, dy)) else emptyList()
    }

    fun up(at: Long): List<Action> {
        if (!active) return emptyList()
        active = false
        if (dragging) {
            dragging = false
            lastTapAt = Long.MIN_VALUE / 2
            return listOf(Action.Release(LEFT))
        }
        if (!moved && at - downAt <= tapMs) {
            lastTapAt = at
            return listOf(Action.Click(LEFT))
        }
        return emptyList()
    }

    /** A second finger came down: the gesture is a scroll or a two-finger tap now. */
    fun cancel(): List<Action> {
        val wasDragging = dragging && active
        active = false
        dragging = false
        return if (wasDragging) listOf(Action.Release(LEFT)) else emptyList()
    }

    /** Two fingers lifted without scrolling or pinching: a right click. */
    fun twoFingerTap(heldMs: Long, moved: Boolean): List<Action> =
        if (!moved && heldMs <= tapMs * 2) listOf(Action.Click(RIGHT)) else emptyList()

    companion object {
        const val LEFT = 1
        const val RIGHT = 2
    }
}
