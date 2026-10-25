package dev.orchardpane.mobile

import android.media.MediaCodecList
import android.media.MediaFormat

/** Queries hardware decoder limits before offering a quality mode. */
object DecoderCapabilities {
    fun hardwareSupports(hevc: Boolean, width: Int, height: Int): Boolean =
        hardwareDecoderName(mime(hevc), width, height) != null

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
