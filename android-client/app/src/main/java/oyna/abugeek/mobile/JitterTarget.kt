package oyna.abugeek.mobile

/**
 * Sliding-window percentile estimator for transit variation.
 *
 * Samples are 1 ms bucket indices in a fixed ring; percentile lookups walk a
 * histogram, so a video frame never sorts or allocates. The window is measured
 * in frames: 120 frames is about four seconds at 30 fps, long enough to see a
 * burst of Wi-Fi retries but short enough to forget a one-off outage.
 */
class TransitJitterEstimator(
    private val windowFrames: Int = 120,
    private val bucketNs: Long = 1_000_000L,
    private val maxBuckets: Int = 512,
) {
    private val samples = IntArray(windowFrames.coerceAtLeast(1))
    private val histogram = IntArray(maxBuckets.coerceAtLeast(1))
    private var count = 0
    private var next = 0

    val size: Int
        get() = count

    fun add(excessNs: Long) {
        val bucket = (excessNs / bucketNs)
            .coerceIn(0, (histogram.size - 1).toLong())
            .toInt()
        if (count == samples.size) {
            histogram[samples[next]]--
        } else {
            count++
        }
        samples[next] = bucket
        histogram[bucket]++
        next = (next + 1) % samples.size
    }

    /** Percentile of the window, in nanoseconds. [fraction] is 0.0..1.0. */
    fun percentile(fraction: Double): Long {
        if (count == 0) return 0L
        val rank = ((count - 1) * fraction.coerceIn(0.0, 1.0)).toInt()
        var cumulative = 0
        for (bucket in histogram.indices) {
            cumulative += histogram[bucket]
            if (cumulative > rank) {
                return bucket.toLong() * bucketNs
            }
        }
        return (histogram.size - 1).toLong() * bucketNs
    }

    fun clear() {
        if (count == 0) return
        samples.fill(0)
        histogram.fill(0)
        count = 0
        next = 0
    }
}

/**
 * Robust anchor for the fastest achievable transit.
 *
 * The previous anchor was the absolute minimum over ten seconds: one lucky
 * frame (a capture/encode pipeline that happened to flush early) then made
 * every normal frame look 10-40 ms "late", which the playout hold faithfully
 * added as latency. This keeps the per-second minima instead and uses a low
 * percentile of them, so up to two unusually fast seconds out of ten are
 * ignored. It updates once a second and never allocates per frame.
 */
class TransitBaseline(
    private val seconds: Int = 10,
    /** Fraction of the per-second minima ignored as unrepresentatively fast. */
    private val percentile: Double = 0.30,
) {
    private val minima = LongArray(seconds.coerceAtLeast(1)) { Long.MAX_VALUE }
    private val sorted = LongArray(seconds.coerceAtLeast(1))
    private var bucketStartNs = 0L
    private var bucketMin = Long.MAX_VALUE
    private var next = 0
    private var filled = 0
    private var cached: Long? = null

    fun observe(transitNs: Long, nowNs: Long) {
        if (bucketStartNs == 0L) bucketStartNs = nowNs
        if (nowNs - bucketStartNs >= NS_PER_SECOND) {
            closeBucket()
            bucketStartNs = nowNs
        }
        if (transitNs < bucketMin) bucketMin = transitNs
        if (cached == null) cached = transitNs
    }

    val value: Long?
        get() = cached

    fun reset() {
        minima.fill(Long.MAX_VALUE)
        bucketMin = Long.MAX_VALUE
        bucketStartNs = 0L
        next = 0
        filled = 0
        cached = null
    }

    private fun closeBucket() {
        if (bucketMin != Long.MAX_VALUE) {
            minima[next] = bucketMin
            next = (next + 1) % minima.size
            if (filled < minima.size) filled++
        }
        bucketMin = Long.MAX_VALUE
        if (filled == 0) return
        for (index in 0 until filled) sorted[index] = minima[index]
        for (index in 1 until filled) {
            val value = sorted[index]
            var position = index - 1
            while (position >= 0 && sorted[position] > value) {
                sorted[position + 1] = sorted[position]
                position--
            }
            sorted[position + 1] = value
        }
        val rank = ((filled - 1) * percentile).toInt().coerceIn(0, filled - 1)
        cached = sorted[rank]
    }

    private companion object {
        const val NS_PER_SECOND = 1_000_000_000L
    }
}

