package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder

class ThumbnailReaderTest {
    @Test
    fun previewAllocationBoundsIncludePortraitAndRejectOverflow() {
        assertTrue(validThumbnailSize(ThumbnailWire.WIDTH, ThumbnailWire.HEIGHT))
        assertTrue(validThumbnailSize(1080, 1920))
        assertTrue(!validThumbnailSize(1920, 1081))
        assertTrue(!validThumbnailSize(0, 1))
        assertTrue(!validThumbnailSize(Int.MAX_VALUE, Int.MAX_VALUE))
    }

    @Test
    fun chromaSamplesRespectPlaneOffsetRowPaddingAndPixelStride() {
        val bytes = ByteBuffer.wrap(byteArrayOf(0, 12, 24, 36, 48, 0, 0, -1, 74, 22, 33))
        bytes.position(1)
        val u = ThumbnailPlane(bytes.slice(), 6, 2)
        bytes.position(2)
        val v = ThumbnailPlane(bytes.slice(), 6, 2)
        assertEquals(36, u[1, 0])
        assertEquals(255, u[0, 1])
        assertEquals(74, v[0, 1])
        assertEquals(33, v[1, 1])
    }

    @Test
    fun previewColorsAreOpaqueAndClampOutOfRangeChannels() {
        assertEquals(0xff000000.toInt(), thumbnailColor(16, 128, 128))
        assertEquals(0xffffffff.toInt(), thumbnailColor(235, 128, 128))
        assertEquals(0xffff0000.toInt(), thumbnailColor(62, 102, 241))
        assertEquals(0xff0000ff.toInt(), thumbnailColor(32, 241, 117))
    }

    private fun ack(): ThumbnailReader.Packet {
        val payload = ByteBuffer.allocate(21).order(ByteOrder.BIG_ENDIAN).apply {
            put(0)
            put(VideoCodec.H264.wire.toByte())
            putShort(480)
            putShort(270)
            putShort(10)
        }.array()
        return ThumbnailReader.Packet(2, 0, payload)
    }

    private fun video(keyframe: Boolean, bytes: Int = 16): ThumbnailReader.Packet {
        val payload = ByteBuffer.allocate(12 + bytes).order(ByteOrder.BIG_ENDIAN).apply {
            putLong(1_000)
            put(if (keyframe) 1 else 0)
        }.array()
        return ThumbnailReader.Packet(3, 0, payload)
    }

    @Test
    fun helloAsksForAPreconnectedTcpSession() {
        val hello = ThumbnailWire.hello()
        assertEquals(1, hello[4].toInt())
        val flags = hello[ThumbnailWire.HEADER_SIZE + 3].toInt() and 0xFF
        assertEquals(ThumbnailWire.PRECONNECT_FLAG, flags)
        assertEquals(0, flags and 0x02)
    }

    @Test
    fun requestIsControlThirty() {
        val request = ThumbnailWire.request()
        assertEquals(6, request[4].toInt())
        assertEquals(30, request[ThumbnailWire.HEADER_SIZE].toInt())
    }

    @Test
    fun requestFollowsTheAckThenTheFirstKeyframeIsThePicture() {
        val reader = ThumbnailReader()
        assertTrue(reader.handle(ack()) is ThumbnailReader.Step.SendRequest)
        assertTrue(reader.handle(ThumbnailReader.Packet(12, 0, "{}".toByteArray())) is ThumbnailReader.Step.Wait)
        assertTrue(reader.handle(video(keyframe = false)) is ThumbnailReader.Step.Wait)
        val done = reader.handle(video(keyframe = true)) as ThumbnailReader.Step.Done
        assertEquals(VideoCodec.H264, done.picture.codec)
        assertEquals(480, done.picture.width)
        assertEquals(16, done.picture.keyframe.size)
    }

    @Test(expected = IOException::class)
    fun videoBeforeTheAckIsRefused() {
        ThumbnailReader().handle(video(keyframe = true))
    }

    @Test(expected = IOException::class)
    fun anOversizedKeyframeIsRefused() {
        val reader = ThumbnailReader()
        reader.handle(ack())
        reader.handle(video(keyframe = true, bytes = ThumbnailWire.MAX_KEYFRAME_BYTES + 1))
    }

    @Test(expected = IOException::class)
    fun aHostThatNeverAnswersIsCutOff() {
        val reader = ThumbnailReader()
        reader.handle(ack())
        repeat(ThumbnailWire.MAX_PACKETS) { reader.handle(video(keyframe = false)) }
    }

    @Test(expected = IOException::class)
    fun aHugeLengthIsRefusedBeforeAllocating() {
        val header = ThumbnailWire.packet(3, ByteArray(0))
        ByteBuffer.wrap(header, 12, 4).order(ByteOrder.BIG_ENDIAN).putInt(Int.MAX_VALUE)
        ThumbnailWire.read(DataInputStream(ByteArrayInputStream(header)))
    }
}
