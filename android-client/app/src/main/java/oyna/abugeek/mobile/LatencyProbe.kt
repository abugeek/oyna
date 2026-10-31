package oyna.abugeek.mobile

import android.graphics.Bitmap
import android.graphics.Color
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.PixelCopy
import android.view.SurfaceView
import android.view.TextureView
import android.view.View

/**
 * Reads the host-side wall-clock barcode drawn by `scripts/latency-probe.html`
 * back out of the presented video and logs one `OrchardProbe` line per read.
 *
 * Barcode layout (in blocks of equal size, magenta sentinels `S`):
 * ```
 * S b31..b16 S
 * S ~(row 0) S
 * S b15..b0  S
 * S ~(row 2) S
 * ```
 * The complement rows reject reads taken from a smeared or partially updated
 * frame. The value is the host's `Date.now()` modulo 2^32 at draw time; the
 * analysis script maps it onto the phone clock with a USB-measured offset.
 *
 * This is a diagnostic: the probe copies the presented surface, so it is
 * enabled only with `--ez latencyProbe true` and must not run during
 * smoothness runs. SurfaceView content is read with [PixelCopy], which copies
 * the buffer currently queued for display.
 */
class LatencyProbe(private val view: View) {
    private val handler = Handler(Looper.getMainLooper())
    private var copyInFlight = false
    private val bitmap: Bitmap = Bitmap.createBitmap(WIDTH, HEIGHT, Bitmap.Config.ARGB_8888)
    private val pixels = IntArray(WIDTH * HEIGHT)
    private var left = -1
    private var top = -1
    private var block = 0
    private var misses = 0

    /** Must run on the UI thread. */
    fun sample() {
        val wallMs = System.currentTimeMillis()
        when (view) {
            is TextureView -> {
                if (!view.isAvailable) return
                val copy = view.getBitmap(bitmap) ?: return
                analyze(copy, wallMs)
            }
            is SurfaceView -> {
                if (copyInFlight || !view.holder.surface.isValid) return
                copyInFlight = true
                PixelCopy.request(view, bitmap, { result ->
                    copyInFlight = false
                    if (result == PixelCopy.SUCCESS) analyze(bitmap, wallMs)
                }, handler)
            }
        }
    }

    private fun analyze(copy: Bitmap, wallMs: Long) {
        copy.getPixels(pixels, 0, WIDTH, 0, 0, WIDTH, HEIGHT)
        var value = if (block > 0) decode() else null
        if (value == null && locate()) {
            value = decode()
        }
        if (value == null) {
            if (++misses % 20 == 1) Log.w(TAG, "barcode not found (misses=$misses)")
            block = 0
            return
        }
        Log.i(TAG, "wallMs=$wallMs host32=$value")
    }

    private fun magenta(color: Int): Boolean =
        Color.red(color) > 170 && Color.blue(color) > 170 && Color.green(color) < 100

    private fun luma(color: Int): Int =
        (Color.red(color) * 3 + Color.green(color) * 6 + Color.blue(color)) / 10

    /** Finds the left sentinel column whose matching right sentinel sits 17 blocks away. */
    private fun locate(): Boolean {
        for (y in 0 until HEIGHT step 2) {
            var x = 0
            while (x < WIDTH) {
                if (!magenta(pixels[y * WIDTH + x])) {
                    x++
                    continue
                }
                val start = x
                while (x < WIDTH && magenta(pixels[y * WIDTH + x])) x++
                val run = x - start
                if (run !in 3..48) continue
                var yTop = y
                while (yTop > 0 && magenta(pixels[(yTop - 1) * WIDTH + start + run / 2])) yTop--
                var yBottom = y
                while (yBottom < HEIGHT - 1 && magenta(pixels[(yBottom + 1) * WIDTH + start + run / 2])) yBottom++
                val size = (yBottom - yTop + 1) / 4
                if (size < 3 || kotlin.math.abs(size - run) > maxOf(2, run / 4)) continue
                val rightX = start + 17 * size + size / 2
                val midY = yTop + size / 2
                if (rightX >= WIDTH || !magenta(pixels[midY * WIDTH + rightX])) continue
                left = start
                top = yTop
                block = size
                return true
            }
        }
        return false
    }

    private fun decode(): Long? {
        val half = block / 2
        fun bit(column: Int, row: Int): Int? {
            val x = left + (column + 1) * block + half
            val y = top + row * block + half
            if (x !in 0 until WIDTH || y !in 0 until HEIGHT) return null
            val l = luma(pixels[y * WIDTH + x])
            return when {
                l > 160 -> 1
                l < 90 -> 0
                else -> null
            }
        }
        if (!magenta(pixels[(top + half) * WIDTH + left + half])) return null
        var value = 0L
        for (pair in 0..1) {
            for (column in 0 until 16) {
                val bit = bit(column, pair * 2) ?: return null
                val inverse = bit(column, pair * 2 + 1) ?: return null
                if (bit == inverse) return null
                value = (value shl 1) or bit.toLong()
            }
        }
        return value
    }

    private companion object {
        const val TAG = "OrchardProbe"
        const val WIDTH = 640
        const val HEIGHT = 360
    }
}