/**
 * Playout-hold controller: grow at once towards the hold the current frame
 * needed, decay smoothly back to the estimator floor while the link is calm.
 *
 * The old controller added a whole display interval for *any* frame that
 * missed its slot, while shrinking only after a full calm period. A source
 * with a heavy tail of 30-100 ms transit samples (normal for 2.4 GHz and for
 * a static desktop re-encoded at ~25 fps) therefore ratcheted the hold up to
 * its 150 ms ceiling and stayed there. Growing to the exact deficit keeps the
 * fast path for a real outage without accumulating overshoot.
 */
class JitterTargetController(
    initialNs: Long,
    private val minNs: Long,
    private val maxNs: Long,
    private val leadNs: Long = 0L,
    private val marginNs: Long = 0L,
    private val growStepNs: Long = 1_000_000L,
    private val calmNs: Long = 1_000_000_000L,
    private val decayIntervalNs: Long = 250_000_000L,
    private val maxDecayStepNs: Long = 50_000_000L,
    /**
     * A single tail shorter than this is shown late instead of raising the
     * hold for the next seconds. Two late frames inside [lateBurstNs] still
     * grow at once, and an outage-sized deficit always grows at once.
     */
    private val spikeThresholdNs: Long = 100_000_000L,
    private val lateBurstNs: Long = 500_000_000L,
) {
    private val floorNs = minNs.coerceAtMost(maxNs)
    private val ceilingNs = maxNs.coerceAtLeast(floorNs)
    var appliedNs: Long = initialNs.coerceIn(floorNs, ceilingNs)
        private set
    var lastGrowNs: Long = 0L
        private set
    var lastShrinkNs: Long = 0L
        private set
    var growCount: Long = 0L
        private set
    var shrinkCount: Long = 0L
        private set
    var reason: String = "init"
        private set
    private var lastLateNs = Long.MIN_VALUE

    /**
     * [excessNs] is this frame's transit above the baseline; [requiredNs] is
     * the hold the recent jitter distribution needs. Returns the hold to apply.
     */
    fun onFrame(excessNs: Long, requiredNs: Long, nowNs: Long): Long {
        val required = requiredNs.coerceIn(floorNs, ceilingNs)
        val needed = (excessNs + leadNs + marginNs).coerceIn(floorNs, ceilingNs)
        val deficit = needed - appliedNs
        if (deficit > 0) {
            val repeated = lastLateNs != Long.MIN_VALUE && nowNs - lastLateNs <= lateBurstNs
            lastLateNs = nowNs
            if (deficit >= spikeThresholdNs || repeated) {
                val step = ((deficit + growStepNs - 1) / growStepNs) * growStepNs
                appliedNs = (appliedNs + step).coerceAtMost(ceilingNs)
                lastGrowNs = nowNs
                growCount++
                reason = if (appliedNs >= ceilingNs && needed > ceilingNs) "clamp_max" else "grow"
            } else {
                // One isolated tail: display it immediately rather than adding
                // latency to the next seconds of frames.
                reason = "late"
            }
        } else if (required > appliedNs) {
            // The distribution now needs more than the hold in hand: raise the
            // floor immediately rather than waiting for a frame to be late.
            appliedNs = required
            lastGrowNs = nowNs
            growCount++
            reason = "floor"
        } else if (appliedNs > required && nowNs - lastGrowNs >= calmNs &&
            nowNs - lastShrinkNs >= decayIntervalNs
        ) {
            val excessAboveFloor = appliedNs - required
            val step = minOf(maxDecayStepNs, maxOf(growStepNs, excessAboveFloor / 2))
            appliedNs = maxOf(required, appliedNs - step)
            lastShrinkNs = nowNs
            shrinkCount++
            reason = "calm"
        } else {
            reason = "hold"
        }
        return appliedNs
    }

    fun reset(initialNs: Long) {
        appliedNs = initialNs.coerceIn(floorNs, ceilingNs)
        lastGrowNs = 0L
        lastShrinkNs = 0L
        lastLateNs = Long.MIN_VALUE
        growCount = 0L
        shrinkCount = 0L
        reason = "init"
    }
}
