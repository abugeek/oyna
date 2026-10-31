package oyna.abugeek.mobile

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class Av1Test {
    private fun obu(kind: Int, payload: ByteArray): ByteArray {
        // forbidden=0, type=kind, extension=0, has_size=1.
        val header = ((kind shl 3) or 0x02).toByte()
        return byteArrayOf(header, payload.size.toByte()) + payload
    }

    @Test
    fun splitsTemporalUnitsIntoObus() {
        val sequence = obu(Av1.OBU_SEQUENCE_HEADER, byteArrayOf(1, 2, 3))
        val frame = obu(6, byteArrayOf(4, 5))
        val data = byteArrayOf(0x12, 0x00) + sequence + frame

        val obus = Av1.parseObus(data)
        assertNotNull(obus)
        obus!!
        assertEquals(listOf(Av1.OBU_TEMPORAL_DELIMITER, Av1.OBU_SEQUENCE_HEADER, 6), obus.map { it.kind })
        assertEquals(0, obus[0].start)
        assertEquals(2, obus[1].start)
        assertEquals(2 + sequence.size, obus[2].start)
        assertEquals(data.size, obus[2].end)
    }

    @Test
    fun extractsTheWholeSequenceHeaderObu() {
        val sequence = obu(Av1.OBU_SEQUENCE_HEADER, byteArrayOf(9, 8, 7, 6))
        val data = byteArrayOf(0x12, 0x00) + obu(6, byteArrayOf(1)) + sequence

        assertArrayEquals(sequence, Av1.sequenceHeader(data))
        assertNull(Av1.sequenceHeader(obu(6, byteArrayOf(1))))
    }

    @Test
    fun readsMultiByteLeb128Sizes() {
        val payload = ByteArray(200) { it.toByte() }
        val header = ((6 shl 3) or 0x02).toByte()
        val data = byteArrayOf(header, 0xC8.toByte(), 0x01) + payload

        val obus = Av1.parseObus(data)
        assertNotNull(obus)
        assertEquals(1, obus!!.size)
        assertEquals(3 + payload.size, obus[0].end)
    }

    @Test
    fun rejectsMalformedObus() {
        // Forbidden bit set.
        assertNull(Av1.parseObus(byteArrayOf(0x8A.toByte(), 0x00)))
        // Size field claims more bytes than remain.
        assertNull(Av1.parseObus(byteArrayOf(0x0A, 0x05, 0x01)))
        // Truncated LEB128 size.
        assertNull(Av1.parseObus(byteArrayOf(0x0A, 0x80.toByte())))
    }

    @Test
    fun treatsAnObuWithoutAForbiddenBitAsUnbounded() {
        // has_size=0 means the OBU runs to the end of the temporal unit.
        val obus = Av1.parseObus(byteArrayOf(0x30, 1, 2, 3))
        assertNotNull(obus)
        assertEquals(4, obus!!.single().end)
    }

    @Test
    fun codecWireAndMaskValuesMatchTheTransport() {
        assertEquals(1, VideoCodec.H264.wire)
        assertEquals(2, VideoCodec.HEVC.wire)
        assertEquals(3, VideoCodec.AV1.wire)
        assertEquals(1, VideoCodec.H264.mask)
        assertEquals(2, VideoCodec.HEVC.mask)
        assertEquals(4, VideoCodec.AV1.mask)
        assertEquals(VideoCodec.AV1, VideoCodec.fromWire(3))
        assertEquals(VideoCodec.HEVC, VideoCodec.fromName("hevc"))
        assertEquals(VideoCodec.AV1, VideoCodec.fromName("AV1"))
        assertNull(VideoCodec.fromWire(4))
    }

    @Test
    fun codecFallbackWalksDownAndStopsAtH264() {
        val all = setOf(VideoCodec.H264, VideoCodec.HEVC, VideoCodec.AV1)
        assertEquals(VideoCodec.HEVC, CodecNegotiation.nextAfterReject(VideoCodec.AV1) { it in all })
        assertEquals(
            VideoCodec.H264,
            CodecNegotiation.nextAfterReject(VideoCodec.AV1) { it == VideoCodec.H264 },
        )
        assertEquals(VideoCodec.H264, CodecNegotiation.nextAfterReject(VideoCodec.HEVC) { it in all })
        assertNull(CodecNegotiation.nextAfterReject(VideoCodec.H264) { it in all })
    }
}
