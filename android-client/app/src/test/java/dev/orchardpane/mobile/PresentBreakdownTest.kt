package dev.orchardpane.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PresentBreakdownTest {

    @Test
    fun deconstructsPresentationPhasesAccurately() {
        val readyNs = 1_000_000_000L
        val targetNs = 1_030_000_000L  // 30 ms scheduled hold
        val releaseNs = 1_043_000_000L // 13 ms vsync hold
        val renderedNs = 1_050_000_000L // 7 ms panel render

        val breakdown = PresentBreakdown.calculate(
            readyNs = readyNs,
            targetNs = targetNs,
            releaseNs = releaseNs,
            renderedNs = renderedNs,
        )

        assertEquals(30_000L, breakdown.scheduledHoldUs)
        assertEquals(13_000L, breakdown.vsyncHoldUs)
        assertEquals(7_000L, breakdown.panelRenderUs)
        assertEquals(50_000L, breakdown.totalPresentUs)

        // The deconstructed stages must sum up to the total presentation delay
        assertEquals(
            breakdown.totalPresentUs,
            breakdown.scheduledHoldUs + breakdown.vsyncHoldUs + breakdown.panelRenderUs,
        )
    }

    @Test
    fun handlesZeroDelaysGracefully() {
        val nowNs = 2_000_000_000L
        val breakdown = PresentBreakdown.calculate(
            readyNs = nowNs,
            targetNs = nowNs,
            releaseNs = nowNs,
            renderedNs = nowNs,
        )

        assertEquals(0L, breakdown.scheduledHoldUs)
        assertEquals(0L, breakdown.vsyncHoldUs)
        assertEquals(0L, breakdown.panelRenderUs)
        assertEquals(0L, breakdown.totalPresentUs)
    }

    @Test
    fun handlesLateArrivalsWithoutNegativeHold() {
        val readyNs = 3_050_000_000L
        val targetNs = 3_020_000_000L // Frame arrived 30ms past its target slot
        val releaseNs = 3_050_000_000L
        val renderedNs = 3_066_000_000L // 16 ms render

        val breakdown = PresentBreakdown.calculate(
            readyNs = readyNs,
            targetNs = targetNs,
            releaseNs = releaseNs,
            renderedNs = renderedNs,
        )

        assertEquals(0L, breakdown.scheduledHoldUs)
        assertEquals(0L, breakdown.vsyncHoldUs)
        assertEquals(16_000L, breakdown.panelRenderUs)
        assertEquals(16_000L, breakdown.totalPresentUs)
    }
}
