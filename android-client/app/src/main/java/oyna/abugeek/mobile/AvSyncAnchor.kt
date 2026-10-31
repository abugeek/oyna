package oyna.abugeek.mobile

/**
 * Bounded closed-loop correction for A/V sync when the audio path is later
 * than video.
 *
 * The only safe client-side direction is to delay video: audio cannot be made
 * to arrive earlier. One sample per second is the measured on-screen offset
 * (audio PTS minus the displayed frame PTS). A negative value means audio is
 * late. The anchor moves the video target by at most [maxStepMs] per sample,
 * never more than [maxCorrectionMs], and gives the extra delay back when the
 * audio is no longer late.
 */
class AvSyncAnchor(
    private val maxCorrectionMs: Double = 30.0,
    /** Severe (audible) offsets may use more video delay than the normal cap. */
    private val severeMaxCorrectionMs: Double = 40.0,
    private val maxStepMs: Double = 5.0,
    private val decayStepMs: Double = 3.0,
    /** Audio later than this is clearly audible; target a tighter offset. */
    private val severeBelowMs: Double = -45.0,
    private val severeTargetMs: Double = 20.0,
    private val normalTargetMs: Double = 30.0,
    /** Give the delay back when audio is no longer later than this. */
    private val releaseAboveMs: Double = -25.0,
) {
    var correctionMs: Double = 0.0
        private set
    private var severe = false
    private var smoothedMs: Double? = null

    /** Returns the video delay to apply for this one-second sample. */
    fun onSample(offsetMs: Double): Double {
        if (!offsetMs.isFinite()) return correctionMs
        // Low-pass the per-second measurement: one bad slot sample must not
        // swing the video target by tens of milliseconds.
        val previous = smoothedMs
        val offset = if (previous == null) offsetMs else previous + 0.4 * (offsetMs - previous)
        smoothedMs = offset
        if (offset < severeBelowMs) severe = true
        if (offset > -severeTargetMs) severe = false
        // Tolerance is asymmetric: audio late by 30 ms is not noticed, so a
        // normal sample only needs to reach -30 ms. A severe offset (>45 ms)
        // targets -20 ms instead.
        val target = if (severe) severeTargetMs else normalTargetMs
        val cap = if (severe) severeMaxCorrectionMs else maxCorrectionMs
        if (offset < -target) {
            val wanted = (-offset - target).coerceAtLeast(0.0)
            correctionMs = (correctionMs + minOf(maxStepMs, wanted))
                .coerceAtMost(cap)
        } else if (offset > releaseAboveMs) {
            correctionMs = (correctionMs - minOf(decayStepMs, offset - releaseAboveMs))
                .coerceAtLeast(0.0)
        }
        return correctionMs
    }

    fun reset() {
        correctionMs = 0.0
        severe = false
        smoothedMs = null
    }
}
