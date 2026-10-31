package oyna.abugeek.mobile

/**
 * Video codecs understood by the OPV1 hello/helloAck.
 *
 * [wire] is the value carried in the hello byte and the ack byte; [mask] is
 * the matching capability-mask bit. Keep these values in sync with
 * `crates/orchard-transport/src/codec.rs`.
 */
enum class VideoCodec(
    val wire: Int,
    val mask: Int,
    val mime: String,
    val label: String,
) {
    H264(1, 1, "video/avc", "H.264"),
    HEVC(2, 2, "video/hevc", "HEVC"),
    AV1(3, 4, "video/av01", "AV1");

    val fallbackOrder: Int
        get() = when (this) {
            AV1 -> 0
            HEVC -> 1
            H264 -> 2
        }

    companion object {
        fun fromWire(value: Int): VideoCodec? = entries.firstOrNull { it.wire == value }

        fun fromName(name: String?): VideoCodec? {
            if (name == null) return null
            return entries.firstOrNull {
                it.name.equals(name, ignoreCase = true) ||
                    it.label.equals(name, ignoreCase = true)
            }
        }
    }
}

/**
 * Client-side codec fallback. The host owns the final choice; this is only
 * used after a status-2 rejection so a retry always walks down to H.264 and
 * then stops.
 */
object CodecNegotiation {
    fun nextAfterReject(
        rejected: VideoCodec,
        available: (VideoCodec) -> Boolean,
    ): VideoCodec? {
        if (rejected == VideoCodec.H264) return null
        return VideoCodec.entries
            .filter { it.fallbackOrder > rejected.fallbackOrder && available(it) }
            .minByOrNull { it.fallbackOrder }
    }
}
