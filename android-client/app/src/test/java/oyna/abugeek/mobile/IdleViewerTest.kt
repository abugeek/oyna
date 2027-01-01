package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class IdleViewerTest {
    @Test fun quietUdpStillWakesImmediatelyForTrafficAndRepairs() {
        assertEquals(3, UdpPoll.timeoutMs(false, 500_000_000L, false))
        assertEquals(3, UdpPoll.timeoutMs(true, 149_999_999L, false))
        assertEquals(25, UdpPoll.timeoutMs(true, 150_000_000L, false))
        assertEquals(3, UdpPoll.timeoutMs(true, 180_000_000L, true))
        assertEquals(3, UdpPoll.timeoutMs(true, 0, false))
    }

    @Test fun onlyTheFirstInputAfterIdleRequestsAnotherVsyncCallback() {
        val sampling = VsyncSampling(0)
        assertTrue(sampling.continueSampling(249_999_999L))
        assertFalse(sampling.continueSampling(250_000_000L))
        assertTrue(sampling.onInput(1_000_000_000L))
        assertFalse(sampling.onInput(1_200_000_000L))
        assertTrue(sampling.continueSampling(1_300_000_000L))
        assertFalse(sampling.continueSampling(1_450_000_000L))
        assertTrue(sampling.onInput(2_000_000_000L))
    }

    @Test fun aRecentSubmissionKeepsTheExistingCallbackAlive() {
        val sampling = VsyncSampling(0)
        assertFalse(sampling.onInput(400_000_000L))
        assertTrue(sampling.continueSampling(400_000_001L))
    }

    @Test fun noMouseRepeatsInsideEitherDeadZone() {
        assertFalse(gamepadPointerActive(-0.18f, 0.18f))
        assertTrue(gamepadPointerActive(0.19f, 0f))
        assertTrue(gamepadPointerActive(0f, -0.19f))
        assertFalse(gamepadScrollActive(-0.25f))
        assertTrue(gamepadScrollActive(0.26f))
    }
}
