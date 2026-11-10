package oyna.abugeek.mobile

import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchEntryFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle
import uniffi.oyna_viewer_ffi.TouchPlacementFfi

/**
 * The layout operations the editor needs.
 *
 * An interface rather than the handle itself so the editor's own logic — the
 * grip, the eye's hit test, the pinch's factor — can be tested on the JVM. The
 * clamping and the schema stay in Rust, behind [HandleLayoutEdits].
 */
interface TouchLayoutEdits {
    fun entries(): List<TouchEntryFfi>
    fun placement(control: TouchControlFfi): TouchPlacementFfi?
    fun moveControl(control: TouchControlFfi, x: Float, y: Float): Boolean
    fun resizeControl(control: TouchControlFfi, percent: UShort): Boolean
    fun setVisible(control: TouchControlFfi, visible: Boolean): Boolean
    fun reset()
}

/** The real layout, which is Rust. */
class HandleLayoutEdits(private val handle: TouchLayoutHandle) : TouchLayoutEdits {
    override fun entries(): List<TouchEntryFfi> = handle.entries()

    override fun placement(control: TouchControlFfi): TouchPlacementFfi? = handle.placement(control)

    override fun moveControl(control: TouchControlFfi, x: Float, y: Float): Boolean =
        handle.moveControl(control, x, y)

    override fun resizeControl(control: TouchControlFfi, percent: UShort): Boolean =
        handle.resizeControl(control, percent)

    override fun setVisible(control: TouchControlFfi, visible: Boolean): Boolean =
        handle.setVisible(control, visible)

    override fun reset() = handle.reset()
}

/**
 * What a touch in the editor landed on.
 */
sealed interface EditHit {
    /** The eye badge of the selected control: show or hide it. */
    data class Eye(val control: TouchControlFfi) : EditHit

    /** The control itself: select it, drag it, or pinch it with a second finger. */
    data class Body(val control: TouchControlFfi) : EditHit
}

/**
 * The on-screen gamepad's editor, with no Android in it (plan 06 M4).
 *
 * The overlay draws and forwards touches; this decides what a drag, a pinch and
 * a tap on the eye do to the layout. Keeping it out of the view is what makes
 * the editor testable on the JVM, which is the plan's check for 06-M4.
 *
 * The layout itself is Rust: this only calls `moveControl`, `resizeControl`,
 * `setVisible` and `reset`, so the clamping and the schema stay in one place.
 *
 * One control is selected at a time, and only the selected control has an eye
 * badge. A badge on every control would be a badge on top of every other
 * control: the defaults put the face buttons a thumb apart, and a badge big
 * enough to hit is bigger than the gap.
 */
class TouchPadEditor(
    private val layout: TouchLayoutEdits,
    private val width: Int,
    private val height: Int,
) {
    /** The control the person is working on, or `null`. */
    var selected: TouchControlFfi? = null
        private set

    /** The control a finger is dragging, or `null`. */
    var grabbed: TouchControlFfi? = null
        private set

    /** The control a pinch is resizing, or `null`. */
    var pinching: TouchControlFfi? = null
        private set

    /** Where the finger sat inside the control when it grabbed it, in fractions. */
    private var gripX = 0f
    private var gripY = 0f

    /** The scale a pinch started from, so the pinch is relative to it. */
    private var pinchStart = 0

    /** Selects a control, which is what a tap on it does. */
    fun select(control: TouchControlFfi): Boolean {
        if (layout.placement(control) == null) return false
        selected = control
        return true
    }

    /** Forgets the selection, for leaving the editor. */
    fun clearSelection() {
        selected = null
    }

    /**
     * What is under a point.
     *
     * The selected control's eye is checked first, because it is drawn on top
     * and a person aiming at it means it. Then the smallest control, as a
     * finger would find it. A hidden control is still hittable, because its
     * ghost is how it is shown again.
     */
    fun hit(x: Float, y: Float): EditHit? {
        if (width <= 0 || height <= 0) return null
        val current = selected
        if (current != null) {
            val eye = eyeRect(current)
            if (eye != null && eye.contains(x, y)) return EditHit.Eye(current)
        }
        val body = layout.entries()
            .mapNotNull { entry -> touchRect(entry, width, height)?.let { entry.control to it } }
            .filter { (_, rect) -> rect.contains(x, y) }
            .minByOrNull { (_, rect) -> rect.area }
            ?: return null
        return EditHit.Body(body.first)
    }

    /**
     * The eye badge's rectangle for a control.
     *
     * Outside the control's top-right corner rather than on it: a badge drawn
     * over the body would be a badge over the thing it hides. A fixed size in
     * the shorter side's units, so it is the same target on any screen.
     */
    fun eyeRect(control: TouchControlFfi): TouchRect? {
        val entry = layout.entries().firstOrNull { it.control == control } ?: return null
        val body = touchRect(entry, width, height) ?: return null
        val unit = minOf(width, height).toFloat()
        val radius = EYE_RADIUS * unit
        if (radius <= 0f) return null
        // Up and to the right of the corner, pulled inside the screen for a
        // control that sits against the edge.
        val cx = (body.right + radius * 0.5f).coerceIn(radius, width - radius)
        val cy = (body.top - radius * 0.5f).coerceIn(radius, height - radius)
        return TouchRect(cx - radius, cy - radius, cx + radius, cy + radius)
    }

    /**
     * A finger grabbed a control.
     *
     * The grip is kept: the control moves by the drag, not to the finger, so a
     * thumb that lands on the edge of a button does not jump it under itself.
     */
    fun grab(control: TouchControlFfi, x: Float, y: Float): Boolean {
        val placement = layout.placement(control) ?: return false
        if (width <= 0 || height <= 0) return false
        grabbed = control
        selected = control
        gripX = placement.x - x / width
        gripY = placement.y - y / height
        return true
    }

    /** The grabbed control follows the finger. */
    fun dragTo(x: Float, y: Float): Boolean {
        val control = grabbed ?: return false
        return layout.moveControl(control, x / width + gripX, y / height + gripY)
    }

    /** The finger lifted. */
    fun release() {
        grabbed = null
    }

    /**
     * A second finger landed, starting a pinch on a control.
     *
     * The scale it starts from is remembered, so the pinch is relative: a
     * person who pinches out and back returns to the size they had.
     */
    fun beginPinch(control: TouchControlFfi): Boolean {
        val placement = layout.placement(control) ?: return false
        pinching = control
        selected = control
        pinchStart = placement.scalePercent.toInt()
        return true
    }

    /**
     * The pinch has moved by `factor`, where 1.0 is no change.
     *
     * Clamped by Rust, so a pinch past the range stops at the range rather than
     * being silently dropped.
     */
    fun pinch(factor: Float): Boolean {
        val control = pinching ?: return false
        val percent = (pinchStart * factor).toInt().coerceIn(0, 1000)
        return layout.resizeControl(control, percent.toUShort())
    }

    /** The pinch ended. */
    fun endPinch() {
        pinching = null
    }

    /** Shows or hides a control, which is what the eye does. */
    fun toggleVisible(control: TouchControlFfi): Boolean {
        val placement = layout.placement(control) ?: return false
        return layout.setVisible(control, !placement.visible)
    }

    /** Puts every control back where the defaults put it. */
    fun reset() {
        layout.reset()
        grabbed = null
        pinching = null
        selected = null
    }

    private companion object {
        /** The eye badge's radius, as a fraction of the shorter side. */
        const val EYE_RADIUS = 0.03f
    }
}
