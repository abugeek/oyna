package dev.orchardpane.mobile

import android.media.MediaCodecList
import android.media.MediaFormat

/** Queries hardware decoder limits before offering a quality mode. */
object DecoderCapabilities {
    data class Limits(
        val available: Boolean,
        val maxWidth: Int,
        val maxHeight: Int,
        val maxFps: Int,
    )

    fun hardwareSupports(hevc: Boolean, width: Int, height: Int): Boolean =
        hardwareDecoderName(mime(hevc), width, height) != null

    /**
     * Largest size and frame-rate range advertised by a non-secure hardware
     * decoder for this codec. These are capability ranges, not a device table;
     * the shared policy still verifies them with measured decode time.
     */
    fun limits(hevc: Boolean): Limits {
        val mime = mime(hevc)
        var best = Limits(false, 0, 0, 0)
        try {
            for (info in MediaCodecList(MediaCodecList.ALL_CODECS).codecInfos) {
                if (info.isEncoder || !info.isHardwareAccelerated ||
                    info.name.contains("secure", ignoreCase = true)
                ) {
                    continue
                }
                if (info.supportedTypes.none { it.equals(mime, ignoreCase = true) }) {
                    continue
                }
                val capabilities = runCatching {
                    info.getCapabilitiesForType(mime).videoCapabilities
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
     * Picks a non-secure hardware decoder that supports the requested size.
     * `MediaCodec.createDecoderByType` returns the platform's default codec,
     * which is not guaranteed to be the one with the largest size range on
     * devices that expose multiple hardware decoders.
     */
    fun hardwareDecoderName(mime: String, width: Int, height: Int): String? =
        try {
            MediaCodecList(MediaCodecList.ALL_CODECS).codecInfos.firstOrNull { info ->
                if (info.isEncoder || !info.isHardwareAccelerated ||
                    info.name.contains("secure", ignoreCase = true)
                ) {
                    false
                } else if (info.supportedTypes.none { it.equals(mime, ignoreCase = true) }) {
                    false
                } else {
                    runCatching {
                        info.getCapabilitiesForType(mime).videoCapabilities
                            ?.isSizeSupported(width, height) == true
                    }.getOrDefault(false)
                }
            }?.name
        } catch (_: Exception) {
            null
        }

    fun mime(hevc: Boolean): String =
        if (hevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
}
