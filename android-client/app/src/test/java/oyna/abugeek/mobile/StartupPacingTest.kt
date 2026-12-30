package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class StartupPacingTest {
    private val first = 1_000_000_000L
    private val period = 16_666_667L

    @Test fun rapidFollowUpsGetSeparateSlotsEvenAfterALateDecode() {
        for (hz in listOf(60, 90, 120)) {
            val interval = 1_000_000_000L / hz
            val slot = first + 2 * interval
            assertEquals(slot, startupSlot(first, first, interval, second = true))
            assertEquals(slot, startupSlot(first, first + 1, interval, second = false))
            assertNull(startupSlot(first, slot, interval, second = false))
        }
    }

    @Test fun steadyStateLeadCannotShortenTheOpeningSlot() {
        val opening = first + 2 * period
        val early = opening - period / 2
        assertEquals(opening, protectOpeningSlot(early, opening))
        assertEquals(opening + period, protectOpeningSlot(opening + period, opening))
        assertEquals(early, protectOpeningSlot(early, null))
    }

    @Test fun aFollowUpAlreadyPastItsSlotCanGoImmediately() {
        val ready = first + 50_000_000
        assertEquals(ready, startupSlot(first, ready, period, second = true))
    }

    @Test fun aRealGapKeepsNormalPlaybackTiming() {
        assertNull(startupSlot(first, first + 80_000_000, period, second = true))
        assertNull(startupSlot(first, first - 1, period, second = true))
    }
}
