package oyna.abugeek.mobile

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Pure Opus wire helpers (no Android types), shared by [StreamClient] and
 * [OpusAudioDecoder] and covered by JVM unit tests.
 */
object OpusWire {
    const val ENCODING_OPUS = 2
    const val MAX_PACKET_BYTES = 1275
    /** Prefix of a frame popped from the Rust receiver, see [Opv2Receiver.popAudio]. */
    const val OPV2_AUDIO_PREFIX = 24

    class TcpPacket(
        val ptsUs: Long,
        val sampleRate: Int,
        val channels: Int,
        val frameUs: Long,
        val frames: List<ByteArray>,
    )

    class Opv2Frame(
        val ptsUs: Long,
        val sequence: Int,
        val lostBefore: Int,
        val sampleRate: Int,
        val channels: Int,
        val data: ByteArray,
    )

    /**
     * Control 21 value: 2 (Opus) only when this device decodes Opus and the
     * host lists it; 1 (PCM) otherwise; 0 when audio is off.
     */
    fun audioControlValue(enabled: Boolean, decoderAvailable: Boolean, hostCodecs: List<String>): Int = when {
        !enabled -> 0
        decoderAvailable && "opus" in hostCodecs -> 2
        else -> 1
    }

    /**
     * OPV1 type 13 with encoding 2: the 16-byte audio header (samples per
     * frame in bytes 14-15) followed by u16 length-prefixed Opus packets.
     * Returns null for anything malformed.
     */
    fun parseTcp(payload: ByteArray): TcpPacket? {
        if (payload.size <= 16 || (payload[13].toInt() and 0xFF) != ENCODING_OPUS) {
            return null
        }
        val header = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
        val rate = header.getInt(8)
        val channels = payload[12].toInt() and 0xFF
        val samplesPerFrame = header.getShort(14).toInt() and 0xFFFF
        if (rate != 48_000 || channels !in 1..2 || samplesPerFrame !in 120..rate / 5) {
            return null
        }
        val frames = ArrayList<ByteArray>()
        var offset = 16
        while (offset < payload.size) {
            if (offset + 2 > payload.size) {
                return null
            }
            val length = header.getShort(offset).toInt() and 0xFFFF
            if (length == 0 || length > MAX_PACKET_BYTES || offset + 2 + length > payload.size) {
                return null
            }
            frames.add(payload.copyOfRange(offset + 2, offset + 2 + length))
            offset += 2 + length
        }
        return TcpPacket(
            ptsUs = header.getLong(0),
            sampleRate = rate,
            channels = channels,
            frameUs = samplesPerFrame * 1_000_000L / rate,
            frames = frames,
        )
    }

    /** Parses a frame from [Opv2Receiver.popAudio]. */
    fun parseOpv2(raw: ByteArray): Opv2Frame? {
        if (raw.size <= OPV2_AUDIO_PREFIX || (raw[21].toInt() and 0xFF) != ENCODING_OPUS) {
            return null
        }
        val buffer = ByteBuffer.wrap(raw).order(ByteOrder.BIG_ENDIAN)
        val channels = raw[20].toInt() and 0xFF
        if (channels !in 1..2) {
            return null
        }
        return Opv2Frame(
            ptsUs = buffer.getLong(0),
            sequence = buffer.getInt(8),
            lostBefore = buffer.getInt(12),
            sampleRate = buffer.getInt(16),
            channels = channels,
            data = raw.copyOfRange(OPV2_AUDIO_PREFIX, raw.size),
        )
    }

    /** RFC 7845 identification header (csd-0), mapping family 0, no pre-skip. */
    fun opusHead(rate: Int, channels: Int): ByteArray =
        ByteBuffer.allocate(19).order(ByteOrder.LITTLE_ENDIAN).apply {
            put("OpusHead".toByteArray(Charsets.US_ASCII))
            put(1)
            put(channels.toByte())
            putShort(0)
            putInt(rate)
            putShort(0)
            put(0)
        }.array()
}
