package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Scripted arrival traces for the jitter estimator and the playout-hold
 * controller. These are the same traces the real device produces: a source
 * that renders slower than the negotiated rate (a static desktop re-encodes at
 * ~25 fps), a calm link with occasional transit tails, and the 2.4 GHz
 * Bluetooth coexistence pattern (a ~200 ms outage every ~600 ms).
 */
class JitterTargetTest {

    private val ms = 1_000_000L

    @Test
    fun estimatorReportsNinetyPercentile() {
        val estimator = TransitJitterEstimator(windowFrames = 200)
        for (value in 0 until 100) estimator.add(value * ms)
        val p90 = estimator.percentile(0.90)
        assertTrue("p90 must be about 89 ms, was $p90", p90 in 88 * ms..91 * ms)
    }

    @Test
    fun estimatorWindowForgetsOldSpikes() {
        val estimator = TransitJitterEstimator(windowFrames = 20)
        repeat(20) { estimator.add(80 * ms) }
        repeat(20) { estimator.add(1 * ms) }
        assertEquals(1 * ms, estimator.percentile(0.90))
    }

    @Test
    fun baselineIgnoresOneFastSecond() {
        val baseline = TransitBaseline(seconds = 10)
        var now = 0L
        // Nine seconds at 100 ms transit, one lucky second at 0 ms.
        for (second in 0 until 10) {
            val transit = if (second == 4) 0L else 100 * ms
            repeat(25) {
                baseline.observe(transit, now)
                now += 40 * ms
            }
            now = (second + 1) * 1_000 * ms
        }
        val value = baseline.value ?: 0L
        assertTrue("one fast second must not become the floor, was ${value / ms} ms", value >= 50 * ms)
    }

    @Test
    fun baselineTracksSlowDrift() {
        val baseline = TransitBaseline(seconds = 10)
        var now = 0L
        for (second in 0 until 12) {
            val transit = (100 + second * 10) * ms
            repeat(25) {
                baseline.observe(transit, now)
                now += 40 * ms
            }
            now = (second + 1) * 1_000 * ms
        }
        val value = baseline.value ?: 0L
        assertTrue("baseline must follow a slow rise, was ${value / ms} ms", value >= 125 * ms)
    }

    @Test
    fun controllerDoesNotRatchetOnPeriodicTail() {
        val controller = JitterTargetController(
            initialNs = 35 * ms,
            minNs = 8 * ms,
            maxNs = 150 * ms,
            leadNs = 8 * ms,
            marginNs = 3 * ms,
        )
        val required = 25 * ms
        var applied = 35 * ms
        var now = 0L
        repeat(60 * 30) { frame ->
            val excess = if (frame % 10 == 0) 30 * ms else 5 * ms
            applied = controller.onFrame(excess, required, now)
            now += 33 * ms
        }
        assertTrue("periodic tails must not ratchet to the ceiling, was ${applied / ms} ms", applied <= 50 * ms)
        assertTrue("hold must stay above the required floor, was ${applied / ms} ms", applied >= required)
    }

    @Test
    fun controllerGrowsImmediatelyOnOutage() {
        val controller = JitterTargetController(
            initialNs = 20 * ms,
            minNs = 8 * ms,
            maxNs = 250 * ms,
            leadNs = 8 * ms,
            marginNs = 3 * ms,
        )
        val applied = controller.onFrame(excessNs = 200 * ms, requiredNs = 20 * ms, nowNs = 1_000 * ms)
        assertTrue("a 200 ms outage must grow the hold at once, was ${applied / ms} ms", applied >= 200 * ms)
    }

    @Test
    fun controllerDecaysToRequiredAfterCalm() {
        val controller = JitterTargetController(
            initialNs = 200 * ms,
            minNs = 8 * ms,
            maxNs = 250 * ms,
            leadNs = 8 * ms,
            marginNs = 3 * ms,
        )
        var now = 0L
        repeat(5 * 30) {
            controller.onFrame(excessNs = 5 * ms, requiredNs = 20 * ms, nowNs = now)
            now += 33 * ms
        }
        val applied = controller.onFrame(5 * ms, 20 * ms, now)
        assertTrue("hold must decay to the floor within 5 s, was ${applied / ms} ms", applied <= 25 * ms)
    }

    @Test
    fun controllerRespectsCeiling() {
        val controller = JitterTargetController(
            initialNs = 20 * ms,
            minNs = 8 * ms,
            maxNs = 150 * ms,
            leadNs = 8 * ms,
            marginNs = 3 * ms,
        )
        val applied = controller.onFrame(excessNs = 400 * ms, requiredNs = 20 * ms, nowNs = 0L)
        assertEquals(150 * ms, applied)
    }

    @Test
    fun controllerKeepsBufferUpDuringBluetoothOutages() {
        val controller = JitterTargetController(
            initialNs = 25 * ms,
            minNs = 8 * ms,
            maxNs = 250 * ms,
            leadNs = 8 * ms,
            marginNs = 3 * ms,
        )
        var now = 0L
        var applied = 25 * ms
        repeat(10 * 30) { frame ->
            // 200 ms of frames delivered in a burst every 600 ms, then calm.
            val inBurst = (now % 600 * ms) < 200 * ms
            val excess = if (inBurst) 200 * ms else 5 * ms
            applied = controller.onFrame(excess, requiredNs = 200 * ms, nowNs = now)
            now += 33 * ms
            if (frame > 30) {
                assertTrue(
                    "buffer must stay up through the outage pattern, was ${applied / ms} ms",
                    applied >= 150 * ms,
                )
            }
        }
    }
}
