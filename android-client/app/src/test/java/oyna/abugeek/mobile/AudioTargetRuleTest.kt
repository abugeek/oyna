package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.oyna_viewer_ffi.SessionModeFfi

/**
 * The audio playout target per mode (plan 12 M2).
 *
 * The same recorded trace and the same numbers are asserted in
 * `crates/viewer/src/audio_target.rs`, so the Kotlin mirror and the Rust rule
 * cannot drift apart silently.
 */
class AudioTargetRuleTest {

    /**
     * A recorded arrival trace: 10 ms Opus frames over a 2.4 GHz link with a
     * burst of retries in the middle. Each value is the packet's transit above
     * the session baseline, in microseconds.
     */
    private val recordedTraceUs = intArrayOf(
        400, 900, 300, 1_100, 600, 200, 800, 500, 1_000, 700, 300, 900, 400, 1_200, 600, 200, 700,
        500, 900, 300, 1_000, 800, 400, 600, 1_100, 500, 300, 900, 700, 200, 800, 600, 1_000, 400,
        900, 500, 300, 700, 1_100, 600, 8_000, 9_500, 11_000, 12_500, 14_000, 13_000, 10_500,
        9_000, 8_500, 11_500, 12_000, 13_500, 10_000, 9_500, 8_000, 700, 500, 900, 400, 1_000,
    )

    /** The p95 of [recordedTraceUs], as the Rust test asserts it. */
    private val recordedP95Us = 12_000L

    @Test
    fun deskModeKeepsItsOwnTarget() {
        assertEquals(
            50L,
            AudioTargetRule.targetMs(SessionModeFfi.DESK, 50L, 10_000L, recordedP95Us),
        )
    }

    @Test
    fun aCalmLinkGetsTwoFramesPlusItsJitter() {
        // 10 ms frames and 1 ms of jitter: 20 + 1.
        assertEquals(
            21L,
            AudioTargetRule.targetMs(SessionModeFfi.GAME, 50L, 10_000L, 1_000L),
        )
    }

    @Test
    fun aLinkWithNoJitterAtAllStillGetsTheFloor() {
        // 5 ms frames and no jitter would be 10 ms, below the floor.
        assertEquals(
            AudioTargetRule.GAME_FLOOR_MS,
            AudioTargetRule.targetMs(SessionModeFfi.GAME, 50L, 5_000L, 0L),
        )
    }

    @Test
    fun theRecordedBurstRaisesTheTargetByItsP95() {
        // 2 x 10 ms frames + a p95 of 12 ms.
        assertEquals(
            32L,
            AudioTargetRule.targetMs(SessionModeFfi.GAME, 50L, 10_000L, recordedP95Us),
        )
    }

    @Test
    fun aBadLinkIsCappedAtTheCeiling() {
        // 20 ms frames and 40 ms of jitter would be 80 ms; the cap is 40.
        assertEquals(
            AudioTargetRule.GAME_CEILING_MS,
            AudioTargetRule.targetMs(SessionModeFfi.GAME, 50L, 20_000L, 40_000L),
        )
    }

    @Test
    fun tenMillisecondFramesHoldLessThanTwenty() {
        val ten = AudioTargetRule.targetMs(SessionModeFfi.GAME, 50L, 10_000L, recordedP95Us)
        val twenty = AudioTargetRule.targetMs(SessionModeFfi.GAME, 50L, 20_000L, recordedP95Us)
        assertTrue("10 ms frames must hold less than 20 ms frames", ten < twenty)
    }

    @Test
    fun theRecordedTraceHasTheP95TheRustTestAsserts() {
        // The trace is the shared vector; if the estimator and the Rust window
        // disagree about its p95, the two rules have drifted.
        val estimator = TransitJitterEstimator(200, 1_000_000L)
        for (excess in recordedTraceUs) {
            estimator.add(excess.toLong() * 1_000L)
        }
        assertEquals(recordedP95Us, estimator.percentile(AudioTargetRule.JITTER_PERCENTILE) / 1_000L)
    }
}
