package oyna.abugeek.mobile

import android.os.Handler
import android.os.HandlerThread
import android.view.Choreographer

/**
 * Snaps MediaCodec release times onto the display's vsync grid.
 *
 * SurfaceFlinger shows a buffer at the first vsync after its timestamp. When
 * timestamps sit close to a vsync boundary, a millisecond of jitter puts two
 * frames into one refresh (one is dropped) and none into the next (the
 * previous frame repeats): visible judder although every frame arrived in
 * time. Targeting a point well before the intended vsync makes the choice of
 * refresh insensitive to that jitter. This is the approach ExoPlayer's
 * VideoFrameReleaseHelper uses (release ~80% of a refresh early).
 *
 * The host's 60 Hz and the phone's 60 Hz are independent clocks, so the
 * frame phase drifts slowly across the vsync grid. Plain nearest-vsync
 * rounding flips consecutive frames between neighbouring refreshes while the
 * phase sits near a rounding boundary (a burst of drops and repeats). Frames
 * therefore stay locked to the refresh after the previous frame's unless the
 * target is more than [HYSTERESIS_PERCENT] of a refresh away from it.
 */
class VsyncAligner(refreshRateHz: Float) {
    private val thread = HandlerThread(
        "orchard-vsync",
        android.os.Process.THREAD_PRIORITY_DISPLAY,
    ).also { it.start() }

    @Volatile
    private var vsyncNs = 0L

    @Volatile
    private var periodNs = (1_000_000_000.0 / refreshRateHz.coerceIn(24f, 240f)).toLong()

    @Volatile
    private var running = true

    /** Vsync assigned to the previous frame; only touched by the decoder output thread. */
    private var lastSlotNs = 0L

    private val callback = object : Choreographer.FrameCallback {
        override fun doFrame(frameTimeNanos: Long) {
            val previous = vsyncNs
            if (previous != 0L) {
                val delta = frameTimeNanos - previous
                // Track the real period (refresh rates drift from the nominal
                // value), ignoring skipped callbacks.
                if (delta in periodNs / 2..periodNs * 3 / 2) {
                    periodNs = (periodNs * 15 + delta) / 16
                }
            }
            vsyncNs = frameTimeNanos
            if (running) Choreographer.getInstance().postFrameCallback(this)
        }
    }

    init {
        Handler(thread.looper).post { Choreographer.getInstance().postFrameCallback(callback) }
    }

    /** Returns the release time for a frame intended to be shown at [targetNs]. */
    fun align(targetNs: Long): Long {
        val anchor = vsyncNs
        val period = periodNs
        if (anchor == 0L || period <= 0L) return targetNs
        val nearest = snap(targetNs, anchor, period)
        val previous = lastSlotNs
        val vsync = if (previous != 0L) {
            val next = snap(previous + period, anchor, period)
            if (kotlin.math.abs(targetNs - next) <= period * HYSTERESIS_PERCENT / 100) next else nearest
        } else {
            nearest
        }
        lastSlotNs = vsync
        return vsync - period * RELEASE_EARLY_PERCENT / 100
    }

    private fun snap(timeNs: Long, anchor: Long, period: Long): Long =
        anchor + Math.floorDiv(timeNs - anchor + period / 2, period) * period

    fun stop() {
        running = false
        thread.quitSafely()
    }

    private companion object {
        const val RELEASE_EARLY_PERCENT = 80
        const val HYSTERESIS_PERCENT = 75
    }
}
