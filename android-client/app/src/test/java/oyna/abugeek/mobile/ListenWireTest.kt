package oyna.abugeek.mobile

import java.io.DataInputStream
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class ListenWireTest {
    @Test fun greetingAndAcceptanceAreTheSameBoundedFrame() {
        val request = ListenWire.request()
        assertArrayEquals(byteArrayOf(79, 89, 78, 49, 51, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1), request)
        assertArrayEquals(byteArrayOf(1), ListenWire.read(DataInputStream(request.inputStream()), 51))
        assertThrows(IllegalArgumentException::class.java) {
            ListenWire.read(DataInputStream(request.inputStream()), 13)
        }
        request[12] = 127
        assertThrows(IllegalArgumentException::class.java) {
            ListenWire.read(DataInputStream(request.inputStream()), 51)
        }
    }

    @Test fun sourceProducesTheSameOpusLayoutAsDesktop() {
        val bytes = byteArrayOf(1, 2, 3)
        val packet = requireNotNull(OpusWire.parseTcp(ListenWire.audio(bytes, 120000L)))
        assertEquals(120000L, packet.ptsUs)
        assertEquals(20000L, packet.frameUs)
        assertEquals(48000, packet.sampleRate)
        assertEquals(2, packet.channels)
        assertArrayEquals(bytes, packet.frames.single())
    }
}
