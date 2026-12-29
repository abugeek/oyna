package oyna.abugeek.mobile

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.view.View

/** Bounded strokes shared by viewer feedback and the click-through host overlay. */
internal class InkView(context: Context) : View(context) {
    private val path = Path()
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0xffff6845.toInt()
        style = Paint.Style.STROKE
        strokeWidth = resources.displayMetrics.density * 4
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    private var count = 0
    var expired: (() -> Unit)? = null
    private val fade = Runnable { animate().alpha(0f).setDuration(600).withEndAction { clear(); expired?.invoke() }.start() }

    fun mark(begin: Boolean, x: Float, y: Float) {
        if (count >= 512) {
            if (!begin) return
            clear()
        }
        animate().cancel()
        alpha = 1f
        removeCallbacks(fade)
        if (begin || count == 0) path.moveTo(x - 0.5f, y)
        path.lineTo(x, y)
        count++
        invalidate()
        postDelayed(fade, 1800)
    }

    fun clear() {
        removeCallbacks(fade)
        animate().cancel()
        count = 0
        path.reset()
        invalidate()
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        if (oldw != 0 && oldh != 0) clear()
    }

    override fun onDraw(canvas: Canvas) { canvas.drawPath(path, paint) }
}
