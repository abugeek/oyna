package oyna.abugeek.mobile

import android.media.MediaCodecList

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
     * Largest size and frame-rate range advertised by a decoder for this
     * codec. These are capability ranges, not a device table; the shared
     * policy still verifies them with measured decode time.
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
                val width = runCatching { capabilities.supportedWidths.upper }.getOrDefault(0)
                val height = runCatching { capabilities.supportedHeights.upper }.getOrDefault(0)
                val fps = runCatching { capabilities.supportedFrameRates.upper.toInt() }
                    .getOrDefault(0)
                if (width <= 0 || height <= 0) {
                    continue
                }
                if (width * height > best.maxWidth * best.maxHeight) {
                    best = Limits(true, width, height, fps.coerceAtLeast(30))
                }
            }
        } catch (_: Exception) {
            // A vendor codec list can throw on malformed capabilities; the
            // caller falls back to the manual quality path.
        }
        return best
    }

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
    ): String? =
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
                .firstOrNull { info ->
                    runCatching {
                        info.getCapabilitiesForType(codec.mime).videoCapabilities
                            ?.isSizeSupported(width, height) == true
                    }.getOrDefault(false)
                }
                ?.name
        } catch (_: Exception) {
            null
        }
}
