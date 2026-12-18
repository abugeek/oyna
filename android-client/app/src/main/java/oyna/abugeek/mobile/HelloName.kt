package oyna.abugeek.mobile

/**
 * The name a one-off visitor puts at the end of its `hello`, so the host's
 * prompt can say who is asking ("“Pixel 8” at 192.168.1.20 wants to see your
 * screen") instead of only an address.
 *
 * It sits right after the codec mask: one length byte, then up to
 * [MAX_BYTES] bytes of UTF-8. Hosts that don't know it ignore trailing bytes.
 * The host treats it as the visitor's own claim and cleans it again, so this
 * side only keeps it short and readable. It mirrors `clean_hello_name` in
 * `crates/protocol/src/hello.rs`.
 */
object HelloName {
    /** The longest name a host reads, in UTF-8 bytes. */
    const val MAX_BYTES = 64

    /**
     * The bytes to append after the codec mask, or null when there is nothing
     * worth sending. The first byte is the length.
     */
    fun trailer(name: String?): ByteArray? {
        val cleaned = clean(name ?: return null) ?: return null
        val bytes = cleaned.toByteArray(Charsets.UTF_8)
        if (bytes.isEmpty() || bytes.size > MAX_BYTES) return null
        return byteArrayOf(bytes.size.toByte()) + bytes
    }

    /**
     * Drops control characters and the invisible marks that reorder or hide
     * text, cuts at [MAX_BYTES] bytes on a character boundary and trims.
     */
    fun clean(name: String): String? {
        val out = StringBuilder()
        var used = 0
        var index = 0
        while (index < name.length) {
            val codePoint = name.codePointAt(index)
            index += Character.charCount(codePoint)
            if (Character.getType(codePoint) == Character.CONTROL.toInt() || isInvisibleMark(codePoint)) {
                continue
            }
            val size = utf8Size(codePoint)
            if (used + size > MAX_BYTES) break
            out.appendCodePoint(codePoint)
            used += size
        }
        return out.toString().trim().takeIf { it.isNotEmpty() }
    }

    private fun isInvisibleMark(codePoint: Int): Boolean =
        codePoint == 0x00AD ||
            codePoint == 0x061C ||
            codePoint == 0x180E ||
            codePoint in 0x200B..0x200F ||
            codePoint in 0x202A..0x202E ||
            codePoint in 0x2060..0x2064 ||
            codePoint in 0x2066..0x2069 ||
            codePoint == 0xFEFF

    private fun utf8Size(codePoint: Int): Int = when {
        codePoint < 0x80 -> 1
        codePoint < 0x800 -> 2
        codePoint < 0x10000 -> 3
        else -> 4
    }
}
