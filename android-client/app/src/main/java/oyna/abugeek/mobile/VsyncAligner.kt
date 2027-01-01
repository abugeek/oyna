package oyna.abugeek.mobile

import android.os.Handler
import android.os.HandlerThread
import android.view.Choreographer

/** The decoder and display loop share one outstanding frame callback.
 * Serialize the idle transition with new input so a wakeup cannot be lost. */
internal class VsyncSampling(private var lastInputNs: Long) {
    private var scheduled = true

    @Synchronized
    fun onInput(nowNs: Long): Boolean {
        lastInputNs = nowNs
        if (scheduled) return false
        scheduled = true
        return true
    }

    @Synchronized
    fun continueSampling(nowNs: Long): Boolean {
        scheduled = nowNs - lastInputNs < 250_000_000L
        return scheduled
    }
}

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
    @Volatile
    private var vsyncNs = 0L

    @Volatile
    private var periodNs = (1_000_000_000.0 / refreshRateHz.coerceIn(24f, 240f)).toLong()

    @Volatile
    private var running = true

    private val sampling = VsyncSampling(System.nanoTime())

    // The short MediaCodec render reports can use this session's display
    // looper. Readers must never wait for the looper to start.
    @Volatile internal var renderHandler: Handler? = null
        private set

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
            if (running && sampling.continueSampling(frameTimeNanos)) {
                vsyncNs = frameTimeNanos
                Choreographer.getInstance().postFrameCallback(this)
            } else {
                // An old phase may be invalid after a display refresh change.
                vsyncNs = 0L
            }
        }
    }

    // Accessing thread.looper in the constructor blocks the first layout.
    private val thread = object : HandlerThread("oyna-vsync", android.os.Process.THREAD_PRIORITY_DISPLAY) {
        override fun onLooperPrepared() {
            renderHandler = Handler(looper)
            if (running) Choreographer.getInstance().postFrameCallback(callback)
        }
    }.also { it.start() }

    /** Restart before MediaCodec produces the next picture. The handler
     * remains available for render reports while the display is still. */
    fun onVideoInput() {
        if (running && sampling.onInput(System.nanoTime())) {
            renderHandler?.post {
                if (running) Choreographer.getInstance().postFrameCallback(callback)
            }
        }
    }

    /** Leave a refresh for the first picture, then use the next slot
     * instead of waiting out the full Desk jitter target. */
    fun startupTarget(firstNs: Long, readyNs: Long, second: Boolean): Long? =
        startupSlot(firstNs, readyNs, periodNs, second)

    /** Returns the release time for a frame intended to be shown at [targetNs]. */
    fun align(targetNs: Long, nowNs: Long = System.nanoTime()): Long {
        val anchor = vsyncNs
        val period = periodNs
        if (anchor == 0L || period <= 0L) return maxOf(targetNs, nowNs)
        val clampedTarget = maxOf(targetNs, nowNs)
        val nearest = snap(clampedTarget, anchor, period)
        val previous = lastSlotNs
        var vsync = if (previous != 0L) {
            val next = snap(previous + period, anchor, period)
            if (kotlin.math.abs(clampedTarget - next) <= period * HYSTERESIS_PERCENT / 100) {
                next
            } else {
                nearest
            }
        } else {
            nearest
        }
        // Keep assigned vsync slots strictly monotonic and never in the past so two
        // consecutive frames cannot collide into the same refresh.
        if (previous != 0L && vsync <= previous) {
            vsync = snap(previous + period, anchor, period)
        }
        while (vsync < nowNs) {
            vsync += period
        }
        lastSlotNs = vsync
        return maxOf(vsync - period * RELEASE_EARLY_PERCENT / 100, nowNs)
    }

    private fun snap(timeNs: Long, anchor: Long, period: Long): Long =
        anchor + Math.floorDiv(timeNs - anchor + period / 2, period) * period

    /** Clears the last-slot lock after a catch-up drop or ASAP release. */
    fun reset() {
        lastSlotNs = 0L
    }

    fun stop() {
        running = false
        thread.quitSafely()
    }

    private companion object {
        /**
         * Release dead-center between VSync N-1 and VSync N (±8.3 ms margin at
         * 60 Hz) so ±3-4 ms of SurfaceFlinger / Choreographer phase jitter
         * cannot push two consecutive frames into the same composition window.
         */
        const val RELEASE_EARLY_PERCENT = 50
        const val HYSTERESIS_PERCENT = 75
    }
}

// Reserve a full refresh for the opening buffer even if decoding is late.
// A burst can include more than one follow-up. Keep them on the aligner's
// ordered slots until the first slot is safe, then resume regular playback.
internal fun startupSlot(firstNs: Long, readyNs: Long, periodNs: Long, second: Boolean): Long? {
    val elapsed = readyNs - firstNs
    if (elapsed !in 0L until 80_000_000L) return null
    val gap = 2 * periodNs
    if (!second && elapsed >= gap) return null
    return maxOf(readyNs, firstNs + gap)
}

internal fun protectOpeningSlot(alignedNs: Long, openingNs: Long?): Long =
    if (openingNs == null) alignedNs else maxOf(alignedNs, openingNs)
