package dev.orchardpane.mobile

/**
 * Maps host presentation timestamps onto the local monotonic clock with an
 * adaptive jitter buffer.
 *
 * `local = pts + baseline + delay`, where:
 * - `baseline` is the smallest `ready - pts` seen over the last
 *   [BASELINE_BUCKETS] seconds: the fastest path a frame has taken, including
 *   the unknown host/phone clock offset;
 * - `delay` is how much later than that best case frames are shown. It tracks
 *   a high percentile of recent delay variation: it rises immediately when a
 *   frame would have been late and decays slowly while the link is calm.
 *
 * A fixed anchor (the old design) froze whatever delay the first frame
 * happened to see: hundreds of milliseconds if the session started during a
 * Wi-Fi retry burst, or zero headroom if it started on a quiet one.
 *
 * Every change of the applied offset is visible: growing it repeats a frame,
 * shrinking it skips one. Moving it continuously (as a raw delay estimate
 * does) produced several skips per second on a clean link. The applied
 * offset therefore moves only in whole frame intervals: up as soon as a
 * frame would miss its slot, down one frame at a time after
 * [SHRINK_CALM_NS] without lateness.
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
    private class Baseline {
        private val buckets = ArrayDeque<Long>()
        private var bucketMin = Long.MAX_VALUE
        private var bucketStartNs = 0L

        fun observe(transitNs: Long, nowNs: Long) {
            if (bucketStartNs == 0L) bucketStartNs = nowNs
            if (nowNs - bucketStartNs >= 1_000_000_000L) {
                if (bucketMin != Long.MAX_VALUE) buckets.addLast(bucketMin)
                while (buckets.size > BASELINE_BUCKETS) buckets.removeFirst()
                bucketMin = Long.MAX_VALUE
                bucketStartNs = nowNs
            }
            bucketMin = minOf(bucketMin, transitNs)
        }

        val value: Long?
            get() {
                val best = minOf(bucketMin, buckets.minOrNull() ?: Long.MAX_VALUE)
                return best.takeIf { it != Long.MAX_VALUE }
            }

        fun reset() {
            buckets.clear()
            bucketMin = Long.MAX_VALUE
            bucketStartNs = 0L
        }
    }

    private val lock = Any()
    private val video = Baseline()
    private val audio = Baseline()
    private var delayNs = initialDelayNs.coerceIn(minDelayNs, maxDelayNs)
    /**
     * Delay-variation samples are kept as 1 ms bucket indices. The histogram
     * makes the p97/p99 lookups constant-time without copying or sorting the
     * whole window on every video frame.
     */
    private val excessBuckets = IntArray(EXCESS_WINDOW)
    private val excessHistogram = IntArray(EXCESS_HISTOGRAM_BUCKETS)
    private var excessCount = 0
    private var excessNext = 0
    private var lastDecayNs = 0L
    private var lastVideoPtsUs = Long.MIN_VALUE
    private var appliedOffsetNs: Long? = null
    private var lastShiftNs = 0L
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

    /** Reason code for the last target shift ("spike", "calm_step", "calm_smooth", "hold"). */
    val lastReason: String
        get() = synchronized(lock) { lastReasonCode }

    /** Formats a compact diagnostic line for telemetry: 'jitter_target=X because Y'. */
    fun diagnosticSummary(): String = synchronized(lock) {
        "jb=${appliedDelayNs / 1_000_000L} req=${lastRequiredDelayNs / 1_000_000L} " +
            "p90=${lastP90ExcessNs / 1_000_000L} why=$lastReasonCode"
    }

    /** Sets the quantum for playout shifts (the stream's frame interval). */
    fun setFrameRate(fps: Int) = synchronized(lock) {
        frameIntervalNs = 1_000_000_000L / fps.coerceIn(1, 240)
    }

    /**
     * Adapts the playout quantum to a source that is genuinely slower than
     * the negotiated rate. A static-screen source can be much slower still,
     * so only use the observed interval when it is within 2x of the target.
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
            video.reset()
            audio.reset()
            appliedOffsetNs = null
        }
        lastVideoPtsUs = ptsUs
        val transit = readyNs - ptsUs * 1_000L
        video.observe(transit, readyNs)
        val baseline = video.value ?: transit
        val lateBy = transit - baseline
        val bucket = (lateBy / EXCESS_BUCKET_NS)
            .coerceIn(0, (EXCESS_HISTOGRAM_BUCKETS - 1).toLong())
            .toInt()
        if (excessCount == EXCESS_WINDOW) {
            excessHistogram[excessBuckets[excessNext]]--
        } else {
            excessCount++
        }
        excessBuckets[excessNext] = bucket
        excessHistogram[bucket]++
        excessNext = (excessNext + 1) % EXCESS_WINDOW
        adapt(lateBy, readyNs)
        val offset = applyOffset(ptsUs, readyNs, baseline)
        ptsUs * 1_000L + offset
    }

    private fun applyOffset(ptsUs: Long, readyNs: Long, baseline: Long): Long {
        val quantum = if (sourceFrameIntervalNs > frameIntervalNs &&
            sourceFrameIntervalNs <= frameIntervalNs * 2
        ) {
            sourceFrameIntervalNs
        } else {
            frameIntervalNs
        }
        // A frame must be decoded with sufficient margin before its display slot.
        // We use minOf(quantum / 2, 8 ms) so lead doesn't artificially inflate hold at 30 fps.
        val lead = minOf(quantum / 2, 8_000_000L)
        val p90 = percentile(SHRINK_PERCENTILE)
        lastP90ExcessNs = p90
        val required = baseline + maxOf(minDelayNs, p90 + lead + MARGIN_NS)
        lastRequiredDelayNs = required - baseline
        var applied = appliedOffsetNs ?: (baseline + delayNs)
        val lateness = readyNs + lead - (ptsUs * 1_000L + applied)
        val shrinkStep = minOf(quantum, 16_666_667L)
        if (lateness > 0) {
            // Grow immediately by the deficit rounded up to vsync step to absorb the burst.
            applied += (lateness + shrinkStep - 1) / shrinkStep * shrinkStep
            lastShiftNs = readyNs
            lastReasonCode = "spike"
        } else if (applied - shrinkStep >= required &&
            readyNs - lastShiftNs >= shrinkCalm(applied - required)
        ) {
            applied -= shrinkStep
            lastShiftNs = readyNs
            lastReasonCode = "calm_step"
        } else if (applied > required &&
            readyNs - lastShiftNs >= shrinkCalm(applied - required)
        ) {
            val step = maxOf(1_000_000L, (applied - required) / 2)
            applied = maxOf(required, applied - step)
            lastShiftNs = readyNs
            lastReasonCode = "calm_smooth"
        } else {
            lastReasonCode = "hold"
        }
        val ceiling = baseline + maxDelayNs
        if (applied > ceiling) {
            applied -= (applied - ceiling + quantum - 1) / quantum * quantum
            lastReasonCode = "clamp_max"
        }
        appliedOffsetNs = applied
        appliedDelayNs = applied - baseline
        return applied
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
        ptsUs * 1_000L + audioBaseline + delayNs
    }

    /**
     * Grossly over-buffered (typically decoder warm-up at session start
     * or recovery from a Wi-Fi / Bluetooth outage burst): give frames back quickly.
     */
    private fun shrinkCalm(surplusNs: Long): Long =
        if (surplusNs >= 2 * frameIntervalNs) FAST_SHRINK_CALM_NS else SHRINK_CALM_NS

    private fun adapt(lateByNs: Long, nowNs: Long) {
        if (lateByNs + MARGIN_NS > delayNs) {
            // This frame would have been late: grow at once so the next burst
            // of the same size is absorbed.
            delayNs = (lateByNs + MARGIN_NS).coerceIn(minDelayNs, maxDelayNs)
            lastDecayNs = nowNs
            return
        }
        if (lastDecayNs == 0L) lastDecayNs = nowNs
        val elapsed = nowNs - lastDecayNs
        if (elapsed < DECAY_STEP_NS) return
        lastDecayNs = nowNs
        // Never shrink below what recent history needed.
        val floor = percentile(EXCESS_PERCENTILE) + MARGIN_NS
        val step = DECAY_PER_SECOND_NS * elapsed / 1_000_000_000L
        delayNs = maxOf(floor, delayNs - step).coerceIn(minDelayNs, maxDelayNs)
    }

    private fun percentile(fraction: Double): Long {
        if (excessCount == 0) return 0L
        val rank = ((excessCount - 1) * fraction).toInt()
        var cumulative = 0
        for (bucket in 0 until EXCESS_HISTOGRAM_BUCKETS) {
            cumulative += excessHistogram[bucket]
            if (cumulative > rank) {
                return bucket.toLong() * EXCESS_BUCKET_NS
            }
        }
        return (EXCESS_HISTOGRAM_BUCKETS - 1).toLong() * EXCESS_BUCKET_NS
    }

    private companion object {
        const val BASELINE_BUCKETS = 10
        const val BACKWARD_LIMIT_US = 1_000_000L
        const val TIMELINE_MATCH_NS = 1_000_000_000L
        /** About two seconds of 60 fps history / four seconds at 30 fps. */
        const val EXCESS_WINDOW = 120
        const val EXCESS_BUCKET_NS = 1_000_000L
        /** Covers the 400 ms maximum configured jitter delay. */
        const val EXCESS_HISTOGRAM_BUCKETS = 512
        const val EXCESS_PERCENTILE = 0.90
        const val SHRINK_PERCENTILE = 0.90
        const val MARGIN_NS = 3_000_000L
        const val DECAY_STEP_NS = 250_000_000L
        /** A one-off spike is forgotten within seconds; a recurring one keeps the floor up. */
        const val DECAY_PER_SECOND_NS = 10_000_000L
        /** Calm time required before giving back one frame of buffering. */
        const val SHRINK_CALM_NS = 1_500_000_000L
        const val FAST_SHRINK_CALM_NS = 400_000_000L
    }
}
