package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The A/V anchor only ever delays video (never audio) and only when the
 * measured on-screen offset says audio is late. It moves in bounded steps so a
 * correction cannot produce a visible jump, and it gives the delay back when
 * the audio path recovers.
 */
class AvSyncAnchorTest {

    @Test
    fun convergesFromMinus55ToWithin30ms() {
        val anchor = AvSyncAnchor()
        var offset = -55.0
        repeat(16) {
            val correction = anchor.onSample(offset)
            offset = -55.0 + correction
        }
        assertTrue(
            "expected |offset| <= 30 ms, was $offset (correction ${anchor.correctionMs})",
            kotlin.math.abs(offset) <= 30.0,
        )
        assertTrue("correction must stay bounded, was ${anchor.correctionMs}", anchor.correctionMs <= 40.0)
    }

    @Test
    fun correctionIsBounded() {
        val anchor = AvSyncAnchor(maxCorrectionMs = 30.0, severeMaxCorrectionMs = 30.0)
        repeat(30) { anchor.onSample(-200.0) }
        assertEquals(30.0, anchor.correctionMs, 0.001)
    }

    @Test
    fun smallNoiseDoesNotMoveTheCorrection() {
        val anchor = AvSyncAnchor()
        repeat(30) {
            val raw = if (it % 2 == 0) -22.0 else -16.0
            anchor.onSample(raw + anchor.correctionMs)
        }
        assertTrue(
            "noise must not ratchet the correction, was ${anchor.correctionMs} ms",
            anchor.correctionMs <= 5.0,
        )
    }

    @Test
    fun correctionDecaysWhenAudioIsNoLongerLate() {
        val anchor = AvSyncAnchor()
        repeat(10) { anchor.onSample(-55.0) }
        val built = anchor.correctionMs
        assertTrue("expected a correction to build, was $built", built >= 20.0)
        repeat(20) { anchor.onSample(0.0) }
        assertEquals(0.0, anchor.correctionMs, 0.001)
    }

    @Test
    fun correctionMovesByAtMostTheStepPerSecond() {
        val anchor = AvSyncAnchor(maxStepMs = 5.0)
        val first = anchor.onSample(-55.0)
        assertEquals(5.0, first, 0.001)
        val second = anchor.onSample(-55.0 + first)
        assertEquals(10.0, second, 0.001)
    }

    @Test
    fun ignoresNonFiniteSamples() {
        val anchor = AvSyncAnchor()
        anchor.onSample(-55.0)
        val before = anchor.correctionMs
        anchor.onSample(Double.NaN)
        assertEquals(before, anchor.correctionMs, 0.001)
    }
}
