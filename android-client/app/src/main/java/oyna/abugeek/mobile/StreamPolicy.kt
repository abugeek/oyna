package oyna.abugeek.mobile

import android.content.Context
import android.hardware.display.DisplayManager
import android.os.SystemClock
import android.view.Display
import kotlin.math.roundToInt

/** User-facing intent. The shared Rust policy resolves it to a concrete mode. */
enum class StreamIntent(val code: Int, val label: String) {
    SAVER(0, "Saver"),
    BALANCED(1, "Balanced"),
    QUALITY(2, "Quality"),
    LATENCY(3, "Latency");

    companion object {
        fun fromCode(code: Int): StreamIntent = entries.firstOrNull { it.code == code } ?: BALANCED
        fun fromName(name: String?): StreamIntent? =
            entries.firstOrNull { it.name.equals(name, ignoreCase = true) }
    }
}

data class PolicyCodecCapability(
    val available: Boolean,
    val maxWidth: Int,
    val maxHeight: Int,
    val maxFps: Int,
)

data class PolicyCapabilities(
    val displayHz: Int,
    val h264: PolicyCodecCapability,
    val hevc: PolicyCodecCapability,
) {
    companion object {
        // Only hardware decoder limits are process-wide. Refresh display
        // capabilities on every launch and retry unsuccessful codec queries.
        private val decoders = mutableMapOf<VideoCodec, PolicyCodecCapability>()

        @Synchronized private fun decoder(codec: VideoCodec): PolicyCodecCapability =
            decoders[codec] ?: DecoderCapabilities.limits(codec).toPolicy().also {
                if (it.available) decoders[codec] = it
            }

        internal fun prepareDecoders() {
            decoder(VideoCodec.H264)
            decoder(VideoCodec.HEVC)
        }

        fun current(context: Context): PolicyCapabilities {
            val displayHz = runCatching {
                val manager = context.getSystemService(DisplayManager::class.java)
                val display = manager?.getDisplay(Display.DEFAULT_DISPLAY)
                val maxSupported = display?.supportedModes
                    ?.maxOfOrNull { it.refreshRate.roundToInt() }
                maxSupported ?: display?.mode?.refreshRate?.roundToInt() ?: 60
            }.getOrDefault(60).coerceIn(30, 120)
            val h264 = decoder(VideoCodec.H264)
            val hevc = decoder(VideoCodec.HEVC)
            // The Android quality matrix measured H.264 as the best
            // quality-per-bit default at 1080p60; many vendor HEVC decoders
            // fall behind at the same size. Automatic mode starts on H.264.
            // The manual Codec picker still exposes HEVC for devices where it
            // is faster.
            return PolicyCapabilities(
                displayHz = displayHz,
                h264 = h264,
                hevc = if (h264.available) hevc.copy(available = false) else hevc,
            )
        }

        private fun DecoderCapabilities.Limits.toPolicy() = PolicyCodecCapability(
            available = available,
            maxWidth = maxWidth,
            maxHeight = maxHeight,
            maxFps = maxFps,
        )
    }
}

data class PolicyMode(
    val width: Int,
    val height: Int,
    val fps: Int,
    val codec: VideoCodec,
    val cq: Int,
    val bitrateCapBps: Int,
) {
    val summary: String
        get() = "${width}x${height}@$fps ${codec.label} " +
            "CQ$cq ${bitrateCapBps / 1_000}kbps"
}

data class PolicyDecision(
    val mode: PolicyMode,
    val changed: Boolean,
    val reason: String,
)

data class PolicyMeasurements(
    val decodeP50Ms: Int = 0,
    val decodeP95Ms: Int = 0,
    val arrivedFps: Int = 0,
    val presentedFps: Int = 0,
    val droppedFrames: Int = 0,
    val lateFrames: Int = 0,
    val decodeQueue: Int = 0,
    val rttMs: Int = 0,
    val lossPpm: Int = 0,
    val nackPpm: Int = 0,
    val arrivalGapP95Ms: Int = 0,
    val thermal: Int = 0,
    val lowPower: Boolean = false,
)

/**
 * Kotlin owner for the shared policy. All calls must come from the stream
 * coordinator thread; the native handle is not shared with another thread.
 */
