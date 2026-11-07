package oyna.abugeek.mobile

/**
 * One display mode, as the panel reports it.
 *
 * A plain value rather than `android.view.Display.Mode` so the choice can be
 * tested on the JVM: which mode to ask for is arithmetic, not Android.
 */
data class DisplayMode(val id: Int, val width: Int, val height: Int, val hz: Int)

/**
 * Which refresh rate to ask the panel for (plan 08 M5).
 *
 * A phone with a 120 Hz panel does not run at 120 Hz by default: the system
 * picks a mode for its own reasons, and a stream at 120 fps on a 60 Hz mode
 * judders. The overlay votes for the stream's rate, and the window asks for the
 * highest mode at the picture's size, so the panel is actually running at the
 * rate the stream is.
 */
object DisplayRefresh {
    /**
     * The frame-rate choices offered to a person.
     *
     * 30 and 60 always, plus every native mode up to the panel's rate, plus the
     * quality's own rate. A 60 Hz phone gets 30/60, a 90 Hz phone gets 90, and a
     * 144 Hz phone gets 144 instead of a fixed 120 ceiling.
     */
    fun rates(panelHz: Int, native: List<Int>, qualityFps: Int): List<Int> {
        val cap = panelHz.coerceIn(MIN_HZ, MAX_HZ)
        return (listOf(30, 60) + native + cap + qualityFps)
            .filter { it in MIN_HZ..cap }
            .distinct()
            .sorted()
    }

    /**
     * The mode to ask the panel for.
     *
     * The highest refresh at the picture's own size, because a mode at a
     * different size makes the compositor scale every frame. When no mode
     * matches the size, the highest refresh at any size: a scaled picture at the
     * right rate is better than a sharp one at half of it.
     */
    fun bestMode(modes: List<DisplayMode>, width: Int, height: Int, fps: Int): DisplayMode? {
        if (modes.isEmpty()) return null
        val sameSize = modes.filter { it.width == width && it.height == height }
        val pool = sameSize.ifEmpty { modes }
        // The highest rate that is not above what the stream can use, unless
        // every mode is above it: a 120 Hz panel showing 60 fps should still
        // run at 120, because a 60 fps stream on a 120 Hz panel is two presents
        // per frame and no judder.
        val wanted = pool.filter { it.hz >= fps }
        return (wanted.ifEmpty { pool }).maxByOrNull { it.hz }
    }

    /**
     * The cadence to vote for, in Hz.
     *
     * The stream's rate, capped by the panel: asking a 60 Hz panel for 120 is a
     * vote the system cannot honour, and some ROMs answer it by dropping the
     * surface.
     */
    fun cadence(fps: Int, panelHz: Int): Float =
        fps.coerceIn(MIN_HZ, panelHz.coerceIn(MIN_HZ, MAX_HZ)).toFloat()

    /** The lowest rate worth offering. */
    const val MIN_HZ = 30

    /** The highest rate a phone panel is expected to reach. */
    const val MAX_HZ = 240
}
