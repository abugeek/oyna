package oyna.abugeek.mobile

/**
 * AV1 low-overhead bitstream helpers.
 *
 * The host sends one temporal unit per frame. A keyframe starts with a
 * temporal delimiter and, because the host caches and re-inserts it, a
 * sequence header OBU. MediaCodec can consume that in-band sequence header;
 * this parser is used to reject a keyframe that cannot actually start a
 * decoder instead of feeding it and waiting for a black screen.
 */
object Av1 {
    const val OBU_SEQUENCE_HEADER = 1
    const val OBU_TEMPORAL_DELIMITER = 2

    data class Obu(val kind: Int, val start: Int, val end: Int)

    /**
     * Splits a temporal unit into OBUs. Returns null for a malformed stream
     * (forbidden bit set, truncated size field, or a size past the end).
     */
    fun parseObus(data: ByteArray): List<Obu>? {
        val obus = mutableListOf<Obu>()
        var offset = 0
        while (offset < data.size) {
            val header = data[offset].toInt() and 0xFF
            if (header and 0x80 != 0) return null
            val kind = (header ushr 3) and 0x0F
            val hasExtension = header and 0x04 != 0
            val hasSize = header and 0x02 != 0
            var cursor = offset + 1 + if (hasExtension) 1 else 0
            val end = if (hasSize) {
                val (size, next) = readLeb128(data, cursor) ?: return null
                cursor = next
                val result = cursor.toLong() + size
                if (result > data.size) return null
                result.toInt()
            } else {
                data.size
            }
            if (cursor > end) return null
            obus.add(Obu(kind, offset, end))
            offset = end
        }
        return obus
    }

    /** The sequence header OBU of this temporal unit, if present. */
    fun sequenceHeader(data: ByteArray): ByteArray? {
        val obu = parseObus(data)?.firstOrNull { it.kind == OBU_SEQUENCE_HEADER } ?: return null
        return data.copyOfRange(obu.start, obu.end)
    }

    private fun readLeb128(data: ByteArray, start: Int): Pair<Long, Int>? {
        var value = 0L
        var offset = start
        for (index in 0 until 8) {
            if (offset >= data.size) return null
            val byte = data[offset].toInt() and 0xFF
            offset++
            value = value or ((byte and 0x7F).toLong() shl (index * 7))
            if (byte and 0x80 == 0) return value to offset
        }
        return null
    }
}
