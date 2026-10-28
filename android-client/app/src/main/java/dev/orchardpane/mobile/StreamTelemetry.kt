package dev.orchardpane.mobile

import android.util.Log
import java.util.Locale
import kotlin.math.abs

/**
 * Per-second video pipeline telemetry, logged under the `OrchardStats` tag.
 *
 * It answers the questions decoded-frame counts cannot: did frames arrive in
 * bursts (arrival gaps), did they queue in the network (one-way delay above
 * the best recent sample), were they dropped before decode (and why), and did
 * the display show them at an even cadence (present gaps / stutters).
 *
 * One-way delay uses host PTS against the local monotonic clock. The clocks
 * are not synchronized, so only the excess over the minimum of the last
 * [BASELINE_WINDOWS] seconds is reported; that excess is queueing plus
 * jitter, which is exactly what makes a stream feel laggy.
 */
class StreamTelemetry(
    private val tag: String = "OrchardStats",
) {
    data class Report(
        val maxGapMs: Int,
        /** Full logcat line, also useful when copied to a bug report. */
        val logLine: String,
        /** Short multi-line overlay for on-device debugging. */
        val hud: String,
        /** Measured source cadence for the last window, or 0 when unknown. */
        val sourceFps: Int,
        val arrivedFps: Int,
        val presentedFps: Int,
        val decodeP50Ms: Int,
        val decodeP95Ms: Int,
        val droppedFrames: Int,
        val stutters: Int,
    )

    enum class Drop { CHANNEL, INPUT_BUFFER, WAIT_KEYFRAME, STALE }

    private val lock = Any()
    private var transport = "?"
    private var fps = 60

    private var arrived = 0
    private var arrivedKeyframes = 0
    private var videoBytes = 0L
    private var audioBytes = 0L
    private var lastArrivalNs = 0L
    private var lastPtsUs = Long.MIN_VALUE
    private var windowFirstPtsUs = Long.MIN_VALUE
    private var windowLastPtsUs = Long.MIN_VALUE
    private var windowPtsFrames = 0
    /** Measured average source interval, carried into presentation thresholds. */
    private var sourceIntervalUs = 0L
    private val ptsGapsUs = IntSamples()
    private var hostSkips = 0
    private val arrivalGapsUs = IntSamples()
    private val excessDelayUs = IntSamples()
    /** |arrival gap - PTS gap|: transit change with the source cadence removed. */
    private val transitDeltaUs = IntSamples()
    /** |this arrival gap - the previous one|: raw arrival timing noise. */
    private val arrivalJitterUs = IntSamples()
    /** |this PTS gap - the previous one|: irregular source cadence. */
    private val ptsCadenceJitterUs = IntSamples()
    private var previousArrivalGapUs = -1
    private var previousPtsGapUs = -1
    private var windowMinDelayUs = Long.MAX_VALUE
    private val baselineMins = ArrayDeque<Long>()

    private val drops = IntArray(Drop.entries.size)
    private var fed = 0
    private var decoded = 0
    private var lateReleases = 0
    private val releaseLateUs = IntSamples()

    private var presented = 0
    private var lastPresentNs = 0L
    private var lastVideoPtsUs = Long.MIN_VALUE
    private var lastVideoPresentNs = 0L
    /** Recently released frames as (host PTS, scheduled display time). */
    private val releaseTargets = ArrayDeque<Pair<Long, Long>>()
    private val presentGapsUs = IntSamples()
    private var stutters = 0

    val lastVideoPts: Long
        get() = synchronized(lock) { lastVideoPtsUs }

    val lastVideoPresentedNs: Long
        get() = synchronized(lock) { lastVideoPresentNs }

    /**
     * Host PTS that the display timeline says is on screen at [nowNs].
     *
     * Uses the render timestamp submitted with each frame rather than the
     * render callback, which reports some frames after they were already
     * scanned out. A frame stays visible until the next frame's slot, so the
     * PTS advances with the clock inside its own slot.
     */
    fun scheduledVideoPts(nowNs: Long): Long? = synchronized(lock) {
        var current: Pair<Long, Long>? = null
        var next: Pair<Long, Long>? = null
        for (entry in releaseTargets) {
            if (entry.second <= nowNs) {
                if (current == null || entry.second > current.second) current = entry
            } else if (next == null || entry.second < next.second) {
                next = entry
            }
        }
        val shown = current ?: return@synchronized null
        val elapsedUs = (nowNs - shown.second) / 1_000L
        val advanceUs = if (next != null) {
            elapsedUs.coerceAtMost((next.first - shown.first).coerceAtLeast(0L))
        } else {
            elapsedUs
        }
        shown.first + advanceUs
    }

    /** Release time of the frame the schedule says is on screen at [nowNs]. */
    fun scheduledVideoSlot(nowNs: Long): Pair<Long, Long>? = synchronized(lock) {
        var current: Pair<Long, Long>? = null
        for (entry in releaseTargets) {
            if (entry.second <= nowNs && (current == null || entry.second > current.second)) {
                current = entry
            }
        }
        current
    }

    private val arrivalByPts = LinkedHashMap<Long, Long>(64, 0.75f, false)
    private val fedByPts = LinkedHashMap<Long, Long>(64, 0.75f, false)
    private val arrivalToReleaseUs = IntSamples()
    /** MediaCodec feed to output-ready time, excluding the playout delay. */
    private val decodeDurationUs = IntSamples()

    private var extra: () -> String = { "" }
    private var latencyProvider: () -> String = { "" }

    fun configure(transport: String, fps: Int) = synchronized(lock) {
        this.transport = transport
        this.fps = fps.coerceIn(1, 240)
    }

    /** Updates the target cadence after a live host frame-rate change. */
    fun updateFps(fps: Int) = synchronized(lock) {
        this.fps = fps.coerceIn(1, 240)
    }

    /** Appends caller-owned counters (e.g. UDP receiver stats) to each line. */
    fun setExtra(provider: () -> String) = synchronized(lock) {
        extra = provider
    }

    /** Appends per-stage latency table (p50/p95) to each line and the HUD. */
    fun setLatencyProvider(provider: () -> String) = synchronized(lock) {
        latencyProvider = provider
    }

    fun onFrameArrived(ptsUs: Long, bytes: Int, keyframe: Boolean, nowNs: Long = System.nanoTime()) =
        synchronized(lock) {
            if (lastPtsUs != Long.MIN_VALUE && ptsUs < lastPtsUs - 1_000_000L) {
                // Host/encoder restart: the whole timeline moved back. Do not
                // carry the old baseline, arrival, or presentation windows into
                // the new session.
                lastPtsUs = Long.MIN_VALUE
                lastArrivalNs = 0L
                lastPresentNs = 0L
                windowFirstPtsUs = Long.MIN_VALUE
                windowLastPtsUs = Long.MIN_VALUE
                windowPtsFrames = 0
                windowMinDelayUs = Long.MAX_VALUE
                baselineMins.clear()
                arrivalGapsUs.clear()
                ptsGapsUs.clear()
                excessDelayUs.clear()
                transitDeltaUs.clear()
                arrivalJitterUs.clear()
                ptsCadenceJitterUs.clear()
                previousArrivalGapUs = -1
                previousPtsGapUs = -1
                arrivalByPts.clear()
                fedByPts.clear()
                lastVideoPtsUs = Long.MIN_VALUE
                lastVideoPresentNs = 0L
                releaseTargets.clear()
                hostSkips = 0
            }
            arrived++
            if (keyframe) arrivedKeyframes++
            videoBytes += bytes
            if (lastArrivalNs != 0L) {
                val arrivalGapUs = ((nowNs - lastArrivalNs) / 1_000L).toInt()
                arrivalGapsUs.add(arrivalGapUs)
                if (previousArrivalGapUs >= 0) {
                    arrivalJitterUs.add(abs(arrivalGapUs - previousArrivalGapUs))
                }
                previousArrivalGapUs = arrivalGapUs
            }
            lastArrivalNs = nowNs
            if (windowFirstPtsUs == Long.MIN_VALUE) windowFirstPtsUs = ptsUs
            windowLastPtsUs = ptsUs
            windowPtsFrames++
            if (lastPtsUs != Long.MIN_VALUE && ptsUs > lastPtsUs) {
                val gapUs = ptsUs - lastPtsUs
                ptsGapsUs.add(gapUs.coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
                if (previousPtsGapUs >= 0) {
                    ptsCadenceJitterUs.add(abs(gapUs.toInt() - previousPtsGapUs))
                }
                previousPtsGapUs = gapUs.toInt()
                if (previousArrivalGapUs >= 0) {
                    transitDeltaUs.add(abs(previousArrivalGapUs - gapUs.toInt()))
                }
                // The host skipped at least one source frame (capture or encode).
                if (gapUs > 1_500_000L / fps) hostSkips++
            }
            lastPtsUs = ptsUs
            val delayUs = nowNs / 1_000L - ptsUs
            windowMinDelayUs = minOf(windowMinDelayUs, delayUs)
            val baseline = minOf(windowMinDelayUs, baselineMins.minOrNull() ?: Long.MAX_VALUE)
            excessDelayUs.add((delayUs - baseline).coerceIn(0L, Int.MAX_VALUE.toLong()).toInt())
            arrivalByPts[ptsUs] = nowNs
            if (arrivalByPts.size > 120) {
                arrivalByPts.remove(arrivalByPts.keys.first())
            }
        }

    fun onAudio(bytes: Int) = synchronized(lock) { audioBytes += bytes }

    fun onDrop(reason: Drop) = synchronized(lock) { drops[reason.ordinal]++ }

    fun onFed(ptsUs: Long, nowNs: Long = System.nanoTime()) = synchronized(lock) {
        fed++
        fedByPts[ptsUs] = nowNs
        if (fedByPts.size > 120) fedByPts.remove(fedByPts.keys.first())
    }

    /**
     * Decoder output released for display at [targetNs] while the clock read [nowNs].
     *
     * The release is submitted with that display timestamp, so the frame's
     * target is the best in-app estimate of when it reaches the screen.
     */
    fun onReleased(ptsUs: Long, targetNs: Long, nowNs: Long) = synchronized(lock) {
        decoded++
        releaseTargets.addLast(ptsUs to targetNs)
        while (releaseTargets.size > 16) releaseTargets.removeFirst()
        if (targetNs < nowNs) {
            lateReleases++
            releaseLateUs.add(((nowNs - targetNs) / 1_000L).toInt())
        }
        val arrival = arrivalByPts.remove(ptsUs)
        if (arrival != null) {
            arrivalToReleaseUs.add(((maxOf(targetNs, nowNs) - arrival) / 1_000L).toInt())
        }
        val fedAt = fedByPts.remove(ptsUs)
        if (fedAt != null) {
            decodeDurationUs.add(((nowNs - fedAt) / 1_000L).toInt())
        }
    }

    /** A new frame reached the screen (TextureView latch or SurfaceView render callback). */
    fun onPresented(nowNs: Long = System.nanoTime(), ptsUs: Long? = null) = synchronized(lock) {
        presented++
        if (ptsUs != null) {
            lastVideoPtsUs = ptsUs
            lastVideoPresentNs = nowNs
        }
        if (lastPresentNs != 0L) {
            val gapUs = ((nowNs - lastPresentNs) / 1_000L).toInt()
            presentGapsUs.add(gapUs)
            val targetIntervalUs = 1_000_000L / fps
            // A source-limited stream naturally has 2x or 3x target gaps.
            // Count a presentation stutter only when it is worse than the
            // source's own cadence, not when the source is simply slower.
            val sourceThreshold = if (sourceIntervalUs > targetIntervalUs * 105 / 100) {
                sourceIntervalUs * 2
            } else {
                0L
            }
            if (gapUs.toLong() > maxOf(1_500_000L / fps, sourceThreshold)) stutters++
        }
        lastPresentNs = nowNs
    }

    /**
     * Emits one log line, builds a compact overlay, and resets the window.
     * Call once per second. [Report.maxGapMs] is -1 when no frames arrived.
     */
    fun flush(): Report {
        var maxGapMs = -1
        var hud = ""
        var sourceFps = 0
        var arrivedFps = 0
        var presentedFps = 0
        var decodeP50Ms = 0
        var decodeP95Ms = 0
        var droppedFrames = 0
        var stuttersCount = 0
        val line = synchronized(lock) {
            maxGapMs = arrivalGapsUs.maxMs()
            sourceFps = if (windowPtsFrames > 1 && windowLastPtsUs > windowFirstPtsUs) {
                ((windowPtsFrames - 1) * 1_000_000L / (windowLastPtsUs - windowFirstPtsUs)).toInt()
            } else {
                0
            }
            sourceIntervalUs = if (sourceFps > 0) 1_000_000L / sourceFps else 0L
            val more = extra()
            val latencyText = latencyProvider()
            val line = buildString {
                append(transport).append(' ')
                append("arr=").append(arrived).append(" key=").append(arrivedKeyframes)
                append(" src=").append(sourceFps)
                append(" vkbps=").append(videoBytes * 8 / 1000)
                append(" akbps=").append(audioBytes * 8 / 1000)
                append(" gap=").append(arrivalGapsUs.summaryMs())
                append(" ptsgap=").append(ptsGapsUs.summaryMs()).append(" hskip=").append(hostSkips)
                append(" qdelay=").append(excessDelayUs.summaryMs())
                append(" jit=").append(transitDeltaUs.summaryMs())
                append(" ajit=").append(arrivalJitterUs.summaryMs())
                append(" pjit=").append(ptsCadenceJitterUs.summaryMs())
                append(" fed=").append(fed).append(" dec=").append(decoded)
                append(" drop=").append(Drop.entries.joinToString("/") { drops[it.ordinal].toString() })
                append(" late=").append(lateReleases).append(':').append(releaseLateUs.summaryMs())
                append(" a2r=").append(arrivalToReleaseUs.summaryMs())
                append(" dlat=").append(decodeDurationUs.summaryMs())
                append(" pres=").append(presented).append(" pgap=").append(presentGapsUs.summaryMs())
                append(" stutter=").append(stutters)
                if (more.isNotEmpty()) append(' ').append(more)
                if (latencyText.isNotEmpty()) append(" | ").append(latencyText.replace('\n', ' '))
            }
            hud = buildString {
                append(transport).append("  src=").append(sourceFps)
                append("  target=").append(fps).append(" fps  ")
                append("%.1f".format(Locale.ROOT, videoBytes * 8 / 1_000_000.0)).append(" Mbps\n")
                append("arr=").append(arrived).append(" pres=").append(presented)
                append(" stutter=").append(stutters).append(" drop=")
                append(drops.sum()).append('\n')
                append("gap ").append(arrivalGapsUs.summaryMs())
                append("  q ").append(excessDelayUs.summaryMs())
                append("  dlat ").append(decodeDurationUs.summaryMs())
                if (more.isNotEmpty()) append('\n').append(more)
                if (latencyText.isNotEmpty()) append('\n').append(latencyText)
            }
            arrivedFps = arrived
            presentedFps = presented
            decodeP50Ms = decodeDurationUs.p50Ms()
            decodeP95Ms = decodeDurationUs.p95Ms()
            droppedFrames = drops.sum()
            stuttersCount = stutters
            if (windowMinDelayUs != Long.MAX_VALUE) {
                baselineMins.addLast(windowMinDelayUs)
                while (baselineMins.size > BASELINE_WINDOWS) baselineMins.removeFirst()
            }
            windowMinDelayUs = Long.MAX_VALUE
            arrived = 0
            arrivedKeyframes = 0
            videoBytes = 0
            audioBytes = 0
            arrivalGapsUs.clear()
            ptsGapsUs.clear()
            transitDeltaUs.clear()
            arrivalJitterUs.clear()
            ptsCadenceJitterUs.clear()
            previousArrivalGapUs = -1
            previousPtsGapUs = -1
            windowFirstPtsUs = Long.MIN_VALUE
            windowLastPtsUs = Long.MIN_VALUE
            windowPtsFrames = 0
            hostSkips = 0
            excessDelayUs.clear()
            drops.fill(0)
            fed = 0
            decoded = 0
            lateReleases = 0
            releaseLateUs.clear()
            presented = 0
            presentGapsUs.clear()
            stutters = 0
            arrivalToReleaseUs.clear()
            decodeDurationUs.clear()
            line
        }
        Log.i(tag, line)
        return Report(
            maxGapMs = maxGapMs,
            logLine = line,
            hud = hud,
            sourceFps = sourceFps,
            arrivedFps = arrivedFps,
            presentedFps = presentedFps,
            decodeP50Ms = decodeP50Ms,
            decodeP95Ms = decodeP95Ms,
            droppedFrames = droppedFrames,
            stutters = stuttersCount,
        )
    }

    /** Small reusable sample buffer with p50/p95/max in milliseconds. */
    private class IntSamples {
        private var values = IntArray(256)
        private var size = 0

        fun add(value: Int) {
            if (size == values.size) values = values.copyOf(size * 2)
            values[size++] = value
        }

        fun clear() {
            size = 0
        }

        fun maxMs(): Int = if (size == 0) -1 else values.copyOf(size).max() / 1000

        fun p50Ms(): Int = percentileMs(50)

        fun p95Ms(): Int = percentileMs(95)

        private fun percentileMs(percent: Int): Int {
            if (size == 0) return 0
            val sorted = values.copyOf(size).also { it.sort() }
            return sorted[(size * percent / 100).coerceIn(0, size - 1)] / 1000
        }

        fun summaryMs(): String {
            if (size == 0) return "-"
            val sorted = values.copyOf(size).also { it.sort() }
            fun ms(index: Int) = "%.1f".format(Locale.ROOT, sorted[index.coerceIn(0, size - 1)] / 1000.0)
            return "${ms(size / 2)}/${ms(size * 95 / 100)}/${ms(size - 1)}"
        }
    }

    private companion object {
        const val BASELINE_WINDOWS = 10
    }
}
