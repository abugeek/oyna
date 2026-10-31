package oyna.abugeek.mobile

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class CoreTlsTest {
    @Test
    fun pairing_frames_round_trip() {
        val payload = ByteArray(300) { (it and 0xFF).toByte() }
        val out = ByteArrayOutputStream()
        CoreTls.writeFrame(out, payload)
        val read = CoreTls.readFrame(ByteArrayInputStream(out.toByteArray()))
        assertArrayEquals(payload, read)
    }

    @Test
    fun pairing_frames_reject_bad_lengths() {
        assertThrows(IOException::class.java) {
            CoreTls.readFrame(ByteArrayInputStream(byteArrayOf(0, 0)))
        }
        assertThrows(IOException::class.java) {
            CoreTls.readFrame(ByteArrayInputStream(byteArrayOf(0x02, 0x01)))
        }
    }
}
