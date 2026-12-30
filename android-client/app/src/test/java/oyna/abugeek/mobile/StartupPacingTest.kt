package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Test

class StartupPacingTest {
    private val first = 1_000_000_000L
    private val period = 16_666_667L

    @Test fun earlyFollowUpGetsAnIndependentDisplaySlot() {
        val delayed = first + 72_000_000
        for (hz in listOf(60, 90, 120)) {
            val interval = 1_000_000_000L / hz
            assertEquals(first + 2 * interval, limitStartupTarget(first, first, delayed, interval))
        }
    }

    @Test fun neverPushesAnEarlierTargetLater() {
        val target = first + period
        assertEquals(target, limitStartupTarget(first, first + 1, target, period))
    }

    @Test fun aFollowUpAlreadyPastItsSlotCanGoImmediately() {
        val ready = first + 50_000_000
        assertEquals(ready, limitStartupTarget(first, ready, ready + period, period))
    }

    @Test fun aRealGapKeepsNormalPlaybackTiming() {
        val target = first + 130_000_000
        assertEquals(target, limitStartupTarget(first, first + 80_000_000, target, period))
        assertEquals(target, limitStartupTarget(first, first - 1, target, period))
    }
}
