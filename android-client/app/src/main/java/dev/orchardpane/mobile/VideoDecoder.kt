package dev.orchardpane.mobile

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Surface
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.channels.ReceiveChannel
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicInteger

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
    private val telemetry: StreamTelemetry? = null,
    private val onKeyframeNeeded: () -> Unit = {},
    /** Called once when this device cannot instantiate the negotiated decoder. */
    private val onDecoderUnsupported: () -> Unit = {},
    private val latencyWindow: LatencyWindow? = null,
) {
    private var scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var job: Job? = null

    @Volatile
    private var codec: MediaCodec? = null
    private var outputThread: Thread? = null
    private var renderThread: HandlerThread? = null

    data class ReleaseStamp(
        val readyNs: Long,
        val targetNs: Long,
        val releaseNs: Long,
    )

    private val feedTimes = java.util.concurrent.ConcurrentHashMap<Long, Long>()
    private val arrivalTimes = java.util.concurrent.ConcurrentHashMap<Long, Long>()
    private val releaseTimes = java.util.concurrent.ConcurrentHashMap<Long, ReleaseStamp>()

    @Volatile
    private var decoded = 0L

    /**
     * Frames handed to MediaCodec but not yet returned for display. This is
     * the receiver-side decoder backlog reported to the host ABR; the input
     * channel can add a few more frames before they reach the codec.
     */
    private val inFlight = AtomicInteger()

    val queueDepth: Int
        get() = maxOf(0, inFlight.get())

    /** Report renders from MediaCodec (SurfaceView); TextureView reports its own latches. */
    var reportRenders = false

    /** Snaps release times to vsync when the output is a SurfaceView. */
    var vsync: VsyncAligner? = null

    /** Presentation scheduling mode for Experiment 2(d). */
    var presentMode: Int = PRESENT_MODE_VSYNC_ALIGNED

    fun start(
        surface: Surface,
        width: Int,
        height: Int,
        fps: Int,
        codec: VideoCodec,
        frames: ReceiveChannel<StreamClient.Frame>,
    ) {
        stop()
        scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        job = scope.launch {
            var configured = false
            var configureFailures = 0
            var waitingForKeyframe = false
            while (isActive) {
                val frame = frames.receiveCatching().getOrNull() ?: break
                if (!configured) {
                    if (!frame.keyframe) {
                        telemetry?.onDrop(StreamTelemetry.Drop.WAIT_KEYFRAME)
                        continue
                    }
                    if (!configure(surface, width, height, fps, codec, frame.data)) {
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
                        continue
                    }
                    configured = true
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
                    if (!feed(frame)) {
                        waitingForKeyframe = true
                        onKeyframeNeeded()
                    }
                } catch (error: IllegalStateException) {
                    Log.w(TAG, "decoder failure", error)
                    releaseCodec()
                    configured = false
                    delay(100)
                    onKeyframeNeeded()
                }
            }
        }
    }

    fun stop() {
        job?.cancel()
        job = null
        scope.cancel()
        inFlight.set(0)
        releaseCodec()
    }

    private fun configure(
        surface: Surface,
        width: Int,
        height: Int,
        fps: Int,
        videoCodec: VideoCodec,
        keyframe: ByteArray,
    ): Boolean {
        val mime = videoCodec.mime
        return try {
            val format = MediaFormat.createVideoFormat(mime, width, height)
            val parsedDim = populateCodecSpecificData(format, videoCodec, keyframe) ?: return false
            val effectiveWidth = if (parsedDim.first > 0) parsedDim.first else width
            val effectiveHeight = if (parsedDim.second > 0) parsedDim.second else height

            format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 * 1024 * 1024)
            format.setInteger(MediaFormat.KEY_PRIORITY, 0)
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, fps)
            format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)

            val decoder = createAndConfigureDecoder(
                mime = mime,
                videoCodec = videoCodec,
                width = effectiveWidth,
                height = effectiveHeight,
                format = format,
                surface = surface,
            )
            if (reportRenders) {
                attachRenderListener(decoder)
            }
            decoder.start()
            codec = decoder
            decoded = 0
            startOutput(decoder)
            Log.i(TAG, "decoder configured ${videoCodec.label} ${width}x$height@$fps")
            true
        } catch (error: IOException) {
            Log.e(TAG, "decoder configure failed", error)
            releaseCodec()
            false
        } catch (error: RuntimeException) {
            Log.e(TAG, "decoder configure failed", error)
            releaseCodec()
            false
        }
    }

    private fun populateCodecSpecificData(
        format: MediaFormat,
        videoCodec: VideoCodec,
        keyframe: ByteArray,
    ): Pair<Int, Int>? {
        when (videoCodec) {
            VideoCodec.AV1 -> {
                if (Av1.sequenceHeader(keyframe) == null) {
                    Log.w(TAG, "AV1 keyframe missing sequence header")
                    return null
                }
                return Pair(0, 0)
            }
            VideoCodec.HEVC -> {
                val vps = findParameterSet(keyframe, 32, true)
                val sps = findParameterSet(keyframe, 33, true)
                val pps = findParameterSet(keyframe, 34, true)
                if (vps == null || sps == null || pps == null) {
                    Log.w(TAG, "HEVC keyframe missing parameter sets")
                    return null
                }
                format.setByteBuffer("csd-0", ByteBuffer.wrap(concatenate(vps, sps, pps)))
                return Pair(0, 0)
            }
            VideoCodec.H264 -> {
                val sps = findParameterSet(keyframe, 7, false) ?: return null
                val pps = findParameterSet(keyframe, 8, false) ?: return null
                format.setByteBuffer("csd-0", ByteBuffer.wrap(sps))
                format.setByteBuffer("csd-1", ByteBuffer.wrap(pps))
                val spsDim = H264SpsParser.parse(sps)
                if (spsDim != null && spsDim.width > 0 && spsDim.height > 0) {
                    Log.i(TAG, "parsed SPS dimensions: $spsDim")
                    format.setInteger(MediaFormat.KEY_WIDTH, spsDim.width)
                    format.setInteger(MediaFormat.KEY_HEIGHT, spsDim.height)
                    return Pair(spsDim.width, spsDim.height)
                }
                Log.w(TAG, "could not parse SPS dimensions")
                return Pair(0, 0)
            }
        }
    }

    private fun createAndConfigureDecoder(
        mime: String,
        videoCodec: VideoCodec,
        width: Int,
        height: Int,
        format: MediaFormat,
        surface: Surface,
    ): MediaCodec {
        var decoder = runCatching {
            DecoderCapabilities.decoderName(
                videoCodec,
                width,
                height,
                hardwareOnly = false,
            )?.let { MediaCodec.createByCodecName(it) }
        }.getOrNull() ?: MediaCodec.createDecoderByType(mime)
        applyVendorLowLatency(decoder.name, format)
        Log.i(TAG, "configuring ${decoder.name} with format: $format")
        try {
            decoder.configure(format, surface, null, 0)
        } catch (error: Exception) {
            Log.w(TAG, "${decoder.name} configure failed, attempting generic fallback", error)
            runCatching { decoder.release() }
            decoder = MediaCodec.createDecoderByType(mime)
            Log.i(TAG, "configuring generic fallback ${decoder.name} with format: $format")
            decoder.configure(format, surface, null, 0)
        }
        return decoder
    }

    private fun attachRenderListener(decoder: MediaCodec) {
        val thread = HandlerThread(
            "orchard-render",
            android.os.Process.THREAD_PRIORITY_DISPLAY,
        ).also { it.start() }
        renderThread = thread
        decoder.setOnFrameRenderedListener(
            { _, ptsUs, nanoTime ->
                val stamp = releaseTimes.remove(ptsUs)
                if (stamp != null && nanoTime > stamp.readyNs) {
                    val presentUs = ((nanoTime - stamp.readyNs) / 1000L).coerceAtLeast(0L)
                    latencyWindow?.record(LatencyStage.PRESENT, presentUs)
                    val breakdown = PresentBreakdown.calculate(
                        readyNs = stamp.readyNs,
                        targetNs = stamp.targetNs,
                        releaseNs = stamp.releaseNs,
                        renderedNs = nanoTime,
                    )
                    if (decoded % 60L == 0L) {
                        Log.i(
                            TAG,
                            "present breakdown: total=${presentUs}us " +
                                "sched_hold=${breakdown.scheduledHoldUs}us " +
                                "vsync_hold=${breakdown.vsyncHoldUs}us " +
                                "panel_render=${breakdown.panelRenderUs}us",
                        )
                    }
                }
                telemetry?.onPresented(nanoTime, ptsUs)
            },
            Handler(thread.looper),
        )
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

    /** Returns false when the frame could not be queued and decode must resync. */
    private fun feed(frame: StreamClient.Frame): Boolean {
        val decoder = codec ?: return false
        val index = decoder.dequeueInputBuffer(INPUT_TIMEOUT_US)
        if (index < 0) {
            Log.w(TAG, "decoder input stalled for ${INPUT_TIMEOUT_US / 1000} ms; resyncing at next keyframe")
            telemetry?.onDrop(StreamTelemetry.Drop.INPUT_BUFFER)
            return false
        }
        val buffer = decoder.getInputBuffer(index) ?: return false
        buffer.clear()
        if (buffer.capacity() < frame.data.size) {
            Log.w(TAG, "access unit too large: ${frame.data.size} > ${buffer.capacity()}")
            decoder.queueInputBuffer(index, 0, 0, frame.ptsUs, 0)
            return false
        }
        buffer.put(frame.data)
        val nowNs = System.nanoTime()
        decoder.queueInputBuffer(index, 0, frame.data.size, frame.ptsUs, 0)
        feedTimes[frame.ptsUs] = nowNs
        if (feedTimes.size > 120) {
            val oldest = feedTimes.keys().nextElement()
            feedTimes.remove(oldest)
        }
        arrivalTimes[frame.ptsUs] = frame.arrivedNs
        if (arrivalTimes.size > 120) {
            val oldest = arrivalTimes.keys().nextElement()
            arrivalTimes.remove(oldest)
        }
        inFlight.incrementAndGet()
        telemetry?.onFed(frame.ptsUs, nowNs)
        return true
    }

    private fun startOutput(decoder: MediaCodec) {
        val thread = Thread({ drainLoop(decoder) }, "orchard-decode-out").apply {
            priority = Thread.MAX_PRIORITY
            isDaemon = true
        }
        outputThread = thread
        thread.start()
    }

    private fun drainLoop(decoder: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        try {
            while (codec === decoder) {
                when (val index = decoder.dequeueOutputBuffer(info, OUTPUT_TIMEOUT_US)) {
                    in 0..Int.MAX_VALUE -> {
                        val readyNs = System.nanoTime()
                        val fedNs = feedTimes.remove(info.presentationTimeUs)
                        if (fedNs != null) {
                            val decodeUs = ((readyNs - fedNs) / 1000L).coerceAtLeast(0L)
                            latencyWindow?.record(LatencyStage.DECODE, decodeUs)
                        }
                        val targetNs = clock.videoTargetNanos(
                            info.presentationTimeUs,
                            readyNs,
                            arrivalTimes.remove(info.presentationTimeUs) ?: readyNs,
                        )
                        val releaseNs = when (presentMode) {
                            PRESENT_MODE_IMMEDIATE -> readyNs
                            PRESENT_MODE_TARGET_RAW -> maxOf(targetNs, readyNs)
                            else -> vsync?.align(maxOf(targetNs, readyNs)) ?: maxOf(targetNs, readyNs)
                        }
                        releaseTimes[info.presentationTimeUs] = ReleaseStamp(readyNs, targetNs, releaseNs)
                        if (releaseTimes.size > 120) {
                            val oldest = releaseTimes.keys().nextElement()
                            releaseTimes.remove(oldest)
                        }
                        if (presentMode == PRESENT_MODE_IMMEDIATE) {
                            decoder.releaseOutputBuffer(index, true)
                        } else {
                            decoder.releaseOutputBuffer(index, releaseNs)
                        }
                        inFlight.updateAndGet { if (it > 0) it - 1 else 0 }
                        telemetry?.onReleased(info.presentationTimeUs, targetNs, readyNs)
                        decoded++
                        if (decoded % 600L == 0L) {
                            Log.i(
                                TAG,
                                "decoded=$decoded pts=${info.presentationTimeUs} " +
                                    "jitterBuffer=${clock.currentDelayMs}ms",
                            )
                        }
                    }
                    MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        val format = decoder.outputFormat
                        Log.i(
                            TAG,
                            "output format ${format.getInteger(MediaFormat.KEY_WIDTH)}x" +
                                format.getInteger(MediaFormat.KEY_HEIGHT),
                        )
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

    @Synchronized
    private fun releaseCodec() {
        val current = codec
        val output = outputThread
        val render = renderThread
        outputThread = null
        renderThread = null
        feedTimes.clear()
        arrivalTimes.clear()
        releaseTimes.clear()
        CodecLifecycle.teardownMediaCodec(
            tag = TAG,
            label = "video decoder",
            codec = current,
            workers = listOf(output),
            joinTimeoutMs = OUTPUT_JOIN_MS,
            stopFeeding = {
                codec = null
            },
            releaseAuxiliary = {
                render?.quitSafely()
            },
        )
        // Allow vendor OMX/ACodec thread time to finish native window disconnect
        // so a subsequent configure() does not race with the outgoing surface teardown.
        if (current != null) {
            try {
                Thread.sleep(50)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }
    }

    private fun findParameterSet(data: ByteArray, wantedType: Int, hevc: Boolean): ByteArray? {
        var index = 0
        while (index + 4 < data.size) {
            val startCodeLen = startCodeLength(data, index)
            if (startCodeLen == 0) {
                index++
            } else {
                val headerOffset = index + startCodeLen
                index += startCodeLen
                if (headerOffset < data.size) {
                    val header = data[headerOffset].toInt() and 0xFF
                    val nalType = if (hevc) (header and 0x7E) ushr 1 else header and 0x1F
                    val next = findNextStart(data, headerOffset + 1)
                    var end = if (next < 0) data.size else next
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
            }
        }
        return null
    }

    private fun startCodeLength(data: ByteArray, index: Int): Int {
        if (data[index] == 0.toByte() && data[index + 1] == 0.toByte()) {
            if (data[index + 2] == 1.toByte()) return 3
            if (index + 3 < data.size && data[index + 2] == 0.toByte() && data[index + 3] == 1.toByte()) return 4
        }
        return 0
    }

    private fun findNextStart(data: ByteArray, from: Int): Int {
        for (index in from until data.size - 3) {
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

    companion object {
        const val PRESENT_MODE_VSYNC_ALIGNED = 0
        const val PRESENT_MODE_TARGET_RAW = 1
        const val PRESENT_MODE_IMMEDIATE = 2

        private const val TAG = "OrchardMobile"
        /** Long enough to ride out a decoder hiccup, short enough to resync quickly. */
        private const val INPUT_TIMEOUT_US = 150_000L
        private const val OUTPUT_TIMEOUT_US = 20_000L
        private const val OUTPUT_JOIN_MS = 200L
    }
}
