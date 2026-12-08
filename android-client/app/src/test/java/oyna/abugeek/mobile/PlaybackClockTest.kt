package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.oyna_viewer_ffi.SessionModeFfi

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

        // Feed a frame that arrives 120 ms late (an outage-sized spike; an
        // isolated 30-40 ms tail is deliberately shown late instead of
        // raising the hold for the following seconds).
        val latePtsUs = basePtsUs + 16_667L
        val lateReadyNs = baseReadyNs + 16_667_000L + 120_000_000L
        clock.videoTargetNanos(latePtsUs, lateReadyNs)

        // The applied jitter delay must have adapted upward to absorb the late arrival
        assertTrue(clock.currentDelayMs >= 100L)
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

    @Test
    fun calmLinkWithIrregularSourceCadenceDoesNotGrow() {
        // Source delivers frames on screen change (e.g. static desktop with irregular gaps),
        // but network transit is constant (transit variation = 0).
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 120_000_000L,
            initialDelayNs = 20_000_000L,
        )
        clock.setFrameRate(30)
        var ptsUs = 1_000_000L
        var readyNs = 2_000_000_000L
        val fixedTransitNs = readyNs - ptsUs * 1_000L

        // Initialize baseline
        clock.videoTargetNanos(ptsUs, readyNs)

        // Irregular gaps in source cadence (static desktop pauses: 33ms, 100ms, 250ms, 16ms, 500ms)
        val gapsMs = longArrayOf(33, 100, 33, 250, 16, 500, 33, 16, 300, 33)
        for (repeat in 1..10) {
            for (gap in gapsMs) {
                ptsUs += gap * 1_000L
                readyNs = ptsUs * 1_000L + fixedTransitNs
                clock.videoTargetNanos(ptsUs, readyNs)
            }
        }

        // Delay must NOT grow above initial delay, and must settle near the calm required target
        assertTrue(
            "Expected delay not to grow with irregular source cadence, was ${clock.currentDelayMs}ms",
            clock.currentDelayMs <= 20L,
        )
    }

    @Test
    fun outageBurstsGrowAndRecover() {
        // Bluetooth/Wi-Fi coexistence pattern: 200ms outage burst every 600ms, then calm.
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 250_000_000L,
            initialDelayNs = 20_000_000L,
        )
        clock.setFrameRate(30)
        var ptsUs = 10_000_000L
        var readyNs = 20_000_000_000L
        val baseTransitNs = readyNs - ptsUs * 1_000L

        // Initial calm frames to settle baseline
        for (i in 1..30) {
            ptsUs += 33_333L
            readyNs = ptsUs * 1_000L + baseTransitNs
            clock.videoTargetNanos(ptsUs, readyNs)
        }

        // Simulate 200ms outage: packets during the 200ms freeze arrive together at +200ms
        val frozenFrames = 6 // 6 * 33.3ms = ~200ms
        val burstArrivalNs = readyNs + 200_000_000L
        for (i in 1..frozenFrames) {
            ptsUs += 33_333L
            // All arrive in a burst at burstArrivalNs
            clock.videoTargetNanos(ptsUs, burstArrivalNs + i * 1_000_000L)
        }

        // Buffer must have grown to absorb the 200ms outage
        val grownDelay = clock.currentDelayMs
        assertTrue(
            "Expected buffer to grow past 100ms during 200ms outage, was ${grownDelay}ms",
            grownDelay >= 100L,
        )

        // Now link returns to calm for 5 seconds (150 frames at 30 fps)
        readyNs = burstArrivalNs + 10_000_000L
        for (i in 1..150) {
            ptsUs += 33_333L
            readyNs += 33_333_333L
            clock.videoTargetNanos(ptsUs, readyNs)
        }

        // Buffer must have safely decayed back down towards calm levels (<= 35ms)
        val recoveredDelay = clock.currentDelayMs
        assertTrue(
            "Expected delay to recover below 35ms after 5s of calm, was ${recoveredDelay}ms",
            recoveredDelay <= 35L,
        )
    }

    @Test
    fun stepChangeInTransitGrowsQuicklyAndDecays() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 20_000_000L,
        )
        clock.setFrameRate(60)
        var ptsUs = 10_000_000L
        var readyNs = 20_000_000_000L
        val baseTransitNs = readyNs - ptsUs * 1_000L

        // Calm baseline for 2 seconds (120 frames)
        for (i in 1..120) {
            ptsUs += 16_667L
            readyNs = ptsUs * 1_000L + baseTransitNs
            clock.videoTargetNanos(ptsUs, readyNs)
        }

        // Step change: transit jumps by +50ms for 1.5 seconds (90 frames)
        for (i in 1..90) {
            ptsUs += 16_667L
            readyNs = ptsUs * 1_000L + baseTransitNs + 50_000_000L
            clock.videoTargetNanos(ptsUs, readyNs)
        }

        // Must adapt upward quickly
        val highDelay = clock.currentDelayMs
        assertTrue("Expected delay to adapt up to at least 50ms, was ${highDelay}ms", highDelay >= 50L)

        // Step change: transit returns to baseline for 4 seconds (240 frames)
        for (i in 1..240) {
            ptsUs += 16_667L
            readyNs = ptsUs * 1_000L + baseTransitNs
            clock.videoTargetNanos(ptsUs, readyNs)
        }

        // Must decay back towards baseline
        val decayedDelay = clock.currentDelayMs
        assertTrue("Expected delay to decay below 30ms, was ${decayedDelay}ms", decayedDelay <= 30L)
    }

    @Test
    fun staticDesktopCadenceWithTransitTailsDoesNotInflateTarget() {
        // Measured on the Honor phone: the host re-encodes a static desktop at
        // ~25-28 fps (ptsgap 35-40 ms) and transit varies by 0-25 ms, with an
        // occasional 60 ms tail. The hold must follow the spread, not the
        // distance from the single fastest frame in the window.
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 35_000_000L,
        )
        clock.setFrameRate(60)
        clock.setSourceFrameRate(28)
        var ptsUs = 10_000_000L
        val firstReadyNs = 2_000_000_000L
        val baseTransitNs = firstReadyNs - ptsUs * 1_000L
        var seed = 0x1357L
        fun nextExcessNs(): Long {
            seed = (seed * 1_103_515_245L + 12_345L) and 0x7FFF_FFFFL
            val roll = seed % 100
            return when {
                roll < 70 -> (seed % 12) * 1_000_000L
                roll < 95 -> (12 + seed % 14) * 1_000_000L
                else -> (40 + seed % 21) * 1_000_000L
            }
        }
        var schedTotal = 0L
        var schedFrames = 0L
        for (i in 0 until 28 * 60) {
            ptsUs += 35_700L
            val excess = if (i % 280 == 0) 0L else nextExcessNs()
            val arrival = ptsUs * 1_000L + baseTransitNs + excess
            val ready = arrival + 13_000_000L
            val target = clock.videoTargetNanos(ptsUs, ready, arrival)
            if (i >= 28 * 5) {
                schedTotal += (target - ready).coerceAtLeast(0L) / 1_000_000L
                schedFrames++
            }
        }
        val averageSched = schedTotal / schedFrames
        assertTrue(
            "static desktop scheduled hold must stay bounded, was $averageSched ms " +
                "(jb=${clock.currentDelayMs} p90=${clock.p90ExcessMs} req=${clock.requiredDelayMs})",
            averageSched <= 45L,
        )
    }

    @Test
    fun motionWithOccasionalTailDoesNotClampAtCeiling() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 35_000_000L,
        )
        clock.setFrameRate(60)
        clock.setSourceFrameRate(28)
        var ptsUs = 10_000_000L
        val firstReadyNs = 2_000_000_000L
        val baseTransitNs = firstReadyNs - ptsUs * 1_000L
        var seed = 0x2468L
        var schedTotal = 0L
        var schedFrames = 0L
        for (i in 0 until 28 * 60) {
            ptsUs += 35_700L
            seed = (seed * 1_103_515_245L + 12_345L) and 0x7FFF_FFFFL
            val excess = when {
                i % 84 == 0 -> 100L * 1_000_000L
                seed % 100 < 80 -> (seed % 10) * 1_000_000L
                else -> (10 + seed % 20) * 1_000_000L
            }
            val arrival = ptsUs * 1_000L + baseTransitNs + excess
            val ready = arrival + 13_000_000L
            val target = clock.videoTargetNanos(ptsUs, ready, arrival)
            if (i >= 28 * 5) {
                schedTotal += (target - ready).coerceAtLeast(0L) / 1_000_000L
                schedFrames++
            }
        }
        val averageSched = schedTotal / schedFrames
        assertTrue(
            "isolated tails must not clamp the hold at the ceiling, was ${clock.currentDelayMs} ms " +
                "(average scheduled hold $averageSched ms)",
            averageSched <= 40L && clock.currentDelayMs <= 80L,
        )
    }

    @Test
    fun repeatedOutagesKeepHoldAndRecoverAfterwards() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 250_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.setFrameRate(60)
        clock.setSourceFrameRate(28)
        var ptsUs = 10_000_000L
        val firstReadyNs = 2_000_000_000L
        val baseTransitNs = firstReadyNs - ptsUs * 1_000L
        var now = 0L
        var maxHold = 0L
        // Ten seconds of the BT coexistence pattern: 200 ms outage every 600 ms.
        for (i in 0 until 28 * 10) {
            ptsUs += 35_700L
            now += 35_700_000L
            val inBurst = now % 600_000_000L < 200_000_000L
            val excess = if (inBurst) 200L * 1_000_000L else 4L * 1_000_000L
            val arrival = ptsUs * 1_000L + baseTransitNs + excess
            val ready = arrival + 13_000_000L
            val target = clock.videoTargetNanos(ptsUs, ready, arrival)
            if (i > 28 * 2) maxHold = maxOf(maxHold, (target - ready) / 1_000_000L)
        }
        assertTrue("hold must absorb the outage, peaked at $maxHold ms", maxHold >= 150L)
        // Bluetooth off: five seconds of calm.
        var lastHold = 0L
        for (i in 0 until 28 * 5) {
            ptsUs += 35_700L
            val arrival = ptsUs * 1_000L + baseTransitNs + 4_000_000L
            val ready = arrival + 13_000_000L
            val target = clock.videoTargetNanos(ptsUs, ready, arrival)
            lastHold = (target - ready).coerceAtLeast(0L) / 1_000_000L
        }
        assertTrue(
            "hold must recover after the outages stop, was $lastHold ms " +
                "(jb=${clock.currentDelayMs})",
            lastHold <= 35L,
        )
    }

    @Test
    fun decodeStallDoesNotLookLikeNetworkJitter() {
        val steady = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 25_000_000L,
        )
        val stalling = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 25_000_000L,
        )
        steady.setFrameRate(60)
        stalling.setFrameRate(60)
        var ptsUs = 10_000_000L
        var seed = 0x5A5AL
        for (i in 0 until 30 * 10) {
            ptsUs += 33_333L
            seed = (seed * 1_103_515_245L + 12_345L) and 0x7FFF_FFFFL
            val excess = (seed % 8) * 1_000_000L
            val arrival = ptsUs * 1_000L + 2_000_000_000L + excess
            steady.videoTargetNanos(ptsUs, arrival + 12_000_000L, arrival)
            // Decoder output jitters between 10 and 50 ms while the network
            // arrival trace is identical.
            val decode = 10_000_000L + (seed % 40) * 1_000_000L
            stalling.videoTargetNanos(ptsUs, arrival + decode, arrival)
        }
        assertEquals(
            "decoder stalls must not raise the network hold",
            steady.currentDelayMs,
            stalling.currentDelayMs,
        )
    }

    @Test
    fun arrivalOutageGrowsHoldImmediately() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 250_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.setFrameRate(60)
        var ptsUs = 10_000_000L
        for (i in 0 until 30) {
            ptsUs += 16_667L
            val arrival = ptsUs * 1_000L + 2_000_000_000L + 4_000_000L
            clock.videoTargetNanos(ptsUs, arrival + 13_000_000L, arrival)
        }
        ptsUs += 16_667L
        val burstArrival = ptsUs * 1_000L + 2_000_000_000L + 204_000_000L
        clock.videoTargetNanos(ptsUs, burstArrival + 13_000_000L, burstArrival)
        assertTrue(
            "a 200 ms network outage must grow the hold at once, was ${clock.currentDelayMs} ms",
            clock.currentDelayMs >= 150L,
        )
    }

    @Test
    fun avAnchorDelaysVideoOnly() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 25_000_000L,
            avAnchorEnabled = true,
        )
        clock.setFrameRate(60)
        val ptsUs = 10_000_000L
        val arrivedNs = 2_000_000_000L
        repeat(10) { clock.onAvOffsetSample(-55.0) }
        val video = clock.videoTargetNanos(ptsUs, arrivedNs + 13_000_000L, arrivedNs)
        val audio = clock.audioTargetNanos(ptsUs, arrivedNs)
        val separationMs = (video - audio) / 1_000_000L
        assertTrue(
            "video must wait for late audio by the correction, was $separationMs ms",
            separationMs >= 20L,
        )
        assertTrue(
            "correction must be bounded, was ${clock.avCorrectionMs} ms",
            clock.avCorrectionMs <= 40L,
        )
    }

    @Test
    fun avAnchorIsOffByDefault() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.setFrameRate(60)
        repeat(10) { clock.onAvOffsetSample(-90.0) }
        val arrivedNs = 2_000_000_000L
        val video = clock.videoTargetNanos(10_000_000L, arrivedNs + 13_000_000L, arrivedNs)
        val audio = clock.audioTargetNanos(10_000_000L, arrivedNs)
        assertEquals(0L, clock.avCorrectionMs)
        assertEquals(video, audio)
    }

    @Test
    fun avCorrectionIsReleasedWhenAudioStops() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 25_000_000L,
            avAnchorEnabled = true,
        )
        clock.setFrameRate(60)
        var ptsUs = 10_000_000L
        var arrival = 2_000_000_000L
        repeat(10) { clock.onAvOffsetSample(-55.0, arrival) }
        assertTrue("correction should build, was ${clock.avCorrectionMs}", clock.avCorrectionMs > 0L)
        repeat(20) {
            ptsUs += 33_333L
            arrival += 2_000_000_000L
            clock.videoTargetNanos(ptsUs, arrival + 13_000_000L, arrival)
        }
        assertEquals(0L, clock.avCorrectionMs)
    }

    @Test
    fun diagnosticReportingProvidesTargetReasonWithoutAllocations() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 120_000_000L,
            initialDelayNs = 20_000_000L,
        )
        clock.setFrameRate(60)
        val ptsUs = 1_000_000L
        val readyNs = 2_000_000_000L
        clock.videoTargetNanos(ptsUs, readyNs)

        val diag = clock.diagnosticSummary()
        assertTrue("Diagnostic summary must contain jb target: $diag", diag.contains("jb="))
        assertTrue("Diagnostic summary must contain reason: $diag", diag.contains("why="))
    }

    @Test
    fun gameModeHoldsTwoFramesOfAudio() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.mode = SessionModeFfi.GAME
        val ptsUs = 1_000_000L
        val receivedNs = 5_000_000_000L

        val target = clock.audioTargetNanos(ptsUs, receivedNs, 10_000L)

        // Two 10 ms frames and no measured jitter yet: 20 ms after arrival.
        assertEquals(receivedNs + 20_000_000L, target)
        assertEquals(20L, clock.audioTargetMs)
    }

    @Test
    fun deskModeKeepsItsOwnAudioTarget() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.mode = SessionModeFfi.DESK
        val ptsUs = 1_000_000L
        val receivedNs = 5_000_000_000L

        val target = clock.audioTargetNanos(ptsUs, receivedNs, 20_000L)

        // Desk mode is unchanged: the video-derived hold, not the game rule.
        assertEquals(receivedNs + 25_000_000L, target)
        assertEquals(25L, clock.audioTargetMs)
    }

    @Test
    fun aJitteryGameLinkHoldsMoreAudio() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.mode = SessionModeFfi.GAME
        val base = 5_000_000_000L
        // Twenty calm 10 ms packets, then twenty that each arrive 9 ms late.
        for (index in 0 until 20) {
            clock.audioTargetNanos(index * 10_000L, base + index * 10_000_000L, 10_000L)
        }
        for (index in 20 until 40) {
            clock.audioTargetNanos(
                index * 10_000L,
                base + index * 10_000_000L + 9_000_000L,
                10_000L,
            )
        }

        assertEquals(9L, clock.audioJitterP95Ms)
        // Two 10 ms frames plus the 9 ms p95.
        assertEquals(29L, clock.audioTargetMs)
    }

    @Test
    fun aBadGameLinkIsCappedAtFortyMilliseconds() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.mode = SessionModeFfi.GAME
        val base = 5_000_000_000L
        // Calm first, so the baseline is the calm path, then a 60 ms outage.
        for (index in 0 until 20) {
            clock.audioTargetNanos(index * 10_000L, base + index * 10_000_000L, 10_000L)
        }
        for (index in 20 until 40) {
            clock.audioTargetNanos(
                index * 10_000L,
                base + index * 10_000_000L + 60_000_000L,
                10_000L,
            )
        }

        assertEquals(40L, clock.audioTargetMs)
    }

    @Test
    fun switchingModeChangesTheAudioTargetWithoutAReset() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        val ptsUs = 1_000_000L
        val receivedNs = 5_000_000_000L
        clock.mode = SessionModeFfi.DESK
        assertEquals(receivedNs + 25_000_000L, clock.audioTargetNanos(ptsUs, receivedNs, 10_000L))

        clock.mode = SessionModeFfi.GAME
        assertEquals(receivedNs + 20_000_000L, clock.audioTargetNanos(ptsUs, receivedNs, 10_000L))
    }

    @Test
    fun gameModeNeverDelaysTheVideo() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.setFrameRate(60)
        val ptsUs = 1_000_000L
        val arrivedNs = 5_000_000_000L
        clock.mode = SessionModeFfi.DESK
        val deskVideo = clock.videoTargetNanos(ptsUs, arrivedNs)
        clock.mode = SessionModeFfi.GAME
        val gameVideo = clock.videoTargetNanos(ptsUs, arrivedNs)

        // The mode moves the audio target, never the picture.
        assertEquals(deskVideo, gameVideo)
    }

    @Test
    fun deskModeAudioFloorPreventsPastTargetsWhenAudioTrailsVideo() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 100_000_000L,
            initialDelayNs = 25_000_000L,
        )
        clock.setFrameRate(60)
        clock.mode = SessionModeFfi.DESK
        val ptsUs = 1_000_000L
        val videoArrivedNs = 5_000_000_000L
        clock.videoTargetNanos(ptsUs, videoArrivedNs + 10_000_000L, videoArrivedNs)

        // WASAPI loopback audio often arrives ~35 ms later than video for the
        // same PTS. Audio must still be scheduled ahead of its arrival so
        // AudioPlayer does not see negative targets and drop live packets.
        val audioArrivedNs = videoArrivedNs + 35_000_000L
        val audioTarget = clock.audioTargetNanos(ptsUs, audioArrivedNs, 20_000L)
        assertTrue(
            "expected audio target at least 15 ms ahead of arrival, was ${(audioTarget - audioArrivedNs) / 1_000_000L} ms",
            audioTarget - audioArrivedNs >= 15_000_000L,
        )
    }

    @Test
    fun audioTimelineRecoversImmediatelyAfterLongPauseOrRouteToggle() {
        val clock = PlaybackClock(
            minDelayNs = 8_000_000L,
            maxDelayNs = 150_000_000L,
            initialDelayNs = 35_000_000L,
        )
        clock.setFrameRate(60)
        clock.mode = SessionModeFfi.DESK
        val startNs = 10_000_000_000L
        clock.videoTargetNanos(1_000_000L, startNs + 10_000_000L, startNs)
        clock.audioTargetNanos(1_000_000L, startNs + 15_000_000L, 20_000L)

        // Simulate a 55-second pause/discontinuity on the audio timeline:
        // wall clock jumped +55 s while an older PTS or newly re-anchored PTS arrives.
        val resumedNs = startNs + 55_000_000_000L
        clock.videoTargetNanos(56_000_000L, resumedNs + 10_000_000L, resumedNs)
        val target = clock.audioTargetNanos(1_020_000L, resumedNs + 15_000_000L, 20_000L)

        // Audio must auto-reset its baseline instead of scheduling 55 seconds in the past!
        val leadMs = (target - (resumedNs + 15_000_000L)) / 1_000_000L
        assertTrue(
            "expected immediate live audio target after discontinuity, got lead=${leadMs}ms",
            leadMs in 0L..250L,
        )
    }
}
