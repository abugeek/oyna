package oyna.abugeek.mobile

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

class OpusWireTest {
    /** Same layout as the host's `OpusAudioPacket.payload`. */
    private fun tcpPayload(
        pts: Long,
        frames: List<ByteArray>,
        rate: Int = 48_000,
        channels: Int = 2,
        samples: Int = 960,
        encoding: Int = 2,
    ): ByteArray {
        val buffer = ByteBuffer.allocate(16 + frames.sumOf { 2 + it.size }).order(ByteOrder.BIG_ENDIAN)
        buffer.putLong(pts).putInt(rate).put(channels.toByte()).put(encoding.toByte()).putShort(samples.toShort())
        frames.forEach { buffer.putShort(it.size.toShort()).put(it) }
        return buffer.array()
    }

    /** Same layout as the Rust `nativePopAudio` output. */
    private fun opv2Frame(pts: Long, sequence: Int, lost: Int, data: ByteArray, encoding: Int = 2): ByteArray =
        ByteBuffer.allocate(24 + data.size).order(ByteOrder.BIG_ENDIAN).apply {
            putLong(pts).putInt(sequence).putInt(lost).putInt(48_000)
            put(2).put(encoding.toByte()).putShort(0).put(data)
        }.array()

    @Test
    fun negotiationAsksForOpusOnlyWhenBothSidesSupportIt() {
        assertEquals(2, OpusWire.audioControlValue(true, true, listOf("pcm", "opus")))
        assertEquals(1, OpusWire.audioControlValue(true, true, emptyList()))
        assertEquals(1, OpusWire.audioControlValue(true, false, listOf("opus")))
        assertEquals(0, OpusWire.audioControlValue(false, true, listOf("opus")))
    }

    @Test
    fun tcpPacketSplitsFramesAndTimesThem() {
        val packet = OpusWire.parseTcp(
            tcpPayload(1_000_000, listOf(byteArrayOf(0xFC.toByte(), 1, 2), byteArrayOf(0xFC.toByte(), 3))),
        )
        assertNotNull(packet)
        packet!!
        assertEquals(1_000_000, packet.ptsUs)
        assertEquals(20_000, packet.frameUs)
        assertEquals(2, packet.frames.size)
        assertArrayEquals(byteArrayOf(0xFC.toByte(), 3), packet.frames[1])
    }

    @Test
    fun tcpPacketRejectsMalformedInput() {
        val good = tcpPayload(0, listOf(byteArrayOf(1, 2, 3)))
        assertNull(OpusWire.parseTcp(good.copyOf(good.size - 1)))
        assertNull(OpusWire.parseTcp(tcpPayload(0, listOf(byteArrayOf(1)), encoding = 1)))
        assertNull(OpusWire.parseTcp(tcpPayload(0, listOf(byteArrayOf(1)), rate = 44_100)))
        assertNull(OpusWire.parseTcp(tcpPayload(0, listOf(byteArrayOf(1)), samples = 0)))
        assertNull(OpusWire.parseTcp(tcpPayload(0, emptyList())))
        val zeroLength = tcpPayload(0, listOf(byteArrayOf(1))).also { it[16] = 0; it[17] = 0 }
        assertNull(OpusWire.parseTcp(zeroLength))
    }

    @Test
    fun opv2FrameCarriesSequenceAndLoss() {
        val frame = OpusWire.parseOpv2(opv2Frame(40_000, 7, 3, byteArrayOf(9, 8, 7)))
        assertNotNull(frame)
        frame!!
        assertEquals(40_000, frame.ptsUs)
        assertEquals(7, frame.sequence)
        assertEquals(3, frame.lostBefore)
        assertEquals(48_000, frame.sampleRate)
        assertEquals(2, frame.channels)
        assertArrayEquals(byteArrayOf(9, 8, 7), frame.data)
        assertNull(OpusWire.parseOpv2(opv2Frame(0, 0, 0, byteArrayOf(1), encoding = 1)))
        assertNull(OpusWire.parseOpv2(ByteArray(24)))
    }

    @Test
    fun opusHeadMatchesRfc7845() {
        val head = OpusWire.opusHead(48_000, 2)
        assertEquals(19, head.size)
        assertEquals("OpusHead", String(head, 0, 8, Charsets.US_ASCII))
        assertEquals(1, head[8].toInt())
        assertEquals(2, head[9].toInt())
        val little = ByteBuffer.wrap(head).order(ByteOrder.LITTLE_ENDIAN)
        assertEquals(0, little.getShort(10).toInt())
        assertEquals(48_000, little.getInt(12))
        assertEquals(0, head[18].toInt())
    }
}
