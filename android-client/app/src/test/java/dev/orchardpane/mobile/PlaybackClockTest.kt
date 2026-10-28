package dev.orchardpane.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PlaybackClockTest {

    @Test
    fun initialDelayIsCoercedWithinBounds() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 80_000_000L,
            initialDelayNs = 20_000_000L,
        )
        clock.setFrameRate(60)
        assertEquals(20L, clock.currentDelayMs)
    }

    @Test
    fun adaptsUpwardWhenFrameIsLate() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 120_000_000L,
            initialDelayNs = 20_000_000L,
        )
        clock.setFrameRate(60)
        val basePtsUs = 1_000_000L
        val baseReadyNs = 2_000_000_000L

        // Feed an initial frame to anchor baseline
        clock.videoTargetNanos(basePtsUs, baseReadyNs)

        // Feed a frame that arrives 40ms late
        val latePtsUs = basePtsUs + 16_667L
        val lateReadyNs = baseReadyNs + 16_667_000L + 40_000_000L
        clock.videoTargetNanos(latePtsUs, lateReadyNs)

        // The applied jitter delay must have adapted upward to absorb the late arrival
        assertTrue(clock.currentDelayMs >= 40L)
    }

    @Test
    fun audioSharesVideoOffsetOnSameTimeline() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.setFrameRate(60)
        val ptsUs = 500_000L
        val nowNs = 1_500_000_000L

        val videoTarget = clock.videoTargetNanos(ptsUs, nowNs)
        val audioTarget = clock.audioTargetNanos(ptsUs, nowNs)

        // On the same timeline, audio playout target matches video target for lip sync
        assertEquals(videoTarget, audioTarget)
    }

    @Test
    fun adaptsDownwardWhenLinkStaysCalm() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 120_000_000L,
            initialDelayNs = 50_000_000L,
        )
        clock.setFrameRate(60)
        var ptsUs = 10_000_000L
        var readyNs = 20_000_000_000L

        // Initialize baseline
        clock.videoTargetNanos(ptsUs, readyNs)

        // Simulate 4 seconds of calm arrivals with zero jitter (240 frames at 60 fps)
        for (i in 1..240) {
            ptsUs += 16_667L
            readyNs += 16_667_000L
            clock.videoTargetNanos(ptsUs, readyNs)
        }

        // Delay should have shrunk down towards required baseline
        assertTrue(
            "Expected delay to shrink below 50ms, was ${clock.currentDelayMs}ms",
            clock.currentDelayMs < 50L,
        )
    }

    @Test
    fun adaptsDownwardAt30FpsFrom35Ms() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 120_000_000L,
            initialDelayNs = 35_000_000L,
        )
        clock.setFrameRate(30)
        var ptsUs = 10_000_000L
        var readyNs = 20_000_000_000L

        // Initialize baseline
        clock.videoTargetNanos(ptsUs, readyNs)

        // Simulate 5 seconds of calm arrivals with zero jitter (150 frames at 30 fps, 33.3ms interval)
        for (i in 1..150) {
            ptsUs += 33_333L
            readyNs += 33_333_333L
            clock.videoTargetNanos(ptsUs, readyNs)
        }

        // Delay should have shrunk down below 35ms towards required baseline
        assertTrue(
            "Expected delay at 30fps to shrink below 35ms, was ${clock.currentDelayMs}ms",
            clock.currentDelayMs < 35L,
        )
    }
}
