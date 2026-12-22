package oyna.abugeek.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.nativeCanvas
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
    /**
     * Called when the editor changed the layout, so the caller can store it.
     *
     * On the gesture's end rather than on every move: a drag is one save, not
     * one per frame.
     */
    private val onLayoutChanged: (() -> Unit)? = null,
) : View(context) {
    private var layout: TouchLayoutHandle? = null
    private var state: TouchPadState? = null
    private var entries: List<TouchEntryFfi> = emptyList()

    /** The controls as a screen reader sees them, rebuilt with the layout. */
    private var nodes: List<TouchPadNode> = emptyList()

    /** The editor, while the person is arranging the controls (plan 06 M4). */
    private var editor: TouchPadEditor? = null

    /** Whether the overlay is in edit mode. */
    var isEditing: Boolean = false
        private set

    /** The pointer dragging a control, or `-1`. */
    private var editPointer = -1

    /** The second pointer of a pinch, or `-1`. */
    private var pinchPointer = -1

    /** How far apart the pinch's fingers were when it started. */
    private var pinchStartDistance = 0f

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
    /** A dark disc under every control, so white stays readable on any picture. */
    private val backing = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        color = Color.BLACK
    }
    private val rect = RectF()
    private val outline = RectF()

    /** The dashed outline of a control being arranged. */
    private val editStroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.WHITE
        strokeWidth = 2f
        pathEffect = android.graphics.DashPathEffect(floatArrayOf(12f, 10f), 0f)
    }

    /** The ring around the selected control. */
    private val selectedStroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.WHITE
        strokeWidth = 4f
    }

    /** The eye badge's disc. */
    private val eyeFill = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        color = Color.WHITE
    }

    /** The eye badge's slash, for a hidden control. */
    private val eyeStroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.BLACK
        strokeWidth = 3f
    }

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
        redraw()
    }

    /**
     * Enters or leaves edit mode (plan 06 M4).
     *
     * In edit mode the overlay stops being a gamepad and becomes an editor: a
     * tap selects a control, a drag moves it, a pinch resizes it, and the eye
     * badge on the selected control hides or shows it. The pad's own pointers
     * are released first, so a button held when the editor opens is not left
     * down on the host.
     */
    fun setEditing(on: Boolean) {
        if (on == isEditing) return
        isEditing = on
        releaseAll()
        editPointer = -1
        pinchPointer = -1
        editor = if (on) {
            layout?.let { TouchPadEditor(HandleLayoutEdits(it), width, height) }
        } else {
            null
        }
        rebuildNodes()
        redraw()
    }

    /** The control the editor has selected, or `null`. */
    fun selectedControl(): TouchControlFfi? = editor?.selected

    /** Puts every control back where the defaults put it. */
    fun resetLayout() {
        val current = editor
        if (current != null) {
            current.reset()
        } else {
            layout?.reset()
        }
        rebuildNodes()
        changed()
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
        redraw()
        // The main looper rather than the view's own handler: a view that is
        // not attached yet queues its posts until it is, and a button held
        // down by a screen reader must not wait for that.
        Handler(Looper.getMainLooper()).postDelayed({
            if (current.releasePress()) {
                onReading(current.reading())
                redraw()
            }
        }, PRESS_MILLIS)
        return true
    }

    /** Whether a layout is loaded and the overlay has something to draw. */
    val hasLayout: Boolean get() = layout != null

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        state?.setViewport(w, h)
        // The editor works in pixels, so a rotation is a new editor.
        if (isEditing) {
            editor = layout?.let { TouchPadEditor(HandleLayoutEdits(it), w, h) }
        }
        rebuildNodes()
        redraw()
    }

    override fun dispatchHoverEvent(event: MotionEvent): Boolean =
        explore.dispatchHoverEvent(event) || super.dispatchHoverEvent(event)

    override fun dispatchKeyEvent(event: KeyEvent): Boolean =
        explore.dispatchKeyEvent(event) || super.dispatchKeyEvent(event)

    override fun onFocusChanged(gainFocus: Boolean, direction: Int, previouslyFocusedRect: Rect?) {
        super.onFocusChanged(gainFocus, direction, previouslyFocusedRect)
        explore.onFocusChanged(gainFocus, direction, previouslyFocusedRect)
    }

    // The native input target keeps MotionEvent pointer IDs and TalkBack virtual
    // nodes. Only the Compose draw phase observes high-frequency stick changes.
    private val revision = mutableIntStateOf(0)
    private val visible = mutableStateOf(false)

    fun showControls(show: Boolean) {
        visibility = if (show) VISIBLE else GONE
        visible.value = show
    }

    private fun redraw() {
        revision.intValue++
    }

    @Composable
    fun Controls() {
        if (visible.value) {
            androidx.compose.foundation.Canvas(Modifier.fillMaxSize()) {
                revision.intValue
                drawControls(drawContext.canvas.nativeCanvas)
            }
        }
    }

    private fun drawControls(canvas: Canvas) {
        val current = state ?: return
        if (isEditing) {
            drawEditor(canvas, current)
            return
        }
        val held = current.heldControls()
        for (entry in entries) {
            if (!entry.placement.visible) continue
            drawControl(canvas, entry, entry.control in held, current)
        }
    }

    /**
     * Draws the editor: every control, including the hidden ones.
     *
     * A hidden control is drawn as a ghost, because its ghost is the only way
     * to show it again: a control that is not on screen cannot be tapped.
     */
    private fun drawEditor(canvas: Canvas, current: TouchPadState) {
        val editor = editor ?: return
        for (entry in entries) {
            drawControl(canvas, entry, pressed = false, current = current, ghost = !entry.placement.visible)
        }
        val selected = editor.selected ?: return
        val entry = entries.firstOrNull { it.control == selected } ?: return
        val body = touchRect(entry, width, height) ?: return
        outline.set(body.left, body.top, body.right, body.bottom)
        canvas.drawRoundRect(outline, 8f, 8f, selectedStroke)
        val eye = editor.eyeRect(selected) ?: return
        canvas.drawCircle(eye.centreX, eye.centreY, eye.width / 2f, eyeFill)
        if (!entry.placement.visible) {
            // A slash through the eye: the control is hidden.
            canvas.drawLine(eye.left, eye.bottom, eye.right, eye.top, eyeStroke)
        }
    }

    private fun drawControl(
        canvas: Canvas,
        entry: TouchEntryFfi,
        pressed: Boolean,
        current: TouchPadState,
        ghost: Boolean = false,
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

        // A ghost is a control the person hid: faint, so it reads as "not on
        // the pad" while still being something to tap.
        val base = if (ghost) opacity * 0.35f else opacity
        fill.alpha = ((if (pressed) base + 0.25f else base) * 255).toInt().coerceIn(0, 255)
        stroke.alpha = fill.alpha
        stroke.strokeWidth = 2f * resources.displayMetrics.density
        // The face is dark glass with a white ring; only the pressed state
        // fills in. The label is always near-opaque so it reads on any frame.
        backing.alpha = ((if (ghost) 0.12f else 0.38f) * 255).toInt()
        fill.alpha = if (pressed) 200 else (fill.alpha * 0.55f).toInt()
        label.alpha = if (ghost) fill.alpha else 235
        label.textSize = minOf(w, h) * 0.42f

        when (entry.control) {
            TouchControlFfi.LEFT_STICK, TouchControlFfi.RIGHT_STICK -> {
                val radius = minOf(w, h) / 2f
                canvas.drawCircle(centreX, centreY, radius, backing)
                canvas.drawCircle(centreX, centreY, radius, stroke)
                canvas.drawCircle(centreX, centreY, radius * 0.45f, fill)
            }
            TouchControlFfi.LOOK_AREA -> {
                // The look area is invisible: it is the whole right half, and a
                // drawn rectangle there would be a wall over the picture.
            }
            TouchControlFfi.DPAD -> {
                val radius = minOf(w, h) / 2f
                canvas.drawCircle(centreX, centreY, radius, backing)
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
                canvas.drawRoundRect(rect, h / 2f, h / 2f, backing)
                canvas.drawRoundRect(rect, h / 2f, h / 2f, fill)
                canvas.drawRoundRect(rect, h / 2f, h / 2f, stroke)
                canvas.drawText(symbolOf(entry.control), centreX, centreY + label.textSize * 0.35f, label)
            }
            else -> {
                canvas.drawCircle(centreX, centreY, minOf(w, h) / 2f, backing)
                canvas.drawCircle(centreX, centreY, minOf(w, h) / 2f, fill)
                canvas.drawCircle(centreX, centreY, minOf(w, h) / 2f, stroke)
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
        if (isEditing) return editTouch(event)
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
            redraw()
        }
        return consumed
    }

    /**
     * A touch in edit mode.
     *
     * A tap selects, a drag moves, a pinch resizes, and a tap on the eye hides
     * or shows. Nothing here reaches the host: the pad is not being played.
     */
    private fun editTouch(event: MotionEvent): Boolean {
        val editor = editor ?: return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                when (val hit = editor.hit(event.x, event.y)) {
                    is EditHit.Eye -> {
                        editor.toggleVisible(hit.control)
                        editPointer = -1
                        changed()
                    }
                    is EditHit.Body -> {
                        editor.grab(hit.control, event.x, event.y)
                        editPointer = event.getPointerId(0)
                        redraw()
                    }
                    null -> return false
                }
                return true
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                val control = editor.grabbed ?: return false
                val first = event.findPointerIndex(editPointer)
                val second = event.actionIndex
                if (first < 0) return false
                pinchStartDistance = distance(event, first, second)
                if (pinchStartDistance <= 0f) return false
                editor.beginPinch(control)
                pinchPointer = event.getPointerId(second)
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (editor.pinching != null) {
                    val first = event.findPointerIndex(editPointer)
                    val second = event.findPointerIndex(pinchPointer)
                    if (first < 0 || second < 0) return false
                    editor.pinch(distance(event, first, second) / pinchStartDistance)
                } else {
                    val index = event.findPointerIndex(editPointer)
                    if (index < 0) return false
                    editor.dragTo(event.getX(index), event.getY(index))
                }
                redraw()
                return true
            }
            MotionEvent.ACTION_POINTER_UP -> {
                if (event.getPointerId(event.actionIndex) == pinchPointer) {
                    editor.endPinch()
                    pinchPointer = -1
                    changed()
                }
                return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                editor.release()
                editor.endPinch()
                editPointer = -1
                pinchPointer = -1
                changed()
                return true
            }
        }
        return false
    }

    /** How far apart two pointers are. */
    private fun distance(event: MotionEvent, first: Int, second: Int): Float {
        val dx = event.getX(second) - event.getX(first)
        val dy = event.getY(second) - event.getY(first)
        return kotlin.math.hypot(dx, dy)
    }

    /** Tells the caller the layout changed, and redraws. */
    private fun changed() {
        onLayoutChanged?.invoke()
        redraw()
    }

    /**
     * Releases every pointer, for a session ending or the overlay hiding.
     *
     * The neutral reading is sent, not just applied: a button released in this
     * view but not on the host stays down there, and a game reads a stuck
     * button as a held one.
     */
    fun releaseAll() {
        val current = state ?: return
        current.releaseAll()
        onReading(current.reading())
        redraw()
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
