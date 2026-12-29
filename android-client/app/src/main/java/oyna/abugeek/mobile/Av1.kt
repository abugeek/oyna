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
        val valid = scan(data, 0, data.size) { kind, start, end -> obus.add(Obu(kind, start, end)) }
        return if (valid) obus else null
    }

    fun hasSequenceHeader(data: ByteArray, offset: Int, length: Int): Boolean {
        if (offset !in 0..data.size || length !in 0..(data.size - offset)) return false
        var found = false
        val valid = scan(data, offset, offset + length) { kind, _, _ ->
            if (kind == OBU_SEQUENCE_HEADER) found = true
        }
        return valid && found
    }

    // Validate the complete unit, including OBUs after the sequence header,
    // without building a per-OBU list on the decoder input thread.
    private inline fun scan(data: ByteArray, start: Int, limit: Int, visit: (Int, Int, Int) -> Unit): Boolean {
        var offset = start
        while (offset < limit) {
            val header = data[offset].toInt() and 0xFF
            if (header and 0x80 != 0) return false
            val kind = (header ushr 3) and 0x0F
            val hasExtension = header and 0x04 != 0
            val hasSize = header and 0x02 != 0
            var cursor = offset + 1 + if (hasExtension) 1 else 0
            val end = if (hasSize) {
                val (size, next) = readLeb128(data, cursor, limit) ?: return false
                cursor = next
                val result = cursor.toLong() + size
                if (result > limit) return false
                result.toInt()
            } else {
                limit
            }
            if (cursor > end) return false
            visit(kind, offset, end)
            offset = end
        }
        return true
    }

    /** The sequence header OBU of this temporal unit, if present. */
    fun sequenceHeader(data: ByteArray): ByteArray? {
        val obu = parseObus(data)?.firstOrNull { it.kind == OBU_SEQUENCE_HEADER } ?: return null
        return data.copyOfRange(obu.start, obu.end)
    }

    private fun readLeb128(data: ByteArray, start: Int, limit: Int): Pair<Long, Int>? {
        var value = 0L
        var offset = start
        for (index in 0 until 8) {
            if (offset >= limit) return null
            val byte = data[offset].toInt() and 0xFF
            offset++
            value = value or ((byte and 0x7F).toLong() shl (index * 7))
            if (byte and 0x80 == 0) return value to offset
        }
        return null
    }
}
