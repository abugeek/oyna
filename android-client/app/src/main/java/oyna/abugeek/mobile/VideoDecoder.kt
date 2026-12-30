package oyna.abugeek.mobile

import android.graphics.SurfaceTexture
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Surface
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.channels.ReceiveChannel
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import uniffi.oyna_viewer_ffi.SessionModeFfi
import uniffi.oyna_viewer_ffi.decodeWarmUpFps

/**
 * H.264/HEVC Annex-B or AV1 low-overhead OBU -> MediaCodec -> Surface decoder.
 *
 * Input and output run on separate threads. Draining output only after each
 * input (the old loop) held a decoded frame until the *next* frame arrived,
 * which turned network jitter into extra display jitter. The output thread
 * releases each frame as soon as it is decoded, scheduled by [PlaybackClock].
 *
 * Losing an inter-frame corrupts every frame until the next IDR, so a frame
 * that cannot be queued is never skipped silently: the decoder discards input
 * up to the next keyframe and asks the host for one via [onKeyframeNeeded].
 */
class VideoDecoder(
    private val clock: PlaybackClock,
    private val startup: FirstFrameTrace? = null,
    private val telemetry: StreamTelemetry? = null,
    private val onKeyframeNeeded: () -> Unit = {},
    /** Called once when this device cannot instantiate the negotiated decoder. */
    private val onDecoderUnsupported: () -> Unit = {},
    /** The first picture has been released to the surface. */
    private val onFirstFrame: () -> Unit = {},
    /** The SurfaceView actually presented a picture. TextureView reports its own latch. */
    private val onFirstRender: () -> Unit = {},
    /** The pictures are wide or tall from here on: a phone on the other side was turned. */
    private val onShape: (wide: Boolean) -> Unit = {},
    /**
     * Called once, about a second into a session, with the rate this decoder
     * actually sustained (plan 08 M6).
     *
     * A decoder's advertised frame rate is a capability range, not a
     * measurement. The caller records this so the policy never asks for frames
     * the decoder cannot keep up with.
     */
    private val onWarmUp: ((codec: VideoCodec, width: Int, height: Int, fps: Int) -> Unit)? = null,
    private val source: String? = null,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var formats: Job? = null
    private var job: Job? = null

    @Volatile
    private var codec: MediaCodec? = null
    private var outputThread: Thread? = null
    // The cold drain starts before in-band CSD arrives. Only the matching
    // decoder that actually produced a frame can publish a future hint.
    @Volatile private var openingHeaders: Pair<DecoderFormat, Headers>? = null
    private var renderThread: HandlerThread? = null

    @Volatile
    private var decoded = 0L

    /** The warm-up's first frame, in nanoseconds, or `0` before it starts. */
    @Volatile
    private var warmUpStartNs = 0L

    /** Frames decoded since the warm-up started. */
    @Volatile
    private var warmUpFrames = 0

    /** Whether the warm-up has already been reported for this session. */
    @Volatile
    private var warmUpDone = false

    /** What the warm-up is measuring, so the report names the right decoder. */
    @Volatile
    private var warmUpCodec: VideoCodec? = null

    @Volatile
    private var warmUpWidth = 0

    @Volatile
    private var warmUpHeight = 0

    @Volatile
    private var warmUpTargetFps = 0

    /** Highest decoder queue depth observed during warm-up (to distinguish real saturation from idle desktop). */
    @Volatile
    private var warmUpMaxQueue = 0

    /**
     * Frames handed to MediaCodec but not yet returned for display. This is
     * the receiver-side decoder backlog reported to the host ABR; the input
     * channel can add a few more frames before they reach the codec.
     */
    private val inFlight = AtomicInteger()

    private val arrivalLock = Any()
    private val arrivalPtsUs = LongArray(ARRIVAL_RING_SIZE) { Long.MIN_VALUE }
    private val arrivalTimeNs = LongArray(ARRIVAL_RING_SIZE)
    private var arrivalCursor = 0

    private fun recordArrival(ptsUs: Long, arrivedNs: Long) {
        synchronized(arrivalLock) {
            arrivalPtsUs[arrivalCursor] = ptsUs
            arrivalTimeNs[arrivalCursor] = arrivedNs
            arrivalCursor = (arrivalCursor + 1) % ARRIVAL_RING_SIZE
        }
    }

    private fun takeArrivalNs(ptsUs: Long): Long = synchronized(arrivalLock) {
        for (i in 0 until ARRIVAL_RING_SIZE) {
            if (arrivalPtsUs[i] == ptsUs) {
                arrivalPtsUs[i] = Long.MIN_VALUE
                return@synchronized arrivalTimeNs[i]
            }
        }
        Long.MIN_VALUE
    }

    val queueDepth: Int
        get() = maxOf(0, inFlight.get())

    /**
     * When true (or in [SessionModeFfi.GAME]), hand each decoded frame straight
     * to SurfaceFlinger with zero artificial jitter-buffer hold.
     */
    @Volatile
    var immediateRelease: Boolean = false

    /** Report renders from MediaCodec (SurfaceView); TextureView reports its own latches. */
    var reportRenders = false

    /** Snaps release times to vsync when the output is a SurfaceView. */
    var vsync: VsyncAligner? = null

    // Layout and the ACK can finish in either order. Observe the validated
    // format off Main so a traversal cannot delay configuration by a vsync.
    @Synchronized
    internal fun start(
        awaitSurface: suspend () -> Surface,
        sizes: StateFlow<StreamClient.VideoSize?>,
        frames: ReceiveChannel<StreamClient.Frame>,
        opening: OpeningDecoder<MediaCodec>? = null,
    ) {
        stop()
        formats = scope.launch {
            var initial = opening
            sizes.filterNotNull().collect { size ->
                synchronized(this@VideoDecoder) {
                    // Serialize with stop, including a pause between emission
                    // and dispatch. Only the first format owns the handoff.
                    if (!isActive) return@collect
                    telemetry?.configure(size.transport, size.fps)
                    clock.setFrameRate(size.fps)
                    startInput(awaitSurface, size.width, size.height, size.fps, size.codec, frames, initial)
                    initial = null
                }
            }
        }.also { observer -> observer.invokeOnCompletion { opening?.cancel() } }
    }

    private fun startInput(
        awaitSurface: suspend () -> Surface,
        width: Int,
        height: Int,
        fps: Int,
        codec: VideoCodec,
        frames: ReceiveChannel<StreamClient.Frame>,
        opening: OpeningDecoder<MediaCodec>?,
    ) {
        val requestedNs = System.nanoTime()
        if (job != null) stopInput()
        // A new session is a new warm-up: the decoder may be a different one,
        // and the phone may be warmer than it was.
        warmUpStartNs = 0L
        warmUpFrames = 0
        warmUpDone = false
        warmUpCodec = codec
        warmUpWidth = width
        warmUpHeight = height
        warmUpTargetFps = fps
        warmUpMaxQueue = 0
        val inputDispatcher = Executors.newSingleThreadExecutor { runnable ->
            Thread(
                {
                    android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY)
                    runnable.run()
                },
                "oyna-decode-in",
            ).apply { isDaemon = true }
        }.asCoroutineDispatcher()
        job = scope.launch(inputDispatcher) {
            // The ACK supplies geometry. Codec-specific data must come from
            // the current keyframe or match a previous successful decode.
            val formatKey = source?.let { DecoderFormat(it, codec, width, height, fps) }
            val previous = lastHeaders?.takeIf { it.first == formatKey }?.second
            var prepared: MediaCodec? = null
            var active: MediaCodec? = null
            try {
                prepared = opening?.take(codec, width, height)
                val adopted = prepared != null
                if (prepared == null) prepared = try {
                    createDecoder(codec, width, height)
                } catch (error: Exception) {
                    Log.w(TAG, "decoder pre-open failed, retrying at keyframe", error)
                    null
                }
                val createdNs = System.nanoTime()
                var firstInput = startup?.pending == true
                val timing = if (firstInput) SetupTiming() else null
                var surfaceNs = 0L
                var waitNs = 0L
                var readyNs = 0L
                var configureNs = 0L
                var surface: Surface? = null
                suspend fun display(): Surface {
                    surface?.let { return it }
                    val before = System.nanoTime()
                    val view = awaitSurface()
                    surfaceNs = System.nanoTime()
                    waitNs = surfaceNs - before
                    surface = view
                    return view
                }
                suspend fun configureHeaders(headers: Headers?, stage: Boolean = false): MediaCodec? {
                    val output = if (stage) null else display()
                    if (!isActive) return null
                    val candidate = prepared
                    prepared = null
                    val before = System.nanoTime()
                    val priorWait = waitNs
                    val configured = configure(output, width, height, fps, codec, headers, candidate,
                        timing, this) { display() }
                    readyNs = System.nanoTime()
                    configureNs += readyNs - before - (waitNs - priorWait)
                    return configured
                }
                // The first negotiated AVC component can start while Android
                // lays out the SurfaceView. No input goes to the temporary
                // surface. A rejected switch leaves the entire IDR available.
                val stage = adopted && reportRenders && formatKey != null && codec == VideoCodec.H264 &&
                    firstInput && startup?.surfaceUs() == 0L
                var warmed = if (stage) configureHeaders(previous, stage = true) else null
                display()
                if (!isActive) return@launch
                val early = reportRenders && formatKey != null && codec != VideoCodec.AV1 &&
                    startup?.waitingForVideo() == true
                if (warmed == null && (previous != null || early)) warmed = configureHeaders(previous)
                var primed = false
                var configureFailures = 0
                var waitingForKeyframe = false
                while (isActive) {
                    val frame = frames.receiveCatching().getOrNull() ?: break
                    if (active == null) {
                        if (!frame.keyframe) {
                            telemetry?.onDrop(StreamTelemetry.Drop.WAIT_KEYFRAME)
                            continue
                        }
                        val headers = headersFor(codec, frame)
                        if (warmed != null && headers != null && headers.matches(previous)) {
                            active = warmed
                            primed = true
                        } else if (warmed != null && previous == null && headers != null &&
                            queueConfig(warmed, headers)
                        ) {
                            active = warmed
                            if (formatKey != null && headers.cacheable) synchronized(this@VideoDecoder) {
                                if (this@VideoDecoder.codec === warmed) openingHeaders = formatKey to headers
                            }
                            Log.i(TAG, "cold decoder accepted in-band configuration")
                        } else {
                            // A rejected config buffer must not cost a new IDR.
                            if (warmed != null) releaseCodec(warmed)
                            if (headers != null && isActive) {
                                active = configureHeaders(headers)
                                primed = false
                            }
                        }
                        warmed = null
                        if (!isActive) break
                        if (active == null) {
                            telemetry?.onDrop(StreamTelemetry.Drop.WAIT_KEYFRAME)
                            configureFailures += 1
                            // Retry once in case the first keyframe was incomplete,
                            // then stop the retry loop. Re-requesting keyframes
                            // forever leaves the viewer on a black screen and can
                            // hide the real problem (an unsupported size/profile).
                            if (configureFailures >= 2) {
                                Log.w(TAG, "decoder cannot configure ${codec.label} ${width}x$height")
                                onDecoderUnsupported()
                                break
                            }
                            onKeyframeNeeded()
                            continue
                        }
                        configureFailures = 0
                        waitingForKeyframe = false
                    }
                    if (waitingForKeyframe) {
                        if (!frame.keyframe) {
                            telemetry?.onDrop(StreamTelemetry.Drop.WAIT_KEYFRAME)
                            continue
                        }
                        waitingForKeyframe = false
                    }
                    try {
                        if (!feed(active, frame)) {
                            waitingForKeyframe = true
                            onKeyframeNeeded()
                        } else if (firstInput) {
                            firstInput = false
                            val feedNs = System.nanoTime()
                            if (timing != null) {
                                val otherNs = configureNs - timing.configureNs - timing.startNs
                                Log.i(TAG, "oyna_mediacodec configure_us=${timing.configureNs / 1000} " +
                                    "start_us=${timing.startNs / 1000} other_us=${otherNs / 1000} staged=${timing.staged}")
                            }
                            startup?.activityTimings()?.let { Log.i(TAG, it) }
                            val acquiredNs = if (stage) createdNs else surfaceNs
                            startup?.codecTimings(requestedNs, acquiredNs, readyNs, stage)?.let { Log.i(TAG, it) }
                            Log.i(TAG, "oyna_codec_open surface_us=${startup?.surfaceUs() ?: 0} " +
                                "configure_us=${configureNs / 1000} adopted=$adopted primed=$primed")
                            Log.i(TAG, "oyna_decoder create_us=${(createdNs - requestedNs) / 1000} " +
                                "surface_wait_us=${waitNs / 1000} " +
                                "arrival_to_feed_us=${(feedNs - frame.arrivedNs) / 1000}")
                        }
                    } catch (error: IllegalStateException) {
                        if (!isActive) break
                        Log.w(TAG, "decoder failure", error)
                        releaseCodec(active)
                        active = null
                        onKeyframeNeeded()
                    }
                }
            } finally {
                prepared?.let { runCatching { it.release() } }
            }
        }.also { worker ->
            worker.invokeOnCompletion {
                opening?.cancel()
                inputDispatcher.close()
            }
        }
    }

    @Synchronized
    fun stop() {
        formats?.cancel()
        formats = null
        stopInput()
    }

    private fun stopInput() {
        job?.cancel()
        job = null
        inFlight.set(0)
        synchronized(arrivalLock) {
            arrivalPtsUs.fill(Long.MIN_VALUE)
            arrivalCursor = 0
        }
        releaseCodec()
    }

    private data class DecoderFormat(
        val source: String,
        val codec: VideoCodec,
        val width: Int,
        val height: Int,
        val fps: Int,
    )

    internal class Headers(val first: ByteArray?, val second: ByteArray? = null) {
        // Never retain a video frame. Limit the process-wide hint to 4 KiB.
        val cacheable get() = first != null && first.size <= 4096 && (second?.size ?: 0) <= 4096 - first.size
        fun matches(other: Headers?) = other != null &&
            first.contentEquals(other.first) && second.contentEquals(other.second)

        fun writeConfig(buffer: ByteBuffer): Boolean {
            val prefix = first ?: return false
            if (prefix.size > buffer.remaining() || (second?.size ?: 0) > buffer.remaining() - prefix.size) {
                return false
            }
            buffer.put(prefix)
            second?.let { buffer.put(it) }
            return true
        }
    }

    private fun headersFor(codec: VideoCodec, frame: StreamClient.Frame): Headers? {
        return when (codec) {
            VideoCodec.AV1 -> if (Av1.hasSequenceHeader(frame.data, frame.offset, frame.length)) {
                Headers(null)
            } else null
            VideoCodec.HEVC -> {
                val vps = findParameterSet(frame, 32, true) ?: return null
                val sps = findParameterSet(frame, 33, true) ?: return null
                val pps = findParameterSet(frame, 34, true) ?: return null
                Headers(concatenate(vps, sps, pps))
            }
            VideoCodec.H264 -> Headers(
                findParameterSet(frame, 7, false) ?: return null,
                findParameterSet(frame, 8, false) ?: return null,
            )
        }
    }

    private class SetupTiming(var configureNs: Long = 0, var startNs: Long = 0, var staged: Boolean = false)

    private suspend fun configure(
        surface: Surface?,
        width: Int,
        height: Int,
        fps: Int,
        videoCodec: VideoCodec,
        headers: Headers?,
        prepared: MediaCodec?,
        timing: SetupTiming?,
        owner: CoroutineScope,
        display: suspend () -> Surface,
    ): MediaCodec? {
        var stagingTexture: SurfaceTexture? = null
        var stagingSurface: Surface? = null
        var candidate = prepared
        var listener: HandlerThread? = null
        val mime = videoCodec.mime
        return try {
            val output = surface ?: Surface(SurfaceTexture(false).also { stagingTexture = it })
                .also { stagingSurface = it }
            val format = MediaFormat.createVideoFormat(mime, width, height)
            headers?.first?.let { format.setByteBuffer("csd-0", ByteBuffer.wrap(it)) }
            headers?.second?.let { format.setByteBuffer("csd-1", ByteBuffer.wrap(it)) }
            format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 * 1024 * 1024)
            format.setInteger(MediaFormat.KEY_PRIORITY, 0)
            // Request maximum VPU clock (Short.MAX_VALUE) so Qualcomm/Exynos/MediaTek
            // DVFS governors do not underclock the hardware decoder down to 1/fps per
            // frame; fall back to nominal fps if a strict OEM rejects the high rate.
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
            // Decoders that support it emit each frame as soon as it is
            // decoded instead of holding a reorder window; others ignore it.
            format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            val decoder = prepared ?: createDecoder(videoCodec, width, height)
            candidate = decoder
            applyVendorLowLatency(decoder.name, format)
            // Let the render looper start while the vendor configures its buffers.
            val displayHandler = vsync?.renderHandler
            if (reportRenders && displayHandler == null) {
                listener = HandlerThread(
                    "oyna-render",
                    android.os.Process.THREAD_PRIORITY_DISPLAY,
                ).also { it.start() }
            }
            val configuring = System.nanoTime()
            try {
                decoder.configure(format, output, null, 0)
            } catch (error: RuntimeException) {
                Log.w(TAG, "max operating rate rejected by ${decoder.name}; retrying at ${fps}fps", error)
                format.setInteger(MediaFormat.KEY_OPERATING_RATE, fps)
                decoder.configure(format, output, null, 0)
            } finally {
                timing?.configureNs += System.nanoTime() - configuring
            }
            if (reportRenders) {
                var firstRender = true
                decoder.setOnFrameRenderedListener(
                    { source, ptsUs, nanoTime ->
                        if (codec === source) {
                            telemetry?.onPresented(nanoTime, ptsUs)
                            if (firstRender) {
                                firstRender = false
                                traceStartup("Oyna.firstRenderCallback") { onFirstRender() }
                            }
                            if (startup?.pending == true) {
                                startup.presented(nanoTime, texture = false)?.let {
                                    Log.i(TAG, "firstRender pts=$ptsUs")
                                    Log.i(TAG, it)
                                }
                            }
                        }
                    },
                    displayHandler ?: Handler(checkNotNull(listener).looper),
                )
            }
            val starting = System.nanoTime()
            try {
                decoder.start()
            } finally {
                timing?.startNs += System.nanoTime() - starting
            }
            if (surface == null) {
                if (!owner.isActive) return null
                val view = display()
                if (!owner.isActive) return null
                decoder.setOutputSurface(view)
                timing?.staged = true
            }
            synchronized(this) {
                // stop() can run while the vendor is inside configure/start.
                if (!owner.isActive) return null
                codec = decoder
                renderThread = listener
                candidate = null
                listener = null
                decoded = 0
                openingHeaders = if (source != null && headers?.cacheable == true) {
                    DecoderFormat(source, videoCodec, width, height, fps) to headers
                } else null
                // Start the output worker while the host is still capturing.
                // An in-band keyframe can now follow its CSD without starting
                // another thread between the two input buffer submissions.
                startOutput(decoder)
            }
            Log.i(TAG, "decoder configured ${videoCodec.label} ${width}x$height@$fps")
            decoder
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (surface == null) Log.w(TAG, "early surface setup rejected, retrying on display", error)
            else Log.e(TAG, "decoder configure failed", error)
            null
        } finally {
            listener?.quitSafely()
            candidate?.let { runCatching { it.release() } }
            stagingSurface?.release()
            stagingTexture?.release()
        }
    }

    /**
     * Many hardware decoders size their output delay from the H.264 level's
     * DPB (about six 720p frames, ~100 ms at 60 fps) unless told the stream
     * has no reordering. The host never emits B-frames, so decode order is
     * display order and each frame can be output as soon as it is decoded.
     * Vendors expose that through private keys; unknown keys are ignored.
     */
    private fun applyVendorLowLatency(name: String, format: MediaFormat) {
        val keys = when {
            name.startsWith("OMX.qcom.") || name.startsWith("c2.qti.") -> listOf(
                "vendor.qti-ext-dec-picture-order.enable" to 1,
                "vendor.qti-ext-dec-low-latency.enable" to 1,
            )
            name.startsWith("OMX.hisi.") || name.startsWith("c2.hisi.") -> listOf(
                "vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req" to 1,
                "vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-rdy" to -1,
            )
            name.startsWith("OMX.Exynos.") || name.startsWith("c2.exynos.") -> listOf(
                "vendor.rtc-ext-dec-low-latency.enable" to 1,
            )
            name.startsWith("OMX.amlogic.") || name.startsWith("c2.amlogic.") -> listOf(
                "vendor.low-latency.enable" to 1,
            )
            else -> emptyList()
        }
        for ((key, value) in keys) {
            format.setInteger(key, value)
        }
        Log.i(TAG, "decoder $name low-latency keys=${keys.joinToString { it.first }}")
    }

    private fun concatenate(vararg arrays: ByteArray): ByteArray {
        val output = ByteArray(arrays.sumOf { it.size })
        var offset = 0
        for (array in arrays) {
            array.copyInto(output, offset)
            offset += array.size
        }
        return output
    }

    // MediaCodec accepts one Annex B config buffer for AVC (SPS + PPS)
    // and HEVC (VPS + SPS + PPS). Never submit this after a format with CSD.
    private fun queueConfig(decoder: MediaCodec, headers: Headers): Boolean {
        return try {
            val index = decoder.dequeueInputBuffer(5_000)
            if (index < 0) return false
            val buffer = decoder.getInputBuffer(index) ?: return false
            buffer.clear()
            if (!headers.writeConfig(buffer)) return false
            decoder.queueInputBuffer(index, 0, buffer.position(), 0L, MediaCodec.BUFFER_FLAG_CODEC_CONFIG)
            true
        } catch (error: RuntimeException) {
            Log.w(TAG, "decoder rejected in-band configuration", error)
            false
        }
    }

    /** Returns false when the frame could not be queued and decode must resync. */
    private fun feed(decoder: MediaCodec, frame: StreamClient.Frame): Boolean {
        val index = decoder.dequeueInputBuffer(INPUT_TIMEOUT_US)
        if (index < 0) {
            Log.w(TAG, "decoder input stalled for ${INPUT_TIMEOUT_US / 1000} ms; resyncing at next keyframe")
            telemetry?.onDrop(StreamTelemetry.Drop.INPUT_BUFFER)
            return false
        }
        val buffer = decoder.getInputBuffer(index) ?: return false
        buffer.clear()
        if (buffer.capacity() < frame.length) {
            Log.w(TAG, "access unit too large: ${frame.length} > ${buffer.capacity()}")
            decoder.queueInputBuffer(index, 0, 0, frame.ptsUs, 0)
            return false
        }
        buffer.put(frame.data, frame.offset, frame.length)
        recordArrival(frame.ptsUs, frame.arrivedNs)
        vsync?.onVideoInput()
        decoder.queueInputBuffer(index, 0, frame.length, frame.ptsUs, 0)
        inFlight.incrementAndGet()
        telemetry?.onFed(frame.ptsUs)
        return true
    }

    private fun startOutput(decoder: MediaCodec) {
        val thread = Thread({
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY)
            drainLoop(decoder)
        }, "oyna-decode-out").apply {
            isDaemon = true
        }
        outputThread = thread
        thread.start()
    }

    private fun drainLoop(decoder: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        var awaitingPicture = true
        var firstReleaseNs = 0L
        try {
            while (codec === decoder) {
                when (val index = decoder.dequeueOutputBuffer(info, OUTPUT_TIMEOUT_US)) {
                    in 0..Int.MAX_VALUE -> {
                        val readyNs = System.nanoTime()
                        val arrivedNs = takeArrivalNs(info.presentationTimeUs)
                        val targetNs = clock.videoTargetNanos(info.presentationTimeUs, readyNs, arrivedNs)
                        val pending = inFlight.updateAndGet { if (it > 0) it - 1 else 0 }
                        val lateNs = readyNs - targetNs
                        val aligner = vsync
                        val openingSlot = if (!awaitingPicture && !immediateRelease && reportRenders &&
                            clock.mode != SessionModeFfi.GAME && startup?.pending == true
                        ) aligner?.startupTarget(firstReleaseNs, readyNs, decoded == 1L) else null
                        val stale = !awaitingPicture && pending >= CATCH_UP_DROP_QUEUE && lateNs > CATCH_UP_DROP_LATE_NS
                        if (stale) {
                            // A standing backlog (e.g. startup configure burst or Wi-Fi hiccup)
                            // must drain at full hardware speed instead of staying trapped
                            // behind VsyncAligner's 1-frame-per-vsync throttle. Skip presenting
                            // stale intermediate frames; MediaCodec already decoded them so
                            // reference frames stay intact.
                            decoder.releaseOutputBuffer(index, false)
                            vsync?.reset()
                            telemetry?.onDrop(StreamTelemetry.Drop.STALE)
                        } else if (awaitingPicture || immediateRelease || clock.mode == SessionModeFfi.GAME) {
                            // Seed the normal clock above, but never make a blank
                            // surface wait out the initial jitter-buffer target.
                            if (awaitingPicture) {
                                startup?.ready(readyNs)
                                firstReleaseNs = readyNs
                                traceStartup("Oyna.firstRelease") {
                                    if (reportRenders) decoder.releaseOutputBuffer(index, readyNs)
                                    else decoder.releaseOutputBuffer(index, true)
                                }
                            } else {
                                decoder.releaseOutputBuffer(index, true)
                            }
                            vsync?.reset()
                            telemetry?.onReleased(info.presentationTimeUs, readyNs, readyNs)
                        } else if (openingSlot == null && lateNs > CATCH_UP_ASAP_LATE_NS) {
                            // Frame is materially past its display target: present ASAP without
                            // advancing a future vsync slot so SurfaceFlinger shows the newest
                            // frame on the very next refresh and drains any remaining queue.
                            decoder.releaseOutputBuffer(index, true)
                            vsync?.reset()
                            telemetry?.onReleased(info.presentationTimeUs, targetNs, readyNs)
                        } else {
                            val target = openingSlot ?: targetNs
                            val aligned = aligner?.align(target, readyNs) ?: maxOf(target, readyNs)
                            // The steady-state aligner releases ahead of vsync.
                            // Do not subtract that lead from the first picture's slot.
                            val releaseNs = protectOpeningSlot(aligned, openingSlot)
                            if (openingSlot != null && decoded == 1L) {
                                traceStartup("Oyna.nextRelease") { decoder.releaseOutputBuffer(index, releaseNs) }
                            } else {
                                decoder.releaseOutputBuffer(index, releaseNs)
                            }
                            telemetry?.onReleased(info.presentationTimeUs, target, readyNs)
                        }
                        decoded++
                        if (awaitingPicture) {
                            awaitingPicture = false
                            val cache = openingHeaders
                            if (cache != null && codec === decoder) lastHeaders = cache
                            onFirstFrame()
                            // Legacy rig marker for release. oyna_startup measures display.
                            Log.i(TAG, "firstFrame pts=${info.presentationTimeUs}")
                        }
                        if (decoded % 600L == 0L) {
                            Log.i(TAG, "decoded=$decoded pts=${info.presentationTimeUs} jitterBuffer=${clock.currentDelayMs}ms")
                        }
                        measureWarmUp(readyNs)
                    }
                    MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        val format = decoder.outputFormat
                        Log.i(
                            TAG,
                            "output format ${format.getInteger(MediaFormat.KEY_WIDTH)}x" +
                                format.getInteger(MediaFormat.KEY_HEIGHT),
                        )
                        onShape(format.getInteger(MediaFormat.KEY_WIDTH) > format.getInteger(MediaFormat.KEY_HEIGHT))
                    }
                    else -> Unit
                }
            }
        } catch (error: IllegalStateException) {
            // The codec was stopped or released by the input side.
            if (codec === decoder) {
                Log.w(TAG, "decoder output failed", error)
            }
        }
    }

    /**
     * Counts frames for the first second of a session, then reports the rate.
     *
     * The first frame starts the clock rather than the session: a decoder that
     * waited two seconds for a keyframe did not spend them decoding, and
     * counting them would report a rate a third of the truth.
     */
    private fun measureWarmUp(nowNs: Long) {
        if (warmUpDone) return
        if (warmUpStartNs == 0L) {
            warmUpStartNs = nowNs
            return
        }
        warmUpFrames += 1
        val depth = queueDepth
        if (depth > warmUpMaxQueue) {
            warmUpMaxQueue = depth
        }
        val elapsedMs = (nowNs - warmUpStartNs) / 1_000_000
        if (elapsedMs < WARM_UP_MS) return
        warmUpDone = true
        val codec = warmUpCodec ?: return
        val fps = decodeWarmUpFps(warmUpFrames.toUInt(), elapsedMs.toULong())?.toInt() ?: return
        // A static desktop or 30 fps video emits fewer frames than the stream
        // target while decoder queue stays at 0-1. Recording that arrival rate
        // as a hardware decoder ceiling falsely locked capable 60/90 fps phones
        // to 30 fps. Only persist a measurement when the decoder was actually
        // fed near target rate or built a real backlog (queue >= 4).
        if (fps < warmUpTargetFps - 2 && warmUpMaxQueue < WARM_UP_SATURATION_QUEUE) {
            Log.i(
                TAG,
                "warm-up skipped (source-limited): ${codec.label} ${warmUpWidth}x${warmUpHeight} " +
                    "saw $fps/$warmUpTargetFps fps maxQueue=$warmUpMaxQueue",
            )
            return
        }
        Log.i(TAG, "warm-up: ${codec.label} ${warmUpWidth}x${warmUpHeight} sustained $fps fps")
        onWarmUp?.invoke(codec, warmUpWidth, warmUpHeight, fps)
    }

    @Synchronized
    private fun releaseCodec(expected: MediaCodec? = null) {
        if (expected != null && codec !== expected) return
        val current = codec
        codec = null
        openingHeaders = null
        val output = outputThread
        outputThread = null
        if (current != null) {
            runCatching { current.stop() }.onFailure { Log.w(TAG, "decoder stop failed", it) }
            output?.join(OUTPUT_JOIN_MS)
            runCatching { current.release() }.onFailure { Log.w(TAG, "decoder release failed", it) }
        }
        renderThread?.quitSafely()
        renderThread = null
    }

    companion object {
        @Volatile private var lastHeaders: Pair<DecoderFormat, Headers>? = null

        internal fun prepareOpening(
            scope: CoroutineScope,
            source: String,
            request: StreamQuality,
        ): OpeningDecoder<MediaCodec>? {
            val hint = lastHeaders?.first?.takeIf { it.source == source }
            val codec = hint?.codec ?: request.codec
            if (codec != VideoCodec.H264 && codec != VideoCodec.HEVC) return null
            // Keep the capabilities used to select this exact component.
            // The ACK size check then needs no second codec lookup. Lazy
            // selection runs on the allocation worker, never on the UI.
            val selected by lazy {
                DecoderCapabilities.select(codec, request.width, request.height, hardwareOnly = true)
            }
            return OpeningDecoder(
                scope, codec, hint?.let { it.width to it.height },
                create = {
                    try {
                        if (hint != null) {
                            createDecoder(codec, hint.width, hint.height)
                        } else {
                            // The host can crop or scale the requested size. Open only
                            // a hardware component and leave it unconfigured until ACK.
                            selected?.let { MediaCodec.createByCodecName(it.name) }
                        }
                    } catch (error: Exception) {
                        Log.w(TAG, "early decoder unavailable", error)
                        null
                    }
                },
                release = { decoder -> runCatching { decoder.release() } },
                supportsSize = { _, width, height ->
                    runCatching { selected?.video?.isSizeSupported(width, height) == true }.getOrDefault(false)
                },
            )
        }

        private fun createDecoder(codec: VideoCodec, width: Int, height: Int): MediaCodec =
            runCatching {
                DecoderCapabilities.decoderName(codec, width, height, hardwareOnly = false)
                    ?.let { MediaCodec.createByCodecName(it) }
            }.getOrNull() ?: MediaCodec.createDecoderByType(codec.mime)

        private const val TAG = "Oyna"
        private const val ARRIVAL_RING_SIZE = 64
        /** Long enough to ride out a decoder hiccup, short enough to resync quickly. */
        private const val INPUT_TIMEOUT_US = 150_000L
        private const val OUTPUT_TIMEOUT_US = 20_000L
        private const val OUTPUT_JOIN_MS = 200L
        /** Skip rendering stale intermediate frames when both queue and lateness spike. */
        private const val CATCH_UP_DROP_QUEUE = 2
        private const val CATCH_UP_DROP_LATE_NS = 20_000_000L
        /** Only break VSync lock for real lateness (>4 ms), not sub-ms clock noise. */
        private const val CATCH_UP_ASAP_LATE_NS = 4_000_000L
        /** Queue depth during warm-up proving the decoder, not the source, limited FPS. */
        private const val WARM_UP_SATURATION_QUEUE = 4

        /**
         * How long the warm-up counts frames for.
         *
         * A second is long enough to average out a keyframe and short enough
         * that a person does not notice the measurement happening.
         */
        private const val WARM_UP_MS = 1_000L

        // UDP frames share their backing array with the wire header. Work
        // directly inside the access unit and copy only the small CSD NALs.
        internal fun findParameterSet(frame: StreamClient.Frame, wantedType: Int, hevc: Boolean): ByteArray? {
            val data = frame.data
            var index = frame.offset
            if (index !in 0..data.size || frame.length !in 0..(data.size - index)) return null
            val limit = index + frame.length
            while (index < limit - 3) {
                val headerOffset = when {
                    data[index] == 0.toByte() && data[index + 1] == 0.toByte() && data[index + 2] == 1.toByte() -> {
                        val header = index + 3
                        index += 3
                        header
                    }
                    data[index] == 0.toByte() && data[index + 1] == 0.toByte() &&
                        data[index + 2] == 0.toByte() && data[index + 3] == 1.toByte() -> {
                        val header = index + 4
                        index += 4
                        header
                    }
                    else -> {
                        index++
                        continue
                    }
                }
                if (headerOffset >= limit) {
                    break
                }
                val header = data[headerOffset].toInt() and 0xFF
                val nalType = if (hevc) (header and 0x7E) ushr 1 else header and 0x1F
                val next = findNextStart(data, headerOffset + 1, limit)
                var end = if (next < 0) limit else next
                while (end > headerOffset && data[end - 1] == 0.toByte()) {
                    end--
                }
                if (nalType == wantedType && end > headerOffset) {
                    val output = ByteArray(4 + (end - headerOffset))
                    output[3] = 1
                    data.copyInto(output, 4, headerOffset, end)
                    return output
                }
                index = end
            }
            return null
        }

        private fun findNextStart(data: ByteArray, from: Int, limit: Int): Int {
            for (index in from until limit - 3) {
                if (data[index] == 0.toByte() && data[index + 1] == 0.toByte()) {
                    if (data[index + 2] == 1.toByte() ||
                        (data[index + 2] == 0.toByte() && data[index + 3] == 1.toByte())
                    ) {
                        return index
                    }
                }
            }
            return -1
        }
    }
}
