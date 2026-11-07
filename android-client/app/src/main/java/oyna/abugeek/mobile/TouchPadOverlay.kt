package oyna.abugeek.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import androidx.core.view.ViewCompat
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat
import androidx.customview.widget.ExploreByTouchHelper
import uniffi.oyna_viewer_ffi.LeftStickModeFfi
import uniffi.oyna_viewer_ffi.RightSideModeFfi
import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchEntryFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle

/**
 * The on-screen Xbox gamepad, drawn over the video.
 *
 * It is a separate layer above the surface, never composited into the video
 * path: the picture is decoded straight to the surface, and drawing into it
 * would cost a copy per frame.
 *
 * The layout, its defaults and its validation are Rust; the pointer ownership
 * and the reading are [TouchPadState]; this only draws and forwards.
 */
@SuppressLint("ViewConstructor")
class TouchPadOverlay(
    context: Context,
    private val onReading: (GamepadReading) -> Unit,
    /**
     * Called with the look area's movement in view pixels, in relative-mouse
     * mode only. The caller turns it into a relative pointer move.
     */
    private val onLook: ((dx: Float, dy: Float) -> Unit)? = null,
) : View(context) {
    private var layout: TouchLayoutHandle? = null
    private var state: TouchPadState? = null
    private var entries: List<TouchEntryFfi> = emptyList()

    /** The controls as a screen reader sees them, rebuilt with the layout. */
    private var nodes: List<TouchPadNode> = emptyList()

    /**
     * The accessibility tree (plan 06 M6).
     *
     * The overlay draws everything itself, so without this TalkBack finds one
     * anonymous view and nothing to press. Each control becomes a virtual node
     * with its name and its rectangle, and a click on a button is a real press
     * and release, so a game sees the button go down.
     */
    private val explore = object : ExploreByTouchHelper(this) {
        override fun getVirtualViewAt(x: Float, y: Float): Int =
            TouchPadAccessibility.nodeAt(nodes, x, y)?.id ?: HOST_ID

        override fun getVisibleVirtualViews(virtualViewIds: MutableList<Int>) {
            for (node in nodes) virtualViewIds.add(node.id)
        }

        // Parent bounds are what ExploreByTouchHelper reads to place a virtual
        // view; the framework deprecated the setter for real nodes, not for
        // this contract.
        @Suppress("DEPRECATION")
        override fun onPopulateNodeForVirtualView(
            virtualViewId: Int,
            node: AccessibilityNodeInfoCompat,
        ) {
            val target = nodes.firstOrNull { it.id == virtualViewId }
            if (target == null) {
                // ExploreByTouchHelper refuses a node with no text and no
                // bounds, so a stale id gets an empty, off-screen one.
                node.contentDescription = ""
                node.setBoundsInParent(Rect())
                return
            }
            node.contentDescription = context.getString(target.labelRes)
            node.className = if (target.control in pressable) {
                "android.widget.Button"
            } else {
                "android.view.View"
            }
            node.setBoundsInParent(
                Rect(
                    target.rect.left.toInt(),
                    target.rect.top.toInt(),
                    target.rect.right.toInt(),
                    target.rect.bottom.toInt(),
                ),
            )
            node.isFocusable = true
            node.isEnabled = true
            // A stick, the D-pad and the look area are analog: a click on one
            // would be a deflection the person did not make, so they are
            // announced but not pressable.
            if (target.control in pressable) {
                node.isClickable = true
                node.addAction(AccessibilityNodeInfoCompat.ACTION_CLICK)
            }
        }

        override fun onPerformActionForVirtualView(
            virtualViewId: Int,
            action: Int,
            arguments: Bundle?,
        ): Boolean {
            if (action != AccessibilityNodeInfoCompat.ACTION_CLICK) return false
            val target = nodes.firstOrNull { it.id == virtualViewId } ?: return false
            return press(target.control)
        }
    }

    private val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        color = Color.WHITE
    }
    private val stroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.WHITE
    }
    private val label = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.WHITE
        textAlign = Paint.Align.CENTER
    }
    private val rect = RectF()

    /** How opaque the controls are, from the layout. */
    private var opacity = 0.45f

    init {
        isClickable = true
        isFocusable = true
        // The overlay is above the surface, so it must not steal the touches
        // that are meant for the picture: only a pointer that lands on a
        // control is consumed.
        setWillNotDraw(false)
        ViewCompat.setAccessibilityDelegate(this, explore)
    }

    /** Draws a layout, replacing whatever was there. */
    fun setLayout(next: TouchLayoutHandle) {
        layout = next
        entries = next.entries()
        opacity = (entries.firstOrNull()?.placement?.opacityPercent?.toInt() ?: 45)
            .coerceIn(20, 80) / 100f
        state = TouchPadState(
            entries = entries,
            leftStickMode = next.leftStick(),
            rightSideMode = next.rightSide(),
        ).also { it.setViewport(width, height) }
        rebuildNodes()
        invalidate()
    }

    /** Rebuilds the accessibility tree for the current layout and size. */
    private fun rebuildNodes() {
        nodes = TouchPadAccessibility.nodes(entries, width, height)
        explore.invalidateRoot()
    }

    /**
     * Presses a control from the accessibility tree, then releases it.
     *
     * The release is posted rather than immediate so the host sees a button
     * that is down for a frame: a down and an up in the same millisecond is a
     * press no game reads.
     */
    private fun press(control: TouchControlFfi): Boolean {
        val current = state ?: return false
        if (!current.press(control)) return false
        onReading(current.reading())
        invalidate()
        // The main looper rather than the view's own handler: a view that is
        // not attached yet queues its posts until it is, and a button held
        // down by a screen reader must not wait for that.
        Handler(Looper.getMainLooper()).postDelayed({
            if (current.releasePress()) {
                onReading(current.reading())
                invalidate()
            }
        }, PRESS_MILLIS)
        return true
    }

    /** Whether a layout is loaded and the overlay has something to draw. */
    val hasLayout: Boolean get() = layout != null

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        state?.setViewport(w, h)
        rebuildNodes()
    }

    override fun dispatchHoverEvent(event: MotionEvent): Boolean =
        explore.dispatchHoverEvent(event) || super.dispatchHoverEvent(event)

    override fun dispatchKeyEvent(event: KeyEvent): Boolean =
        explore.dispatchKeyEvent(event) || super.dispatchKeyEvent(event)

    override fun onFocusChanged(gainFocus: Boolean, direction: Int, previouslyFocusedRect: Rect?) {
        super.onFocusChanged(gainFocus, direction, previouslyFocusedRect)
        explore.onFocusChanged(gainFocus, direction, previouslyFocusedRect)
    }

    override fun onDraw(canvas: Canvas) {
        val current = state ?: return
        val held = current.heldControls()
        for (entry in entries) {
            if (!entry.placement.visible) continue
            drawControl(canvas, entry, entry.control in held, current)
        }
    }

    private fun drawControl(
        canvas: Canvas,
        entry: TouchEntryFfi,
        pressed: Boolean,
        current: TouchPadState,
    ) {
        val placement = entry.placement
        val w = placement.width * width
        val h = placement.height * height
        if (w <= 0f || h <= 0f) return
        val cx = placement.x * width
        val cy = placement.y * height
        // A floating left stick is drawn where the thumb landed, not where the
        // layout put it, so the person sees the stick they are actually using.
        val origin = if (entry.control == TouchControlFfi.LEFT_STICK) {
            current.floatingOrigin
        } else {
            null
        }
        val centreX = origin?.x ?: cx
        val centreY = origin?.y ?: cy

        fill.alpha = ((if (pressed) opacity + 0.25f else opacity) * 255).toInt().coerceIn(0, 255)
        stroke.alpha = fill.alpha
        stroke.strokeWidth = 2f * resources.displayMetrics.density
        label.alpha = fill.alpha
        label.textSize = minOf(w, h) * 0.42f

        when (entry.control) {
            TouchControlFfi.LEFT_STICK, TouchControlFfi.RIGHT_STICK -> {
                val radius = minOf(w, h) / 2f
                canvas.drawCircle(centreX, centreY, radius, stroke)
                canvas.drawCircle(centreX, centreY, radius * 0.45f, fill)
            }
            TouchControlFfi.LOOK_AREA -> {
                // The look area is invisible: it is the whole right half, and a
                // drawn rectangle there would be a wall over the picture.
            }
            TouchControlFfi.DPAD -> {
                val radius = minOf(w, h) / 2f
                canvas.drawCircle(centreX, centreY, radius, stroke)
                val arm = radius * 0.55f
                val thickness = radius * 0.32f
                rect.set(centreX - thickness / 2f, centreY - arm, centreX + thickness / 2f, centreY + arm)
                canvas.drawRoundRect(rect, thickness / 2f, thickness / 2f, fill)
                rect.set(centreX - arm, centreY - thickness / 2f, centreX + arm, centreY + thickness / 2f)
                canvas.drawRoundRect(rect, thickness / 2f, thickness / 2f, fill)
            }
            TouchControlFfi.LEFT_BUMPER, TouchControlFfi.RIGHT_BUMPER,
            TouchControlFfi.LEFT_TRIGGER, TouchControlFfi.RIGHT_TRIGGER,
            TouchControlFfi.VIEW, TouchControlFfi.MENU, TouchControlFfi.GUIDE,
            -> {
                rect.set(centreX - w / 2f, centreY - h / 2f, centreX + w / 2f, centreY + h / 2f)
                canvas.drawRoundRect(rect, h / 2f, h / 2f, fill)
                canvas.drawText(symbolOf(entry.control), centreX, centreY + label.textSize * 0.35f, label)
            }
            else -> {
                canvas.drawCircle(centreX, centreY, minOf(w, h) / 2f, fill)
                canvas.drawText(symbolOf(entry.control), centreX, centreY + label.textSize * 0.35f, label)
            }
        }
    }

    private fun symbolOf(control: TouchControlFfi): String = when (control) {
        TouchControlFfi.A -> "A"
        TouchControlFfi.B -> "B"
        TouchControlFfi.X -> "X"
        TouchControlFfi.Y -> "Y"
        TouchControlFfi.LEFT_BUMPER -> "LB"
        TouchControlFfi.RIGHT_BUMPER -> "RB"
        TouchControlFfi.LEFT_TRIGGER -> "LT"
        TouchControlFfi.RIGHT_TRIGGER -> "RT"
        TouchControlFfi.VIEW -> "⧉"
        TouchControlFfi.MENU -> "☰"
        TouchControlFfi.GUIDE -> "◎"
        else -> ""
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        val current = state ?: return false
        var consumed = false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                val index = event.actionIndex
                consumed = current.down(event.getPointerId(index), event.getX(index), event.getY(index))
            }
            MotionEvent.ACTION_MOVE -> {
                for (index in 0 until event.pointerCount) {
                    if (current.move(event.getPointerId(index), event.getX(index), event.getY(index))) {
                        consumed = true
                    }
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val index = event.actionIndex
                consumed = current.up(event.getPointerId(index))
            }
            MotionEvent.ACTION_CANCEL -> {
                current.releaseAll()
                consumed = true
            }
        }
        if (consumed) {
            onReading(current.reading())
            current.takeLookDelta()?.let { delta -> onLook?.invoke(delta.x, delta.y) }
            invalidate()
        }
        return consumed
    }

    /** Releases every pointer, for a session ending or the overlay hiding. */
    fun releaseAll() {
        state?.releaseAll()
        invalidate()
    }

    private companion object {
        /** How long a screen reader's press holds a button down. */
        const val PRESS_MILLIS = 60L

        /** The controls a click can press: the digital ones. */
        val pressable = setOf(
            TouchControlFfi.A,
            TouchControlFfi.B,
            TouchControlFfi.X,
            TouchControlFfi.Y,
            TouchControlFfi.LEFT_BUMPER,
            TouchControlFfi.RIGHT_BUMPER,
            TouchControlFfi.LEFT_TRIGGER,
            TouchControlFfi.RIGHT_TRIGGER,
            TouchControlFfi.VIEW,
            TouchControlFfi.MENU,
            TouchControlFfi.GUIDE,
        )
    }

    /** The layout's stick and right-side modes, for the settings sheet. */
    fun leftStickMode(): LeftStickModeFfi? = layout?.leftStick()

    /** What the right half of the screen does. */
    fun rightSideMode(): RightSideModeFfi? = layout?.rightSide()
}
