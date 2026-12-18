package oyna.abugeek.mobile

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * The visitor's name in a one-off hello: one length byte, then UTF-8, the
 * same shape the host reads with `hello_device_name`.
 */
class HelloNameTest {
    @Test
    fun aNameIsALengthByteThenItsBytes() {
        val trailer = HelloName.trailer("Pixel 8")!!
        assertEquals(7, trailer[0].toInt())
        assertArrayEquals("Pixel 8".toByteArray(Charsets.UTF_8), trailer.copyOfRange(1, trailer.size))
    }

    @Test
    fun noNameOrABlankNameSendsNothing() {
        assertNull(HelloName.trailer(null))
        assertNull(HelloName.trailer(""))
        assertNull(HelloName.trailer("   \n\t"))
        assertNull(HelloName.trailer("\u202E\u200B"))
    }

    @Test
    fun controlCharactersAndInvisibleMarksAreDropped() {
        assertEquals("Abu's phone", HelloName.clean(" Abu\u202E's\u0007 phone\u200F "))
    }

    @Test
    fun aLongNameIsCutOnACharacterBoundary() {
        // 32 two-byte letters fill all 64 bytes; a 33rd would not fit.
        val name = "ж".repeat(40)
        val cleaned = HelloName.clean(name)!!
        assertEquals(32, cleaned.length)
        val trailer = HelloName.trailer(name)!!
        assertEquals(64, trailer[0].toInt())
        assertEquals(65, trailer.size)
    }

    @Test
    fun anEmojiIsNeverSplit() {
        val name = "a".repeat(62) + "\uD83D\uDE00"
        // 62 + 4 bytes does not fit, so the emoji is left out whole.
        assertEquals("a".repeat(62), HelloName.clean(name))
    }
}