class StreamPolicy private constructor(
    private var handle: Long,
) : AutoCloseable {
    val available: Boolean get() = handle != 0L

    val mode: PolicyMode?
        get() {
            val current = handle
            return if (current == 0L) null else decodeMode(nativeMode(current))
        }

    fun update(
        measurements: PolicyMeasurements,
        nowMs: Long = SystemClock.elapsedRealtime(),
    ): PolicyDecision? {
        val current = handle
        if (current == 0L) return null
        return decodeDecision(
            nativeUpdate(
                current,
                measurements.decodeP50Ms,
                measurements.decodeP95Ms,
                measurements.arrivedFps,
                measurements.presentedFps,
                measurements.droppedFrames,
                measurements.lateFrames,
                measurements.decodeQueue,
                measurements.rttMs,
                measurements.lossPpm,
                measurements.nackPpm,
                measurements.arrivalGapP95Ms,
                measurements.thermal,
                measurements.lowPower,
                nowMs,
            ),
        )
    }

    fun setIntent(intent: StreamIntent): PolicyDecision? {
        val current = handle
        return if (current == 0L) null else decodeDecision(nativeSetIntent(current, intent.code))
    }

    override fun close() {
        val current = handle
        handle = 0L
        if (current != 0L) nativeFree(current)
    }

    companion object {
        fun create(
            capabilities: PolicyCapabilities,
            intent: StreamIntent,
            startMode: PolicyMode? = null,
            nowMs: Long = SystemClock.elapsedRealtime(),
        ): StreamPolicy? {
            if (!available) return null
            val handle = if (startMode == null) {
                nativeNew(
                    capabilities.displayHz,
                    capabilities.h264.available,
                    capabilities.h264.maxWidth,
                    capabilities.h264.maxHeight,
                    capabilities.h264.maxFps,
                    capabilities.hevc.available,
                    capabilities.hevc.maxWidth,
                    capabilities.hevc.maxHeight,
                    capabilities.hevc.maxFps,
                    intent.code,
                )
            } else {
                nativeNewAt(
                    capabilities.displayHz,
                    capabilities.h264.available,
                    capabilities.h264.maxWidth,
                    capabilities.h264.maxHeight,
                    capabilities.h264.maxFps,
                    capabilities.hevc.available,
                    capabilities.hevc.maxWidth,
                    capabilities.hevc.maxHeight,
                    capabilities.hevc.maxFps,
                    intent.code,
                    startMode.width,
                    startMode.height,
                    startMode.fps,
                    startMode.codec.wire,
                    startMode.cq,
                    startMode.bitrateCapBps,
                    nowMs,
                )
            }
            return if (handle == 0L) null else StreamPolicy(handle)
        }

        private val available: Boolean by lazy {
            runCatching {
                System.loadLibrary("oyna_transport")
                true
            }.getOrElse { false }
        }

        private fun decodeMode(values: LongArray?): PolicyMode? {
            if (values == null || values.size < 6) return null
            return PolicyMode(
                width = values[0].toInt(),
                height = values[1].toInt(),
                fps = values[2].toInt(),
                codec = VideoCodec.fromWire(values[3].toInt()) ?: VideoCodec.H264,
                cq = values[4].toInt(),
                bitrateCapBps = values[5].toInt(),
            )
        }

        private fun decodeDecision(values: LongArray?): PolicyDecision? {
            if (values == null || values.size < 8) return null
            val mode = decodeMode(values.copyOfRange(0, 6)) ?: return null
            return PolicyDecision(
                mode = mode,
                changed = values[6] != 0L,
                reason = when (values[7].toInt()) {
                    1 -> "decode"
                    2 -> "thermal"
                    3 -> "low-power"
                    4 -> "network"
                    5 -> "recover"
                    6 -> "intent"
                    7 -> "capabilities"
                    else -> "hold"
                },
            )
        }

        @JvmStatic
        private external fun nativeNew(
            displayHz: Int,
            h264Available: Boolean,
            h264Width: Int,
            h264Height: Int,
            h264Fps: Int,
            hevcAvailable: Boolean,
            hevcWidth: Int,
            hevcHeight: Int,
            hevcFps: Int,
            intent: Int,
        ): Long

        @JvmStatic
        private external fun nativeNewAt(
            displayHz: Int,
            h264Available: Boolean,
            h264Width: Int,
            h264Height: Int,
            h264Fps: Int,
            hevcAvailable: Boolean,
            hevcWidth: Int,
            hevcHeight: Int,
            hevcFps: Int,
            intent: Int,
            modeWidth: Int,
            modeHeight: Int,
            modeFps: Int,
            modeCodec: Int,
            modeCq: Int,
            modeBitrate: Int,
            nowMs: Long,
        ): Long

        @JvmStatic
        private external fun nativeUpdate(
            handle: Long,
            decodeP50Ms: Int,
            decodeP95Ms: Int,
            arrivedFps: Int,
            presentedFps: Int,
            droppedFrames: Int,
            lateFrames: Int,
            decodeQueue: Int,
            rttMs: Int,
            lossPpm: Int,
            nackPpm: Int,
            arrivalGapP95Ms: Int,
            thermal: Int,
            lowPower: Boolean,
            nowMs: Long,
        ): LongArray?

        @JvmStatic
        private external fun nativeMode(handle: Long): LongArray?

        @JvmStatic
        private external fun nativeSetIntent(handle: Long, intent: Int): LongArray?

        @JvmStatic
        private external fun nativeFree(handle: Long)
    }
}
