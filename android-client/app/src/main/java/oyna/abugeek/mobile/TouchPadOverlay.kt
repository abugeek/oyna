package oyna.abugeek.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.view.MotionEvent
import android.view.View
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
        isFocusable = false
        // The overlay is above the surface, so it must not steal the touches
        // that are meant for the picture: only a pointer that lands on a
        // control is consumed.
        setWillNotDraw(false)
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
        invalidate()
    }

    /** Whether a layout is loaded and the overlay has something to draw. */
    val hasLayout: Boolean get() = layout != null

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        state?.setViewport(w, h)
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

    /** The layout's stick and right-side modes, for the settings sheet. */
    fun leftStickMode(): LeftStickModeFfi? = layout?.leftStick()

    /** What the right half of the screen does. */
    fun rightSideMode(): RightSideModeFfi? = layout?.rightSide()
}
