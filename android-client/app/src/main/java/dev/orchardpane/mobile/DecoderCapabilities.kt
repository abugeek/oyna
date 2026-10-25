package dev.orchardpane.mobile

import android.media.MediaCodecList
import android.media.MediaFormat

/** Queries hardware decoder limits before offering a quality mode. */
object DecoderCapabilities {
    fun hardwareSupports(hevc: Boolean, width: Int, height: Int): Boolean {
        val mime = if (hevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        return try {
            MediaCodecList(MediaCodecList.ALL_CODECS).codecInfos.any { info ->
                if (info.isEncoder || !info.isHardwareAccelerated) {
                    false
                } else if (info.supportedTypes.none { it.equals(mime, ignoreCase = true) }) {
                    false
                } else {
                    runCatching {
                        info.getCapabilitiesForType(mime).videoCapabilities
                            ?.isSizeSupported(width, height) == true
                    }.getOrDefault(false)
                }
            }
        } catch (_: Exception) {
            // Never hide a mode just because this vendor cannot enumerate codecs.
            true
        }
    }
}
