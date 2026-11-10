package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Which frame rates a measured decoder can be asked for, which is the plan's
 * check for 08-M6.
 *
 * The measurement itself is Rust and is tested there; this is the rule the
 * picker follows, and the rule that an unmeasured decoder is not a limit.
 */
class DecodeRateTest {
    @Test
    fun anUnmeasuredDecoderIsOfferedEverything() {
        val rates = listOf(30, 60, 90, 120)
        assertEquals(rates, DecodeRate.offered(rates, null))
        assertEquals(120, DecodeRate.best(rates, null))
    }

    @Test
    fun aMeasuredDecoderIsOfferedOnlyWhatItCanDo() {
        val rates = listOf(30, 60, 90, 120)
        // Measured at 120, so the ceiling is 108: 120 is not offered.
        assertEquals(listOf(30, 60, 90), DecodeRate.offered(rates, 108))
        assertEquals(90, DecodeRate.best(rates, 108))
    }

    @Test
    fun aCeilingAboveEveryRateOffersThemAll() {
        val rates = listOf(30, 60, 90, 120)
        assertEquals(rates, DecodeRate.offered(rates, 240))
        assertEquals(120, DecodeRate.best(rates, 240))
    }

    @Test
    fun aCeilingBelowEveryRateStillOffersTheLowest() {
        val rates = listOf(30, 60, 90, 120)
        // A decoder that measured below every rung still has to stream, at the
        // lowest rung.
        assertEquals(listOf(30), DecodeRate.offered(rates, 20))
        assertEquals(30, DecodeRate.best(rates, 20))
    }

    @Test
    fun noRatesIsNoChoice() {
        assertNull(DecodeRate.best(emptyList(), 108))
        assertEquals(emptyList<Int>(), DecodeRate.offered(emptyList(), 108))
    }

    @Test
    fun theCodecNamesMatchTheSharedBudget() {
        // A codec added to the app without a place in the budget would be
        // measured under the wrong name, or not at all.
        assertEquals(uniffi.oyna_viewer_ffi.DecodeCodecFfi.H264, DecodeBudgetStore.codecOf(VideoCodec.H264))
        assertEquals(uniffi.oyna_viewer_ffi.DecodeCodecFfi.HEVC, DecodeBudgetStore.codecOf(VideoCodec.HEVC))
        assertEquals(uniffi.oyna_viewer_ffi.DecodeCodecFfi.AV1, DecodeBudgetStore.codecOf(VideoCodec.AV1))
    }
}
