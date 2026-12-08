package oyna.abugeek.mobile

import android.content.Context
import android.content.Intent

/**
 * Per-session stream geometry and encoder quality.
 *
 * The host applies the bitrate as a ceiling. Encoder quality is a constant
 * quality target: higher values spend more of that ceiling on detail instead
 * of lowering it. Intent extras let a test harness select a row of the
 * real-device matrix without tapping through the dialog; accepted extras are
 * persisted so the next launch keeps the selected profile.
 */
data class StreamQuality(
    val width: Int = DEFAULT_WIDTH,
    val height: Int = DEFAULT_HEIGHT,
    val fps: Int = DEFAULT_FPS,
    val bitrateKbps: Int = DEFAULT_BITRATE_KBPS,
    val qualityPercent: Int = DEFAULT_QUALITY_PERCENT,
    val codec: VideoCodec = VideoCodec.H264,
    /**
     * Maximum playout jitter the clock may grow to. A smaller value gives a
     * lower glass-to-glass latency on a clean link; a larger value absorbs
     * longer Wi-Fi stalls before frames start missing their slots.
     */
    val maxJitterMs: Int = DEFAULT_MAX_JITTER_MS,
    /** Let the shared policy choose geometry, codec, quality, and bitrate. */
    val automaticQuality: Boolean = true,
    val intent: StreamIntent = StreamIntent.BALANCED,
    /** Step down resolution/FPS automatically when Android Battery Saver is on. */
    val respectBatterySaver: Boolean = true,
) {
    fun normalized(): StreamQuality {
        val cleanWidth = ((width.coerceIn(320, 7680) + 1) / 2) * 2
        val cleanHeight = ((height.coerceIn(180, 4320) + 1) / 2) * 2
        return copy(
            width = cleanWidth,
            height = cleanHeight,
            fps = fps.coerceIn(1, 240),
            bitrateKbps = bitrateKbps.coerceIn(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS),
            qualityPercent = qualityPercent.coerceIn(MIN_QUALITY_PERCENT, MAX_QUALITY_PERCENT),
            maxJitterMs = maxJitterMs.coerceIn(MIN_JITTER_MS, MAX_JITTER_MS),
        )
    }

    val summary: String
        get() = if (automaticQuality) {
            "Auto · ${intent.label}"
        } else {
            "${width}x${height}@${fps} · ${bitrateKbps / 1000}M · " +
                "CQ$qualityPercent · ${codec.label} · " +
                "JB${maxJitterMs}ms"
        }

    companion object {
        const val DEFAULT_WIDTH = 1920
        const val DEFAULT_HEIGHT = 1080
        const val DEFAULT_FPS = 60
        const val DEFAULT_BITRATE_KBPS = 8_000
        const val DEFAULT_QUALITY_PERCENT = 84
        const val MIN_BITRATE_KBPS = 1_000
        const val MAX_BITRATE_KBPS = 100_000
        const val MIN_QUALITY_PERCENT = 50
        const val MAX_QUALITY_PERCENT = 95
        const val DEFAULT_MAX_JITTER_MS = 150
        const val MIN_JITTER_MS = 60
        const val MAX_JITTER_MS = 400

        private const val PREFS = "stream_quality"
        private const val KEY_WIDTH = "width"
        private const val KEY_HEIGHT = "height"
        private const val KEY_FPS = "fps"
        private const val KEY_BITRATE = "bitrate"
        private const val KEY_QUALITY = "quality"
        private const val KEY_CODEC = "codec"
        // Legacy boolean read for settings written before the codec picker
        // gained AV1. New writes keep it in sync so a downgrade still works.
        private const val KEY_H264 = "h264"
        private const val KEY_JITTER = "maxJitterMs"
        private const val KEY_AUTOMATIC = "automaticQuality"
        private const val KEY_INTENT = "intent"
        private const val KEY_RESPECT_BATTERY = "respectBatterySaver"

        val resolutions = listOf(
            Resolution("540p", 960, 540),
            Resolution("720p", 1280, 720),
            Resolution("1080p", 1920, 1080),
            Resolution("1440p", 2560, 1440),
        )

        fun load(context: Context): StreamQuality {
            val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            return StreamQuality(
                width = prefs.getInt(KEY_WIDTH, DEFAULT_WIDTH),
                height = prefs.getInt(KEY_HEIGHT, DEFAULT_HEIGHT),
                fps = prefs.getInt(KEY_FPS, DEFAULT_FPS),
                bitrateKbps = prefs.getInt(KEY_BITRATE, DEFAULT_BITRATE_KBPS),
                qualityPercent = prefs.getInt(KEY_QUALITY, DEFAULT_QUALITY_PERCENT),
                codec = VideoCodec.fromName(prefs.getString(KEY_CODEC, null))
                    ?: if (prefs.getBoolean(KEY_H264, true)) {
                        VideoCodec.H264
                    } else {
                        VideoCodec.HEVC
                    },
                maxJitterMs = prefs.getInt(KEY_JITTER, DEFAULT_MAX_JITTER_MS),
                automaticQuality = prefs.getBoolean(KEY_AUTOMATIC, true),
                intent = StreamIntent.fromName(prefs.getString(KEY_INTENT, null))
                    ?: StreamIntent.BALANCED,
                respectBatterySaver = prefs.getBoolean(KEY_RESPECT_BATTERY, true),
            ).normalized()
        }

        fun save(context: Context, quality: StreamQuality) {
            val clean = quality.normalized()
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putInt(KEY_WIDTH, clean.width)
                .putInt(KEY_HEIGHT, clean.height)
                .putInt(KEY_FPS, clean.fps)
                .putInt(KEY_BITRATE, clean.bitrateKbps)
                .putInt(KEY_QUALITY, clean.qualityPercent)
                .putString(KEY_CODEC, clean.codec.name)
                .putBoolean(KEY_H264, clean.codec == VideoCodec.H264)
                .putInt(KEY_JITTER, clean.maxJitterMs)
                .putBoolean(KEY_AUTOMATIC, clean.automaticQuality)
                .putString(KEY_INTENT, clean.intent.name)
                .putBoolean(KEY_RESPECT_BATTERY, clean.respectBatterySaver)
                .apply()
        }

        /**
         * Applies optional test/harness overrides. A width or height on its own
         * keeps a 16:9 frame, which matches the host's desktop capture.
         */
        fun fromIntent(intent: Intent, base: StreamQuality): StreamQuality {
            var next = base
            val hasWidth = intent.hasExtra("width")
            val hasHeight = intent.hasExtra("height")
            if (hasWidth || hasHeight) {
                val width = if (hasWidth) intent.getIntExtra("width", base.width) else base.width
                val height = when {
                    hasHeight -> intent.getIntExtra("height", base.height)
                    hasWidth -> width * 9 / 16
                    else -> base.height
                }
                val finalWidth = if (!hasWidth && hasHeight) height * 16 / 9 else width
                next = next.copy(width = finalWidth, height = height)
            }
            if (intent.hasExtra("fps")) {
                next = next.copy(fps = intent.getIntExtra("fps", base.fps))
            }
            if (intent.hasExtra("bitrate")) {
                next = next.copy(bitrateKbps = intent.getIntExtra("bitrate", base.bitrateKbps))
            }
            if (intent.hasExtra("quality")) {
                next = next.copy(qualityPercent = intent.getIntExtra("quality", base.qualityPercent))
            }
            if (intent.hasExtra("codec")) {
                VideoCodec.fromName(intent.getStringExtra("codec"))?.let { selected ->
                    next = next.copy(codec = selected)
                }
            } else if (intent.hasExtra("h264")) {
                // Legacy harness switch: false meant "use HEVC".
                next = next.copy(
                    codec = if (intent.getBooleanExtra("h264", true)) {
                        VideoCodec.H264
                    } else {
                        VideoCodec.HEVC
                    },
                )
            }
            if (intent.hasExtra("maxJitterMs")) {
                next = next.copy(
                    maxJitterMs = intent.getIntExtra("maxJitterMs", base.maxJitterMs),
                )
            }
            // Explicit geometry/bitrate/quality/codec extras are test or manual
            // overrides. The intent extra selects a profile and keeps (or
            // restores) automatic quality.
            val manual = intent.hasExtra("width") || intent.hasExtra("height") ||
                intent.hasExtra("fps") || intent.hasExtra("bitrate") ||
                intent.hasExtra("quality") || intent.hasExtra("codec") ||
                intent.hasExtra("h264")
            if (manual) {
                next = next.copy(automaticQuality = false)
            }
            if (intent.hasExtra("automaticQuality")) {
                next = next.copy(
                    automaticQuality = intent.getBooleanExtra(
                        "automaticQuality",
                        next.automaticQuality,
                    ),
                )
            }
            if (intent.hasExtra("intent")) {
                StreamIntent.fromName(intent.getStringExtra("intent"))?.let { selected ->
                    next = next.copy(intent = selected, automaticQuality = true)
                }
            }
            return next.normalized()
        }
    }

    data class Resolution(val label: String, val width: Int, val height: Int)
}
