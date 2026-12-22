package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Test

class AudioReserveTest {
    private val ms = 1_000_000L

    /** Feeds a packet every 20 ms and counts how many would be trimmed. */
    private fun trims(seconds: Int, waitingMs: (Int) -> Long): Int {
        val reserve = AudioReserve()
        return (1..seconds * 50).count { reserve.isSpare(waitingMs(it) * ms, it * 20 * ms) }
    }

    @Test
    fun `a reserve that every gap uses up is kept`() {
        // 100 ms waits, and a gap every eight seconds takes all but 5 ms of it.
        assertEquals(0, trims(60) { if (it % 400 == 0) 5L else 100L })
    }

    @Test
    fun `a reserve nothing uses goes one packet at a time`() {
        assertEquals(5, trims(51) { 100L })
        assertEquals(0, trims(51) { 25L })
    }
}
