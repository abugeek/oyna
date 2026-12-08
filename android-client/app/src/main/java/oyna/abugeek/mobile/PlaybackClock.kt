package oyna.abugeek.mobile

import uniffi.oyna_viewer_ffi.SessionModeFfi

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
    /**
     * Opt-in: delay video towards late audio. Off by default because it costs
     * 20-30 ms of video latency to move audio that is already within the
     * perceptual tolerance (audio up to ~100 ms behind video is rarely noticed).
     */
    private val avAnchorEnabled: Boolean = false,
) {
    private val lock = Any()
    private val video = TransitBaseline(BASELINE_SECONDS)
    private val audio = TransitBaseline(BASELINE_SECONDS)
    private val excess = TransitJitterEstimator(EXCESS_WINDOW, EXCESS_BUCKET_NS)
    private val avAnchor = AvSyncAnchor()
    private val controller = JitterTargetController(
        initialNs = initialDelayNs,
        minNs = minDelayNs,
        maxNs = maxDelayNs,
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
    private var lastAvSampleNs = 0L
    /**
     * Arrival jitter of the audio stream, for the game-mode target (plan 12 M2).
     *
     * Two seconds of 10 ms packets: long enough to see a burst of Wi-Fi
     * retries, short enough to forget a one-off outage.
     */
    private val audioExcess = TransitJitterEstimator(AUDIO_EXCESS_WINDOW, EXCESS_BUCKET_NS)
    private var audioFrameDurationUs = 20_000L

    /** The session mode, as the host confirmed it. */
    @Volatile
    var mode: SessionModeFfi = SessionModeFfi.DESK

    /** Buffering currently applied above the fastest recent path, for telemetry. */
    val currentDelayMs: Long
        get() = synchronized(lock) { appliedDelayNs / 1_000_000L }

    /** Baseline buffering target required by recent network jitter, for telemetry. */
    val requiredDelayMs: Long
        get() = synchronized(lock) { lastRequiredDelayNs / 1_000_000L }

    /** High-percentile (85th) excess transit variation across recent history, for telemetry. */
    val p90ExcessMs: Long
        get() = synchronized(lock) { lastP90ExcessNs / 1_000_000L }

    /** Robust video arrival baseline, for A/V diagnosis. */
    val videoBaselineMs: Long
        get() = synchronized(lock) { video.value?.div(1_000_000L) ?: -1L }

    /** Robust audio arrival baseline, for A/V diagnosis. */
    val audioBaselineMs: Long
        get() = synchronized(lock) { audio.value?.div(1_000_000L) ?: -1L }

    /**
     * Audio minus video arrival baseline. Zero means both streams took the
     * same path; a positive value is audio arriving later than video.
     */
    val timelineDeltaMs: Long
        get() = synchronized(lock) {
            val videoValue = video.value ?: return@synchronized -999L
            val audioValue = audio.value ?: return@synchronized -999L
            (audioValue - videoValue) / 1_000_000L
        }

    /** Video delay currently added by the A/V anchor, for telemetry. */
    val avCorrectionMs: Long
        get() = synchronized(lock) { avAnchor.correctionMs.toLong() }

    /**
     * One on-screen A/V offset sample (audio PTS minus displayed frame PTS,
     * negative when audio is late). Called once per second from the logger.
     */
    fun onAvOffsetSample(offsetMs: Double, nowNs: Long = System.nanoTime()) = synchronized(lock) {
        if (!avAnchorEnabled) return@synchronized
        lastAvSampleNs = nowNs
        avAnchor.onSample(offsetMs)
    }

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
            "p85=${lastP90ExcessNs / 1_000_000L} why=$lastReasonCode " +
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
     * Display time for a decoded video frame that became ready at [readyNs]
     * after arriving locally at [arrivedNs].
     *
     * Jitter is measured from arrival, not from decoder completion: a slow
     * MediaCodec output must not look like network jitter, because buffering
     * more cannot make an already-decoded frame ready sooner. The hold adds a
     * fixed decode allowance so a frame that decodes at the measured p95 still
     * reaches its slot. A result earlier than [readyNs] means the frame is late
     * and should be shown immediately.
     */
    fun videoTargetNanos(
        ptsUs: Long,
        readyNs: Long,
        arrivedNs: Long = Long.MIN_VALUE,
    ): Long = synchronized(lock) {
        if (lastVideoPtsUs != Long.MIN_VALUE && ptsUs < lastVideoPtsUs - BACKWARD_LIMIT_US) {
            // Encoder restart: the timeline jumped back.
            reset()
        }
        lastVideoPtsUs = ptsUs
        val hasArrival = arrivedNs != Long.MIN_VALUE && arrivedNs in 1 until readyNs
        val arrival = if (hasArrival) arrivedNs else readyNs
        val decodeAllowance = if (hasArrival) DECODE_ALLOWANCE_NS else 0L
        val transit = arrival - ptsUs * 1_000L
        video.observe(transit, arrival)
        val baseline = video.value ?: transit
        val lateBy = (transit - baseline).coerceAtLeast(0L)
        excess.add(lateBy)
        val p90 = excess.percentile(EXCESS_PERCENTILE)
        val lead = leadNanos()
        val required = maxOf(minDelayNs, p90 + lead + MARGIN_NS + decodeAllowance)
        lastP90ExcessNs = p90
        lastRequiredDelayNs = required
        val needed = lateBy + lead + MARGIN_NS + decodeAllowance
        val applied = controller.onFrame(needed, required, arrival)
        lastReasonCode = when (controller.reason) {
            "grow" -> "spike"
            else -> controller.reason
        }
        if (applied >= maxDelayNs && needed > maxDelayNs) {
            lastReasonCode = "clamp_max"
        }
        appliedDelayNs = applied
        // If audio has stopped, do not keep the video delayed for the rest of
        // the session: release the anchor slowly, one sample per timeout.
        if (lastAvSampleNs != 0L && arrival - lastAvSampleNs > AV_SAMPLE_TIMEOUT_NS) {
            avAnchor.onSample(0.0)
            lastAvSampleNs = arrival
        }
        // The anchor only delays video: audio keeps the shared offset so the
        // correction shifts video towards the already-late audio, not both.
        val offset = baseline + applied
        appliedOffsetNs = offset
        val avCorrectionNs = (avAnchor.correctionMs * 1_000_000.0).toLong()
        ptsUs * 1_000L + offset + avCorrectionNs
    }

    /**
     * Resets only the audio arrival baseline and jitter window without disturbing
     * video playout. Used after audio pauses, route switches, or PTS jumps so
     * live audio resumes immediately instead of waiting for the 10 s baseline
     * window to expire.
     */
    fun resetAudioTimeline() = synchronized(lock) {
        audio.reset()
        audioExcess.clear()
    }

    /**
     * Playout time for an audio packet received at [receivedNs].
     *
     * [frameDurationUs] is the packet's own duration, which the host varies by
     * mode: 20 ms in desk mode, 10 ms in game mode.
     */
    fun audioTargetNanos(
        ptsUs: Long,
        receivedNs: Long,
        frameDurationUs: Long = 20_000L,
    ): Long = synchronized(lock) {
        val transit = receivedNs - ptsUs * 1_000L
        val priorBaseline = audio.value
        if (priorBaseline != null && kotlin.math.abs(transit - priorBaseline) > AUDIO_DISCONTINUITY_NS) {
            // Audio paused, switched routes, or re-anchored on the host: drop
            // the stale 10 s baseline immediately so audio never goes silent.
            audio.reset()
            audioExcess.clear()
        }
        audio.observe(transit, receivedNs)
        val audioBaseline = audio.value ?: transit
        // Measured in both modes, so the target is already right when the mode
        // switches rather than starting from nothing.
        audioFrameDurationUs = frameDurationUs.coerceIn(1L, 100_000L)
        audioExcess.add((transit - audioBaseline).coerceAtLeast(0L))
        if (mode == SessionModeFfi.GAME) {
            // Game mode favours video: audio plays as soon as its own jitter
            // target allows, and is never allowed to delay the picture.
            return@synchronized ptsUs * 1_000L + audioBaseline +
                audioTargetMs * 1_000_000L
        }
        val videoBaseline = video.value
        val videoOffset = appliedOffsetNs
        if (videoBaseline != null && videoOffset != null &&
            kotlin.math.abs(audioBaseline - videoBaseline) < TIMELINE_MATCH_NS
        ) {
            // Same timeline: play audio against the video mapping for A/V sync,
            // but never schedule a packet in the past when host loopback audio
            // arrives behind video PTS (e.g. WASAPI -31 ms while video jb is
            // 22-28 ms) or during 2.4 GHz Wi-Fi jitter bursts. Flooring at
            // audioBaseline + clamp(MIN_AUDIO_PLAYOUT_NS + audioJitterP95, 15..60 ms)
            // preserves exact lip sync on calm links while keeping AudioPlayer
            // pacing intact under loopback lag and Wi-Fi jitter.
            val synced = ptsUs * 1_000L + videoOffset
            val jitterP95Ns = audioExcess.percentile(AudioTargetRule.JITTER_PERCENTILE)
            val floorDelayNs = (MIN_AUDIO_PLAYOUT_NS + jitterP95Ns).coerceAtMost(MAX_AUDIO_FLOOR_NS)
            val floor = ptsUs * 1_000L + audioBaseline + floorDelayNs
            return@synchronized maxOf(synced, floor)
        }
        ptsUs * 1_000L + audioBaseline + appliedDelayNs
    }

    /** The audio playout target for the current mode, for telemetry. */
    val audioTargetMs: Long
        get() = synchronized(lock) {
            AudioTargetRule.targetMs(
                mode = mode,
                deskMs = defaultDelayNs / 1_000_000L,
                frameDurationUs = audioFrameDurationUs,
                // The estimator works in nanoseconds; the rule takes microseconds.
                jitterP95Us = audioExcess.percentile(AudioTargetRule.JITTER_PERCENTILE) / 1_000L,
            )
        }

    /** The measured audio arrival jitter p95, for telemetry. */
    val audioJitterP95Ms: Long
        get() = synchronized(lock) {
            audioExcess.percentile(AudioTargetRule.JITTER_PERCENTILE) / 1_000_000L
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
        audioExcess.clear()
        excess.clear()
        controller.reset(defaultDelayNs)
        avAnchor.reset()
        lastAvSampleNs = 0L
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
        /** About two seconds of 10 ms audio packets. */
        const val AUDIO_EXCESS_WINDOW = 200
        const val EXCESS_BUCKET_NS = 1_000_000L
        /** High percentile of recent transit variation (85th: tails grow the floor). */
        const val EXCESS_PERCENTILE = 0.85
        const val MARGIN_NS = 2_000_000L
        const val MIN_LEAD_NS = 4_000_000L
        /**
         * Measured MediaCodec decode p50/p95 on the Honor TFY-LX1 (with max VPU
         * operating rate) is 9.8/11.8 ms. The hold is anchored at arrival, so
         * this covers decoding before the display slot without folding decoder
         * variation into network jitter.
         */
        const val DECODE_ALLOWANCE_NS = 12_000_000L
        /** Minimum playout cushion above the fastest audio arrival path. */
        const val MIN_AUDIO_PLAYOUT_NS = 15_000_000L
        /** Upper bound on the adaptive Desk-mode audio jitter floor. */
        const val MAX_AUDIO_FLOOR_NS = 60_000_000L
        /** Release the A/V anchor when no audio sample arrived for this long. */
        const val AV_SAMPLE_TIMEOUT_NS = 1_200_000_000L
        /** Transit jump that marks an audio pause/re-anchor rather than Wi-Fi jitter. */
        const val AUDIO_DISCONTINUITY_NS = 1_500_000_000L
    }
}
