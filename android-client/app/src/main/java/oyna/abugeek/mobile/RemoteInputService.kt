package oyna.abugeek.mobile

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Path
import android.util.Log
import android.view.accessibility.AccessibilityEvent
import android.view.WindowManager

/**
 * Lets a viewer touch this phone. Android only allows this through an
 * accessibility service, which the user must enable in Settings. A viewer's
 * pointer becomes a tap, long press or swipe; a few keys become the system
 * Back and Home actions. Gestures are built from the whole press, so a swipe
 * appears on the phone when the viewer releases.
 */
class RemoteInputService : AccessibilityService() {
    private var downX = 0f
    private var downY = 0f
    private var downAt = 0L
    private val trail = ArrayList<Pair<Float, Float>>()
    private var pressed = false

    override fun onServiceConnected() {
        instance = this
        Log.i(TAG, "remote input enabled")
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit
    override fun onInterrupt() = Unit

    private val overlayHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private var overlay: InkView? = null
    private var owner: Any? = null

    fun mark(session: Any, kind: Int, value: Int) {
        val sent = android.os.SystemClock.elapsedRealtime()
        overlayHandler.post {
            if (instance !== this || android.os.SystemClock.elapsedRealtime() - sent > 500) return@post
            if (kind == 35) {
                if (owner === session) removeOverlay()
                return@post
            }
            if (kind != 33 && owner !== session) return@post
            val wm = getSystemService(WindowManager::class.java)
            val bounds = wm.maximumWindowMetrics.bounds
            val layer = overlay ?: InkView(this).also { view ->
                val p = WindowManager.LayoutParams(-1, -1, WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                    WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                        WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN, android.graphics.PixelFormat.TRANSLUCENT)
                p.setFitInsetsTypes(0)
                p.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                if (runCatching { wm.addView(view, p) }.isFailure) return@post
                view.expired = { removeOverlay() }
                overlay = view
            }
            owner = session
            layer.mark(kind == 33, (value ushr 16) / 65535f * bounds.width(), (value and 65535) / 65535f * bounds.height())
        }
    }

    private fun removeOverlay() {
        overlay?.let { view ->
            view.expired = null
            view.clear()
            runCatching { getSystemService(WindowManager::class.java).removeViewImmediate(view) }
        }
        overlay = null
        owner = null
    }

    override fun onDestroy() {
        overlayHandler.removeCallbacksAndMessages(null)
        removeOverlay()
        if (instance === this) instance = null
        super.onDestroy()
    }

    /**
     * Applies one viewer pointer event. [x] and [y] are video pixels of a
     * [videoWidth] x [videoHeight] stream; they are scaled to the real screen.
     * Actions follow OYN1: 0 move, 1 down, 2 up, 3 scroll.
     */
    @Synchronized
    fun pointer(x: Int, y: Int, buttons: Int, action: Int, scrollY: Int, videoWidth: Int, videoHeight: Int) {
        val bounds = getSystemService(WindowManager::class.java).maximumWindowMetrics.bounds
        val px = x.toFloat() / videoWidth.coerceAtLeast(1) * bounds.width()
        val py = y.toFloat() / videoHeight.coerceAtLeast(1) * bounds.height()
        when (action) {
            ACTION_DOWN -> {
                pressed = true
                downX = px
                downY = py
                downAt = System.currentTimeMillis()
                trail.clear()
                trail.add(px to py)
            }
            ACTION_MOVE -> if (pressed && buttons and 1 != 0) {
                val last = trail.last()
                if (kotlin.math.abs(px - last.first) + kotlin.math.abs(py - last.second) > MOVE_STEP_PX && trail.size < MAX_TRAIL) {
                    trail.add(px to py)
                }
            }
            ACTION_UP -> if (pressed) {
                pressed = false
                trail.add(px to py)
                val elapsed = (System.currentTimeMillis() - downAt).coerceIn(MIN_GESTURE_MS, MAX_GESTURE_MS)
                dispatch(trail.toList(), elapsed)
                trail.clear()
            }
            ACTION_SCROLL -> {
                // One wheel notch scrolls roughly a third of the screen.
                val distance = bounds.height() / 3f * if (scrollY > 0) 1 else -1
                dispatch(listOf(px to py, px to (py - distance).coerceIn(0f, bounds.height().toFloat())), SCROLL_MS)
            }
        }
    }

    /** Maps an X11 keysym from the viewer to a system action. Returns whether it was handled. */
    fun key(down: Boolean, keysym: Long): Boolean {
        if (!down) return true
        return when (keysym) {
            KEYSYM_ESCAPE, KEYSYM_BACKSPACE_ALT -> performGlobalAction(GLOBAL_ACTION_BACK)
            KEYSYM_HOME -> performGlobalAction(GLOBAL_ACTION_HOME)
            KEYSYM_PAGE_UP -> performGlobalAction(GLOBAL_ACTION_RECENTS)
            else -> false
        }
    }

    private fun dispatch(points: List<Pair<Float, Float>>, durationMs: Long) {
        val path = Path().apply {
            moveTo(points.first().first, points.first().second)
            if (points.size <= 1 || (points.size == 2 && points[0] == points[1])) {
                lineTo(points.first().first + 0.1f, points.first().second + 0.1f)
            } else {
                for (index in 1 until points.size) lineTo(points[index].first, points[index].second)
            }
        }
        val gesture = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(path, 0, durationMs))
            .build()
        val dispatched = dispatchGesture(gesture, object : GestureResultCallback() {
            override fun onCompleted(gestureDescription: GestureDescription?) {
                Log.d(TAG, "gesture completed at (${points.first().first}, ${points.first().second})")
            }
            override fun onCancelled(gestureDescription: GestureDescription?) {
                Log.w(TAG, "gesture cancelled at (${points.first().first}, ${points.first().second})")
            }
        }, null)
        if (!dispatched) Log.w(TAG, "gesture was not accepted by dispatchGesture")
    }

    companion object {
        @Volatile var instance: RemoteInputService? = null
        private const val TAG = "OynaInput"
        private const val ACTION_MOVE = 0
        private const val ACTION_DOWN = 1
        private const val ACTION_UP = 2
        private const val ACTION_SCROLL = 3
        private const val MOVE_STEP_PX = 12f
        private const val MAX_TRAIL = 60
        private const val MIN_GESTURE_MS = 40L
        private const val MAX_GESTURE_MS = 6_000L
        private const val SCROLL_MS = 220L
        private const val KEYSYM_ESCAPE = 0xFF1BL
        private const val KEYSYM_BACKSPACE_ALT = 0xFF08L
        private const val KEYSYM_HOME = 0xFF50L
        private const val KEYSYM_PAGE_UP = 0xFF55L
    }
}
