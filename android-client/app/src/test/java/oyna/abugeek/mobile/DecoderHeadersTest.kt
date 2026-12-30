package oyna.abugeek.mobile

import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DecoderHeadersTest {
    @Test
    fun parameterSetsStayInsideTheAccessUnit() {
        val data = byteArrayOf(0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x67, 2, 0, 0, 1, 0x68, 3)
        val frame = StreamClient.Frame(data, 1L, true, offset = 5, length = 6)
        assertArrayEquals(byteArrayOf(0, 0, 0, 1, 0x67, 2), VideoDecoder.findParameterSet(frame, 7, false))
        assertNull(VideoDecoder.findParameterSet(frame, 8, false))
        assertNull(VideoDecoder.findParameterSet(frame.copy(length = Int.MAX_VALUE), 7, false))
        val hevc = StreamClient.Frame(byteArrayOf(5, 0, 0, 1, 64, 1, 0, 0, 1, 66, 2), 1L, true, offset = 1)
        assertArrayEquals(byteArrayOf(0, 0, 0, 1, 64, 1), VideoDecoder.findParameterSet(hevc, 32, true))
    }

    @Test
    fun av1CannotReadTheWireHeaderOrTrailingBytes() {
        val data = byteArrayOf(0x0a, 1, 7, 0x12, 0, 0x0a, 1, 8)
        assertTrue(Av1.hasSequenceHeader(data, 3, 5))
        assertFalse(Av1.hasSequenceHeader(data, 3, 2))
        assertFalse(Av1.hasSequenceHeader(data, 3, 4))
        assertFalse(Av1.hasSequenceHeader(data, 3, Int.MAX_VALUE))
    }

    @Test fun bothAvcHeadersMustBeIdentical() {
        val saved = VideoDecoder.Headers(byteArrayOf(1), byteArrayOf(2))
        assertTrue(saved.matches(VideoDecoder.Headers(byteArrayOf(1), byteArrayOf(2))))
        assertFalse(saved.matches(VideoDecoder.Headers(byteArrayOf(0), byteArrayOf(2))))
        assertFalse(saved.matches(VideoDecoder.Headers(byteArrayOf(1), byteArrayOf(0))))
        assertFalse(saved.matches(VideoDecoder.Headers(byteArrayOf(1))))
        assertFalse(saved.matches(null))
    }

    @Test fun coldConfigurationWritesWholeParameterSetsInOrderOrNothing() {
        val avc = VideoDecoder.Headers(byteArrayOf(1, 2), byteArrayOf(3))
        val full = ByteBuffer.allocate(3)
        assertTrue(avc.writeConfig(full))
        assertArrayEquals(byteArrayOf(1, 2, 3), full.array())
        val short = ByteBuffer.allocate(2)
        assertFalse(avc.writeConfig(short))
        assertFalse(VideoDecoder.Headers(null).writeConfig(short))
        assertTrue(VideoDecoder.Headers(byteArrayOf(4, 5)).writeConfig(short))
        assertArrayEquals(byteArrayOf(4, 5), short.array())
    }

    @Test fun retainOnlySmallAnnexBHeaders() {
        assertTrue(VideoDecoder.Headers(ByteArray(4096)).cacheable)
        assertTrue(VideoDecoder.Headers(ByteArray(4095), ByteArray(1)).cacheable)
        assertFalse(VideoDecoder.Headers(ByteArray(4095), ByteArray(2)).cacheable)
        assertFalse(VideoDecoder.Headers(ByteArray(4097)).cacheable)
        assertFalse(VideoDecoder.Headers(null).cacheable)
    }
}
