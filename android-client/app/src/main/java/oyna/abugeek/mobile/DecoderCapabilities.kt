package oyna.abugeek.mobile

import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.util.Log

/** Queries decoders before offering a codec or quality mode. */
object DecoderCapabilities {
    data class Limits(
        val available: Boolean,
        val maxWidth: Int,
        val maxHeight: Int,
        val maxFps: Int,
    )

    /** True when a non-secure hardware decoder supports the requested size. */
    fun hardwareSupports(codec: VideoCodec, width: Int, height: Int): Boolean =
        decoderName(codec, width, height, hardwareOnly = true) != null

    /** True when any non-secure decoder, hardware or software, supports the size. */
    fun hasDecoder(codec: VideoCodec, width: Int, height: Int): Boolean =
        decoderName(codec, width, height, hardwareOnly = false) != null

    /**
     * Whether the manual codec picker should offer this codec at this size.
     * H.264 and HEVC stay hardware-only, matching the policy. AV1 is
     * manual-only and some devices only ship a software decoder, so it is
     * offered whenever any decoder is present.
     */
    fun manualSupports(codec: VideoCodec, width: Int, height: Int): Boolean =
        if (codec == VideoCodec.AV1) {
            hasDecoder(codec, width, height)
        } else {
            hardwareSupports(codec, width, height)
        }

    /**
     * Largest size and frame rate a decoder actually accepts for this codec.
     *
     * `supportedWidths.upper` is a range bound, not a promise: budget devices
     * routinely report 1280 there while decoding 1080p without trouble, and
     * trusting it capped the whole session at 720p. Ask the decoder about the
     * sizes we actually offer instead, the same way [decoderName] does.
     */
    fun limits(codec: VideoCodec, hardwareOnly: Boolean = true): Limits {
        var best = Limits(false, 0, 0, 0)
        try {
            for (info in MediaCodecList(MediaCodecList.ALL_CODECS).codecInfos) {
                if (info.isEncoder ||
                    (hardwareOnly && !info.isHardwareAccelerated) ||
                    info.name.contains("secure", ignoreCase = true)
                ) {
                    continue
                }
                if (info.supportedTypes.none { it.equals(codec.mime, ignoreCase = true) }) {
                    continue
                }
                val capabilities = runCatching {
                    info.getCapabilitiesForType(codec.mime).videoCapabilities
                }.getOrNull() ?: continue
                for ((width, height) in SIZE_CANDIDATES) {
                    if (width * height <= best.maxWidth * best.maxHeight) {
                        continue
                    }
                    val supported = runCatching { capabilities.isSizeSupported(width, height) }
                        .getOrDefault(false)
                    if (!supported) {
                        continue
                    }
                    val fps = FPS_CANDIDATES.firstOrNull { rate ->
                        runCatching {
                            capabilities.areSizeAndRateSupported(width, height, rate.toDouble())
                        }.getOrDefault(false)
                    } ?: 30
                    best = Limits(true, width, height, fps)
                }
            }
        } catch (_: Exception) {
            // A vendor codec list can throw on malformed capabilities; the
            // caller falls back to the manual quality path.
        }
        Log.i(
            "Oyna",
            "decoder limits ${codec.name}: ${best.maxWidth}x${best.maxHeight}@${best.maxFps}" +
                " hardware=$hardwareOnly available=${best.available}",
        )
        return best
    }

    /** Sizes the shared policy can ask for, largest first. */
    private val SIZE_CANDIDATES = listOf(
        2560 to 1440,
        1920 to 1080,
        1280 to 720,
        960 to 540,
    )

    /** Frame rates the shared policy can ask for, fastest first. */
    private val FPS_CANDIDATES = listOf(120, 90, 60, 30)

    /**
     * Picks a non-secure decoder that supports the requested size. Hardware
     * decoders are preferred; a software decoder is the fallback for an
     * explicitly selected codec.
     */
    fun decoderName(
        codec: VideoCodec,
        width: Int,
        height: Int,
        hardwareOnly: Boolean,
    ): String? = select(codec, width, height, hardwareOnly)?.name

    internal class Selection(val name: String, val video: MediaCodecInfo.VideoCapabilities)

    internal fun select(
        codec: VideoCodec,
        width: Int,
        height: Int,
        hardwareOnly: Boolean,
    ): Selection? =
        try {
            MediaCodecList(MediaCodecList.ALL_CODECS).codecInfos
                .asSequence()
                .filter { info ->
                    !info.isEncoder &&
                        (!hardwareOnly || info.isHardwareAccelerated) &&
                        !info.name.contains("secure", ignoreCase = true) &&
                        info.supportedTypes.any { it.equals(codec.mime, ignoreCase = true) }
                }
                .sortedByDescending { it.isHardwareAccelerated }
                .firstNotNullOfOrNull { info ->
                    runCatching {
                        val video = info.getCapabilitiesForType(codec.mime).videoCapabilities
                        if (video != null && video.isSizeSupported(width, height)) Selection(info.name, video) else null
                    }.getOrNull()
                }
        } catch (_: Exception) {
            null
        }
}
