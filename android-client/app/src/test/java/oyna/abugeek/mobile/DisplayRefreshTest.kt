package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Which refresh rate to ask the panel for, which is the plan's check for 08-M5.
 *
 * These run on the JVM because the choice is arithmetic: a phone with a 120 Hz
 * panel does not run at 120 Hz by default, and a stream at 120 fps on a 60 Hz
 * mode judders.
 */
class DisplayRefreshTest {
    private fun mode(id: Int, width: Int, height: Int, hz: Int) = DisplayMode(id, width, height, hz)

    @Test
    fun aSixtyHertzPhoneIsOfferedThirtyAndSixty() {
        assertEquals(listOf(30, 60), DisplayRefresh.rates(60, listOf(60), 60))
    }

    @Test
    fun aNinetyHertzPhoneIsOfferedNinety() {
        assertEquals(listOf(30, 60, 90), DisplayRefresh.rates(90, listOf(60, 90), 60))
    }

    @Test
    fun aHighRefreshPhoneIsOfferedItsOwnRateNotAFixedCeiling() {
        // A 144 Hz phone gets 144, not a fixed 120.
        val rates = DisplayRefresh.rates(144, listOf(60, 90, 120, 144), 120)
        assertEquals(listOf(30, 60, 90, 120, 144), rates)
    }

    @Test
    fun aRateAboveThePanelIsNotOffered() {
        // The quality asked for 120 on a 60 Hz panel: the panel is the bound.
        assertEquals(listOf(30, 60), DisplayRefresh.rates(60, listOf(60), 120))
    }

    @Test
    fun theChoicesAreDistinctAndSorted() {
        val rates = DisplayRefresh.rates(120, listOf(120, 60, 120, 60), 60)
        assertEquals(rates.distinct(), rates)
        assertEquals(rates.sorted(), rates)
    }

    @Test
    fun theModeAtThePicturesSizeWins() {
        val modes = listOf(
            mode(1, 1080, 2400, 60),
            mode(2, 1080, 2400, 120),
            mode(3, 1440, 3200, 120),
        )
        // The picture is 1080×2400, so the 1440 mode would make the compositor
        // scale every frame.
        assertEquals(2, DisplayRefresh.bestMode(modes, 1080, 2400, 120)?.id)
    }

    @Test
    fun theHighestRateAtThatSizeWins() {
        val modes = listOf(
            mode(1, 1080, 2400, 60),
            mode(2, 1080, 2400, 90),
            mode(3, 1080, 2400, 120),
        )
        assertEquals(3, DisplayRefresh.bestMode(modes, 1080, 2400, 60)?.id)
    }

    @Test
    fun aModeBelowTheStreamRateIsNotChosenWhenOneAboveExists() {
        val modes = listOf(
            mode(1, 1080, 2400, 60),
            mode(2, 1080, 2400, 120),
        )
        assertEquals(2, DisplayRefresh.bestMode(modes, 1080, 2400, 120)?.id)
    }

    @Test
    fun whenEveryModeIsBelowTheStreamRateTheHighestIsStillChosen() {
        val modes = listOf(mode(1, 1080, 2400, 60), mode(2, 1080, 2400, 90))
        assertEquals(2, DisplayRefresh.bestMode(modes, 1080, 2400, 120)?.id)
    }

    @Test
    fun aSizeNoModeMatchesFallsBackToTheHighestRate() {
        val modes = listOf(mode(1, 1440, 3200, 60), mode(2, 1440, 3200, 120))
        // A scaled picture at the right rate beats a sharp one at half of it.
        assertEquals(2, DisplayRefresh.bestMode(modes, 1080, 2400, 120)?.id)
    }

    @Test
    fun noModesIsNoChoice() {
        assertNull(DisplayRefresh.bestMode(emptyList(), 1080, 2400, 120))
    }

    @Test
    fun theCadenceIsTheStreamRateCappedByThePanel() {
        assertEquals(120f, DisplayRefresh.cadence(120, 120), 0.001f)
        // Asking a 60 Hz panel for 120 is a vote the system cannot honour.
        assertEquals(60f, DisplayRefresh.cadence(120, 60), 0.001f)
        assertEquals(30f, DisplayRefresh.cadence(30, 120), 0.001f)
    }

    @Test
    fun aNonsensePanelRateIsClamped() {
        assertTrue(DisplayRefresh.cadence(60, 0) >= 30f)
        assertTrue(DisplayRefresh.cadence(60, 10_000) <= 240f)
    }
}
