package dev.orchardpane.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class H264SpsParserTest {

    private fun hexToBytes(hex: String): ByteArray {
        val clean = hex.replace(" ", "")
        val result = ByteArray(clean.length / 2)
        for (i in result.indices) {
            result[i] = clean.substring(i * 2, i * 2 + 2).toInt(16).toByte()
        }
        return result
    }

    @Test
    fun parses1080pSpsVector() {
        val hex = "00 00 00 01 67 64 00 28 ac d9 40 78 02 27 e5 c0 " +
            "44 00 00 03 00 04 00 00 03 00 f0 3c 60 c6 58"
        val sps = hexToBytes(hex)
        val result = H264SpsParser.parse(sps)
        assertNotNull(result)
        assertEquals(1920, result?.width)
        assertEquals(1080, result?.height)
        assertEquals(100, result?.profileIdc)
        assertEquals(40, result?.levelIdc)
    }

    @Test
    fun parses720pSpsVector() {
        val hex = "00 00 00 01 67 64 00 1f ac d9 40 50 05 ba 10 00 " +
            "00 03 00 10 00 00 03 03 c0 f1 62 e4 80"
        val sps = hexToBytes(hex)
        val result = H264SpsParser.parse(sps)
        assertNotNull(result)
        assertEquals(1280, result?.width)
        assertEquals(720, result?.height)
        assertEquals(100, result?.profileIdc)
        assertEquals(31, result?.levelIdc)
    }

    @Test
    fun parsesWithoutStartCode() {
        // Same 720p SPS without the 4-byte start code
        val hex = "67 64 00 1f ac d9 40 50 05 ba 10 00 00 03 " +
            "00 10 00 00 03 03 c0 f1 62 e4 80"
        val sps = hexToBytes(hex)
        val result = H264SpsParser.parse(sps)
        assertNotNull(result)
        assertEquals(1280, result?.width)
        assertEquals(720, result?.height)
    }

    @Test
    fun rejectsNonSps() {
        // NAL type 8 (PPS)
        val pps = hexToBytes("00 00 00 01 68 ee 3c 80")
        assertNull(H264SpsParser.parse(pps))
    }

    @Test
    fun rejectsTruncatedSps() {
        val truncated = hexToBytes("00 00 00 01 67 64")
        assertNull(H264SpsParser.parse(truncated))
    }
}
