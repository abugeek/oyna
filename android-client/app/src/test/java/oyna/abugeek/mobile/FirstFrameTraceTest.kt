package oyna.abugeek.mobile

import org.junit.Assert.*
import org.junit.Test

class FirstFrameTraceTest {
    @Test fun codecSetupCanRaceLayoutWithoutChangingThePresentationClock() {
        val trace = FirstFrameTrace(0, 2_000_000, linkTapNs = 1_000_000)
        trace.negotiated(3_000_000)
        assertNull(trace.codecTimings(4_000_000, 8_000_000, 9_000_000))
        trace.surfaceReady(7_000_000)
        assertEquals("oyna_codec_ready dispatch_us=1000 acquire_us=1000 ready_us=8000",
            trace.codecTimings(4_000_000, 8_000_000, 9_000_000))
        assertNull(trace.codecTimings(2_000_000, 8_000_000, 9_000_000))
        assertNull(trace.codecTimings(4_000_000, 6_000_000, 9_000_000))
        assertNull(trace.codecTimings(4_000_000, 8_000_000, 7_000_000))
        assertTrue(trace.pending)
        assertNull(trace.presented(10_000_000, false))
    }

    @Test fun codecAcquisitionStartsAfterTheLaterPrerequisite() {
        val trace = FirstFrameTrace(1_000_000, 2_000_000)
        trace.surfaceReady(3_000_000)
        assertNull(trace.codecTimings(6_000_000, 7_000_000, 9_000_000))
        trace.negotiated(6_000_000)
        assertEquals("oyna_codec_ready dispatch_us=0 acquire_us=1000 ready_us=8000",
            trace.codecTimings(6_000_000, 7_000_000, 9_000_000))
    }

    @Test fun stagingOverlapsLayoutButReadinessRequiresTheRealSurface() {
        val trace = FirstFrameTrace(1_000_000, 2_000_000)
        trace.negotiated(3_000_000)
        trace.surfaceReady(7_000_000)
        assertEquals("oyna_codec_ready dispatch_us=1000 acquire_us=0 ready_us=8000",
            trace.codecTimings(4_000_000, 5_000_000, 9_000_000, staged = true))
        assertNull(trace.codecTimings(4_000_000, 5_000_000, 6_000_000, staged = true))
        assertNull(trace.codecTimings(4_000_000, 3_000_000, 9_000_000, staged = true))
    }

    @Test fun activityDurationsUseTheFirstEventsOnTheTapClock() {
        val trace = FirstFrameTrace(1_000_000, 3_000_000)
        trace.contentReady(6_000_000)
        trace.contentReady(7_000_000)
        trace.resumed(8_000_000)
        assertNull(trace.activityTimings())
        trace.resumed(10_000_000)
        trace.surfaceReady(12_000_000)
        assertEquals("oyna_activity launch_us=2000 content_us=3000 resume_us=2000 layout_us=4000",
            trace.activityTimings())
        assertEquals(11_000L, trace.surfaceUs())
        assertTrue(trace.pending)
    }

    @Test fun incompleteOrReorderedActivityEventsDoNotReportDurations() {
        val trace = FirstFrameTrace(0, 2_000_000)
        trace.surfaceReady(3_000_000)
        assertNull(trace.activityTimings())
        trace.contentReady(2_000_000)
        trace.resumed(4_000_000)
        assertNull(trace.activityTimings())
    }

    @Test fun firstSurfaceUsesTheTapOriginAndIsNotAPresentation() {
        val trace = FirstFrameTrace(0, 2_000_000, linkTapNs = 1_000_000)
        assertEquals(0L, trace.surfaceUs())
        trace.surfaceReady(5_000_000)
        trace.surfaceReady(8_000_000)
        assertEquals(4_000L, trace.surfaceUs())
        assertTrue(trace.pending)
    }

    @Test fun onlyAnUnpresentedRecentPictureCanDelayControls() {
        val trace = FirstFrameTrace(0, 1_000_000)
        assertFalse(trace.pictureInFlight(5_000_000))
        assertTrue(trace.waitingForVideo())
        trace.received(10_000_000)
        assertFalse(trace.waitingForVideo())
        assertFalse(trace.pictureInFlight(9_999_999))
        assertTrue(trace.pictureInFlight(10_000_000))
        trace.received(90_000_000)
        assertTrue(trace.pictureInFlight(109_999_999))
        assertFalse(trace.pictureInFlight(110_000_000))
        trace.ready(110_000_000)
        assertTrue(trace.pending)
    }

    @Test fun renderEndsTheGracePeriod() {
        val trace = FirstFrameTrace(0, 1_000_000)
        trace.received(2_000_000)
        trace.ready(3_000_000)
        assertTrue(trace.pictureInFlight(3_000_000))
        trace.presented(4_000_000, false)
        assertFalse(trace.pictureInFlight(4_000_001))
    }

    @Test fun linkConfirmationIncludesLaunchWithoutCountingAsACard() {
        val trace = FirstFrameTrace(0, 2_000_000, linkTapNs = 1_000_000)
        trace.opening(3_000_000)
        trace.negotiated(4_000_000)
        trace.received(5_000_000)
        trace.ready(6_000_000)
        assertEquals("oyna_startup platform=android origin=link endpoint=surface " +
            "open_us=2000 stream_us=3000 video_us=4000 decoded_us=5000 first_us=6000",
            trace.presented(7_000_000, false))
    }

    @Test fun includesActivityLaunchAndIgnoresStaleCallbacks() {
        val trace = FirstFrameTrace(1_000_000, 2_000_000)
        trace.opening(3_000_000)
        trace.negotiated(8_000_000)
        trace.negotiated(9_000_000)
        trace.received(10_000_000)
        assertNull(trace.presented(10_000_001, true))
        trace.ready(11_000_000)
        assertNull(trace.presented(10_999_999, false))
        assertEquals("oyna_startup platform=android origin=card endpoint=surface " +
            "open_us=2000 stream_us=7000 video_us=9000 decoded_us=10000 first_us=15000",
            trace.presented(16_000_000, false))
        assertFalse(trace.pending)
        assertNull(trace.presented(20_000_000, false))
    }

    @Test fun externalLaunchDoesNotReportATap() {
        val trace = FirstFrameTrace(Long.MAX_VALUE, 1_000_000)
        trace.opening(1_100_000)
        trace.negotiated(1_200_000)
        trace.received(1_300_000)
        trace.ready(1_400_000)
        val line = trace.presented(1_500_000, true)!!
        assertTrue(line.contains("origin=activity endpoint=texture"))
        assertTrue(line.endsWith("first_us=500"))
    }
}
