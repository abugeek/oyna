package dev.orchardpane.mobile

/**
 * Maps host presentation timestamps onto the local monotonic clock with an
 * adaptive jitter buffer.
 *
 * `local = pts + baseline + delay`, where:
 * - `baseline` is a robust low percentile of the fastest `ready - pts` seen
 *   over the last ten seconds: the typical best case a frame has taken,
 *   including the unknown host/phone clock offset;
 * - `delay` is how much later than that best case frames are shown. It tracks
 *   a high percentile of recent transit variation: it rises immediately when
 *   a frame would have been late and decays smoothly while the link is calm.
 *
 * A fixed anchor (the old design) froze whatever delay the first frame
 * happened to see: hundreds of milliseconds if the session started during a
 * Wi-Fi retry burst, or zero headroom if it started on a quiet one.
 *
 * Audio shares the video timeline when the host's audio PTS lives on it (its
 * transit is within [TIMELINE_MATCH_NS] of video's), which keeps A/V in sync.
 * Hosts that stamp audio on another clock get an independent audio baseline
 * instead of re-anchoring the shared one back and forth.
 */
class PlaybackClock(
    private val minDelayNs: Long = 8_000_000L,
    private val maxDelayNs: Long = 150_000_000L,
    initialDelayNs: Long = 35_000_000L,
) {
    private val lock = Any()
    private val video = TransitBaseline(BASELINE_SECONDS)
    private val audio = TransitBaseline(BASELINE_SECONDS)
    private val excess = TransitJitterEstimator(EXCESS_WINDOW, EXCESS_BUCKET_NS)
    private val controller = JitterTargetController(
        initialNs = initialDelayNs,
        minNs = minDelayNs,
        maxNs = maxDelayNs,
        leadNs = MIN_LEAD_NS,
        marginNs = MARGIN_NS,
    )
    private var defaultDelayNs = initialDelayNs
    private var lastVideoPtsUs = Long.MIN_VALUE
    private var appliedOffsetNs: Long? = null
    private var frameIntervalNs = 16_666_667L
    private var sourceFrameIntervalNs = 0L
    private var appliedDelayNs = initialDelayNs
    private var lastRequiredDelayNs = initialDelayNs
    private var lastP90ExcessNs = 0L
    private var lastReasonCode = "init"

    /** Buffering currently applied above the fastest recent path, for telemetry. */
    val currentDelayMs: Long
        get() = synchronized(lock) { appliedDelayNs / 1_000_000L }

    /** Baseline buffering target required by recent network jitter, for telemetry. */
    val requiredDelayMs: Long
        get() = synchronized(lock) { lastRequiredDelayNs / 1_000_000L }

    /** 90th percentile excess transit variation across recent history, for telemetry. */
    val p90ExcessMs: Long
        get() = synchronized(lock) { lastP90ExcessNs / 1_000_000L }

    /** Reason code for the last target shift ("spike", "floor", "calm", "hold"). */
    val lastReason: String
        get() = synchronized(lock) { lastReasonCode }

    /** Number of immediate growths since the stream started, for telemetry. */
    val growEvents: Long
        get() = synchronized(lock) { controller.growCount }

    /** Number of calm decays since the stream started, for telemetry. */
    val shrinkEvents: Long
        get() = synchronized(lock) { controller.shrinkCount }

    /** Formats a compact diagnostic line for telemetry: 'jitter_target=X because Y'. */
    fun diagnosticSummary(): String = synchronized(lock) {
        "jb=${appliedDelayNs / 1_000_000L} req=${lastRequiredDelayNs / 1_000_000L} " +
            "p90=${lastP90ExcessNs / 1_000_000L} why=$lastReasonCode " +
            "grows=${controller.growCount} shrinks=${controller.shrinkCount}"
    }

    /** Sets the quantum for playout shifts (the stream's frame interval). */
    fun setFrameRate(fps: Int) = synchronized(lock) {
        frameIntervalNs = 1_000_000_000L / fps.coerceIn(1, 240)
    }

    /**
     * Adapts the playout lead to a source that is genuinely slower than the
     * negotiated rate. A static-screen source can be much slower still, so
     * only use the observed interval when it is within 2x of the target.
     */
    fun setSourceFrameRate(fps: Int) = synchronized(lock) {
        sourceFrameIntervalNs = if (fps in 1..240) 1_000_000_000L / fps else 0L
    }

    /**
     * Display time for a decoded video frame that became ready at [readyNs].
     * A result earlier than [readyNs] means the frame is late and should be
     * shown immediately.
     */
    fun videoTargetNanos(ptsUs: Long, readyNs: Long): Long = synchronized(lock) {
        if (lastVideoPtsUs != Long.MIN_VALUE && ptsUs < lastVideoPtsUs - BACKWARD_LIMIT_US) {
            // Encoder restart: the timeline jumped back.
            reset()
        }
        lastVideoPtsUs = ptsUs
        val transit = readyNs - ptsUs * 1_000L
        video.observe(transit, readyNs)
        val baseline = video.value ?: transit
        val lateBy = (transit - baseline).coerceAtLeast(0L)
        excess.add(lateBy)
        val p90 = excess.percentile(EXCESS_PERCENTILE)
        val lead = leadNanos()
        val required = maxOf(minDelayNs, p90 + lead + MARGIN_NS)
        lastP90ExcessNs = p90
        lastRequiredDelayNs = required
        val applied = controller.onFrame(lateBy, required, readyNs)
        lastReasonCode = when (controller.reason) {
            "grow" -> "spike"
            else -> controller.reason
        }
        val ceiling = maxDelayNs
        if (applied >= ceiling && lateBy + lead + MARGIN_NS > ceiling) {
            lastReasonCode = "clamp_max"
        }
        appliedDelayNs = applied
        val offset = baseline + applied
        appliedOffsetNs = offset
        ptsUs * 1_000L + offset
    }

    /** Playout time for an audio packet received at [receivedNs]. */
    fun audioTargetNanos(ptsUs: Long, receivedNs: Long): Long = synchronized(lock) {
        val transit = receivedNs - ptsUs * 1_000L
        audio.observe(transit, receivedNs)
        val videoBaseline = video.value
        val audioBaseline = audio.value ?: transit
        val videoOffset = appliedOffsetNs
        if (videoBaseline != null && videoOffset != null &&
            kotlin.math.abs(audioBaseline - videoBaseline) < TIMELINE_MATCH_NS
        ) {
            // Same timeline: play audio against the video mapping for A/V sync.
            return@synchronized ptsUs * 1_000L + videoOffset
        }
        ptsUs * 1_000L + audioBaseline + appliedDelayNs
    }

    /**
     * Frame lead: a frame must be decoded with sufficient margin before its
     * display slot. Capped at 8 ms so it does not inflate the hold at 24-30 fps.
     */
    private fun leadNanos(): Long {
        val quantum = if (sourceFrameIntervalNs > frameIntervalNs &&
            sourceFrameIntervalNs <= frameIntervalNs * 2
        ) {
            sourceFrameIntervalNs
        } else {
            frameIntervalNs
        }
        return minOf(quantum / 2, MIN_LEAD_NS)
    }

    private fun reset() {
        video.reset()
        audio.reset()
        excess.clear()
        controller.reset(defaultDelayNs)
        appliedOffsetNs = null
        appliedDelayNs = defaultDelayNs
        lastRequiredDelayNs = defaultDelayNs
        lastP90ExcessNs = 0L
        lastReasonCode = "reset"
    }

    private companion object {
        const val BASELINE_SECONDS = 10
        const val BACKWARD_LIMIT_US = 1_000_000L
        const val TIMELINE_MATCH_NS = 1_000_000_000L
        /** About four seconds of 30 fps history. */
        const val EXCESS_WINDOW = 120
        const val EXCESS_BUCKET_NS = 1_000_000L
        const val EXCESS_PERCENTILE = 0.90
        const val MARGIN_NS = 3_000_000L
        const val MIN_LEAD_NS = 8_000_000L
    }
}
