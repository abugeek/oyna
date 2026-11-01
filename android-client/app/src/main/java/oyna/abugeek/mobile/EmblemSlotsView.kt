package oyna.abugeek.mobile

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.view.View
import kotlin.math.min

/**
 * The four-slot emblem, drawn as shapes in the design colours.
 *
 * The desktop component, the Mac host and now Android all draw the same
 * geometry from `docs/design/emblem.md`. Unicode stand-ins (●■▲◆⬟⬢★✚) were
 * used before: they render black from a text colour, and several are missing
 * from the fonts phones ship, so the same slot index fell back to a different
 * picture — the owner saw a "tiny tower" where the Mac drew a star
 * (2026-11-01). Vectors remove the font from the equation.
 */
class EmblemSlotsView(
    context: Context,
    shapes: List<Int>,
    colors: List<Int>,
) : View(context) {
    private val slots = (0 until 4).map { index ->
        Slot(
            shape = (shapes.getOrElse(index) { 0 }) and 7,
            color = Color.parseColor(SLOT_COLORS[(colors.getOrElse(index) { 0 }) and 7]),
        )
    }

    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }
    private val rect = RectF()

    init {
        // Decorative: the pairing dialog's text already says what to compare.
        contentDescription = "Emblem"
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val width = (4 * SLOT_DP + 3 * GAP_DP).toPx().toInt()
        setMeasuredDimension(
            resolveSize(width, widthMeasureSpec),
            resolveSize(SLOT_DP.toPx().toInt(), heightMeasureSpec),
        )
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val slot = min(width.toFloat() / 4f, SLOT_DP.toPx())
        val gap = (width - 4 * slot) / 3f
        slots.forEachIndexed { index, entry ->
            paint.color = entry.color
            val left = index * (slot + gap)
            val path = pathFor(entry.shape, left, 0f, slot)
            canvas.drawPath(path, paint)
        }
    }

    private data class Slot(val shape: Int, val color: Int)

    companion object {
        private const val SLOT_DP = 44f
        private const val GAP_DP = 10f

        /** Same order and hex values as `docs/design/emblem.md`. */
        private val SLOT_COLORS = listOf(
            "#f97316", "#eab308", "#22c55e", "#06b6d4",
            "#3b82f6", "#a855f7", "#ec4899", "#ef4444",
        )

        /** Geometry from the desktop component, in a 24x24 design box. */
        private fun pathFor(shape: Int, left: Float, top: Float, size: Float): Path {
            val scale = size / 24f
            fun x(value: Float) = left + value * scale
            fun y(value: Float) = top + value * scale
            val path = Path()
            fun poly(vararg points: Float) {
                path.moveTo(x(points[0]), y(points[1]))
                var index = 2
                while (index < points.size) {
                    path.lineTo(x(points[index]), y(points[index + 1]))
                    index += 2
                }
                path.close()
            }
            when (shape and 7) {
                0 -> path.addOval(
                    RectF(x(3f), y(3f), x(21f), y(21f)),
                    Path.Direction.CW,
                )
                1 -> poly(4f, 4f, 20f, 4f, 20f, 20f, 4f, 20f)
                2 -> poly(12f, 3f, 22f, 20f, 2f, 20f)
                3 -> poly(12f, 2f, 22f, 12f, 12f, 22f, 2f, 12f)
                4 -> poly(12f, 2f, 22f, 9.5f, 18f, 21f, 6f, 21f, 2f, 9.5f)
                5 -> poly(7f, 3f, 17f, 3f, 22f, 12f, 17f, 21f, 7f, 21f, 2f, 12f)
                6 -> poly(
                    12f, 2f, 15f, 8.5f, 22f, 9.3f, 16.7f, 14.1f, 18.2f, 21.1f,
                    12f, 17.5f, 5.8f, 21f, 7.3f, 14f, 2f, 9.3f, 9f, 8.5f,
                )
                else -> poly(
                    9f, 2f, 15f, 2f, 15f, 9f, 22f, 9f, 22f, 15f, 15f, 15f,
                    15f, 22f, 9f, 22f, 9f, 15f, 2f, 15f, 2f, 9f, 9f, 9f,
                )
            }
            return path
        }
    }
}

/** dp without pulling a Context into the measure path. */
private fun Float.toPx(): Float =
    this * android.content.res.Resources.getSystem().displayMetrics.density
