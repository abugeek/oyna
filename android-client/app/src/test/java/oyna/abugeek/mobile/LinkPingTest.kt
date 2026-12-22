package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Test

/** What the shared grader is told; the grades themselves are tested in Rust. */
class LinkPingTest {
    @Test
    fun aStillScreenMissesNothing() {
        val ping = LinkPing()
        ping.onReply(ping.send(1_000_000), 1_012_000)
        val sample = ping.sample(presented = 1, missed = 0, nowUs = 2_000_000)
        assertEquals(12.0, sample.rttMs, 0.0)
        assertEquals(sample.targetFps, sample.presentedFps, 0.0)
        assertEquals(0.0, sample.longestGapMs, 0.0)
    }

    @Test
    fun lostFramesCountAgainstTheLink() {
        val sample = LinkPing().sample(presented = 20, missed = 40, nowUs = 0)
        assertEquals(60.0, sample.targetFps, 0.0)
        assertEquals(20.0, sample.presentedFps, 0.0)
    }

    @Test
    fun anUnansweredPingIsAStall() {
        val ping = LinkPing()
        val first = ping.send(1_000_000)
        ping.onReply(first, 1_012_000)
        ping.send(2_000_000)
        ping.onReply(first, 2_500_000)
        assertEquals(1_000.0, ping.sample(6, 0, 3_000_000).longestGapMs, 0.0)
    }

    @Test
    fun aHostThatNeverAnswersIsNotCalledSlow() {
        val ping = LinkPing()
        ping.send(1_000_000)
        val sample = ping.sample(1, 0, 9_000_000)
        assertEquals(-1.0, sample.rttMs, 0.0)
        assertEquals(0.0, sample.longestGapMs, 0.0)
    }
}
