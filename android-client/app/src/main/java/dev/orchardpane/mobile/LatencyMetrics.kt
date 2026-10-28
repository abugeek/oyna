package dev.orchardpane.mobile

import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicIntegerArray
import java.util.concurrent.atomic.AtomicLong

/**
 * One measured stage of the capture-to-present path.
 *
 * Matches `crates/orchard-transport/src/latency.rs` and `docs/design/latency-budget.md`.
 */
enum class LatencyStage(val stageName: String, val index: Int) {
    CAPTURE("capture_us", 0),
    ENCODE("encode_us", 1),
    SEND("send_us", 2),
    RECV("recv_us", 3),
    REASSEMBLE("reassemble_us", 4),
    DECODE("decode_us", 5),
    PRESENT("present_us", 6);

    companion object {
        const val STAGE_COUNT = 7
        val ALL: Array<LatencyStage> = entries.toTypedArray()
    }
}

/** Percentiles for one stage over one aggregation window. */
data class StagePercentiles(
    val p50Us: Long = 0L,
    val p95Us: Long = 0L,
    val p99Us: Long = 0L,
    val samples: Long = 0L,
)

/** One second of per-stage percentiles. */
class LatencySnapshot(
    val stages: Array<StagePercentiles>,
    val windowMs: Long = 1000L,
) {
    fun stage(stage: LatencyStage): StagePercentiles =
        stages.getOrElse(stage.index) { StagePercentiles() }
}

/**
 * Decides which frames get traced logging.
 * The unsampled path is one relaxed atomic increment and a modulus check.
 */
class LatencySampler(interval: Int = DEFAULT_INTERVAL) {
    private val interval = AtomicInteger(maxOf(1, interval))
    private val counter = AtomicInteger(0)

    fun interval(): Int = maxOf(1, interval.get())

    fun setInterval(newInterval: Int) {
        interval.set(maxOf(1, newInterval))
    }

    /** Returns true for one frame in [interval]. Unsampled path is atomic inc + mod. */
    fun shouldSample(): Boolean {
        val currentInterval = interval()
        return (counter.getAndIncrement() % currentInterval) == 0
    }

    companion object {
        const val DEFAULT_INTERVAL = 60
    }
}

/**
 * Log-spaced bucket mathematics identical to Rust's `crates/orchard-transport/src/latency.rs`.
 * 192 buckets covering 1 us through ~67.1 s.
 */
object LatencyBucketMath {
    const val BUCKET_COUNT = 192

    fun bucketIndex(micros: Long): Int {
        val value = if (micros < 1L) 1L else micros
        val u32Val = if (value > 0xFFFFFFFFL) 0xFFFFFFFFL else value
        val log = 63 - java.lang.Long.numberOfLeadingZeros(u32Val)
        if (log < 3) {
            return u32Val.toInt()
        }
        val sub = ((u32Val ushr (log - 3)) and 7L).toInt()
        val index = 8 + (log - 3) * 8 + sub
        return if (index >= BUCKET_COUNT) BUCKET_COUNT - 1 else index
    }

    fun bucketUpperUs(index: Int): Long {
        if (index < 8) {
            return (index + 1).toLong()
        }
        val shifted = index - 8
        val log = 3 + shifted / 8
        val sub = shifted % 8
        val shift = log - 3
        val base = 9L + sub.toLong()
        val upper = (base shl shift) - 1L
        return if (upper > 0xFFFFFFFFL) 0xFFFFFFFFL else upper
    }

    fun percentileFromCounts(counts: IntArray, samples: Long, percentile: Int): Long {
        if (samples == 0L) return 0L
        val p = percentile.coerceIn(1, 100).toLong()
        val rank = ((samples * p) + 99L) / 100L
        var seen = 0L
        for (index in counts.indices) {
            seen += counts[index].toLong()
            if (seen >= rank) {
                return bucketUpperUs(index)
            }
        }
        return bucketUpperUs(BUCKET_COUNT - 1)
    }
}

/**
 * Lock-free, allocation-free fixed-size log-bucket histogram.
 */
class LatencyHistogram {
    private val buckets = AtomicIntegerArray(LatencyBucketMath.BUCKET_COUNT)
    private val samples = AtomicLong(0L)

    fun record(micros: Long) {
        val index = LatencyBucketMath.bucketIndex(micros)
        buckets.incrementAndGet(index)
        samples.incrementAndGet()
    }

    fun samples(): Long = samples.get()

    fun isNotEmpty(): Boolean = samples.get() > 0L

    fun takeSnapshot(): StagePercentiles {
        val sampleCount = samples.getAndSet(0L)
        if (sampleCount == 0L) return StagePercentiles()
        val counts = IntArray(LatencyBucketMath.BUCKET_COUNT)
        for (i in 0 until LatencyBucketMath.BUCKET_COUNT) {
            counts[i] = buckets.getAndSet(i, 0)
        }
        return StagePercentiles(
            p50Us = LatencyBucketMath.percentileFromCounts(counts, sampleCount, 50),
            p95Us = LatencyBucketMath.percentileFromCounts(counts, sampleCount, 95),
            p99Us = LatencyBucketMath.percentileFromCounts(counts, sampleCount, 99),
            samples = sampleCount,
        )
    }
}

/**
 * Per-stage lock-free histograms for the current window.
 */
class LatencyWindow {
    private val histograms = Array(LatencyStage.STAGE_COUNT) { LatencyHistogram() }

    fun record(stage: LatencyStage, micros: Long) {
        histograms[stage.index].record(micros)
    }

    fun samples(stage: LatencyStage): Long = histograms[stage.index].samples()

    fun takeSnapshot(windowMs: Long = 1000L): LatencySnapshot {
        val stages = Array(LatencyStage.STAGE_COUNT) { i ->
            histograms[i].takeSnapshot()
        }
        return LatencySnapshot(stages, windowMs)
    }
}
