package dev.orchardpane.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

class LatencyMetricsTest {

    @Test
    fun bucketIndexAndUpperBoundsMatchRust() {
        val testCases = listOf(
            TestCase(0L, 1, 2L),
            TestCase(1L, 1, 2L),
            TestCase(2L, 2, 3L),
            TestCase(7L, 7, 8L),
            TestCase(8L, 8, 8L),
            TestCase(9L, 9, 9L),
            TestCase(15L, 15, 15L),
            TestCase(16L, 16, 17L),
            TestCase(17L, 16, 17L),
            TestCase(18L, 17, 19L),
            TestCase(999L, 63, 1023L),
            TestCase(1000L, 63, 1023L),
            TestCase(1050L, 64, 1151L),
            TestCase(1100L, 64, 1151L),
            TestCase(5000L, 81, 5119L),
            TestCase(100_000L, 116, 106495L),
            TestCase(1_000_000L, 143, 1048575L),
            TestCase(0xFFFFFFFFL, 191, 67108863L),
        )

        for (tc in testCases) {
            val idx = LatencyBucketMath.bucketIndex(tc.value)
            assertEquals("Index mismatch for ${tc.value}", tc.expectedIndex, idx)
            val upper = LatencyBucketMath.bucketUpperUs(idx)
            assertEquals("Upper bound mismatch for ${tc.value}", tc.expectedUpper, upper)
        }
    }

    @Test
    fun histogramPercentilesMatchRust() {
        val histogram = LatencyHistogram()
        for (v in 1000L..1100L) {
            histogram.record(v)
        }
        assertEquals(101L, histogram.samples())
        assertTrue(histogram.isNotEmpty())

        val snapshot = histogram.takeSnapshot()
        assertEquals(101L, snapshot.samples)
        assertEquals(1151L, snapshot.p50Us)
        assertEquals(1151L, snapshot.p95Us)
        assertEquals(1151L, snapshot.p99Us)

        // After snapshot, histogram should be empty
        assertEquals(0L, histogram.samples())
        assertFalse(histogram.isNotEmpty())
    }

    @Test
    fun emptyHistogramReportsZero() {
        val histogram = LatencyHistogram()
        val snapshot = histogram.takeSnapshot()
        assertEquals(0L, snapshot.samples)
        assertEquals(0L, snapshot.p50Us)
        assertEquals(0L, snapshot.p95Us)
        assertEquals(0L, snapshot.p99Us)
    }

    @Test
    fun samplerTracesOneInInterval() {
        val sampler = LatencySampler(3)
        val hits = (0 until 6).map { sampler.shouldSample() }
        assertEquals(listOf(true, false, false, true, false, false), hits)

        val always = LatencySampler(1)
        assertTrue(always.shouldSample())
        assertTrue(always.shouldSample())

        val zero = LatencySampler(0)
        assertEquals(1, zero.interval())
        assertTrue(zero.shouldSample())
    }

    @Test
    fun windowSeparatesStagesAndResets() {
        val window = LatencyWindow()
        window.record(LatencyStage.CAPTURE, 900L)
        window.record(LatencyStage.CAPTURE, 950L)
        window.record(LatencyStage.ENCODE, 4000L)

        assertEquals(2L, window.samples(LatencyStage.CAPTURE))
        assertEquals(1L, window.samples(LatencyStage.ENCODE))
        assertEquals(0L, window.samples(LatencyStage.RECV))

        val snapshot = window.takeSnapshot(1000L)
        assertEquals(1000L, snapshot.windowMs)

        val cap = snapshot.stage(LatencyStage.CAPTURE)
        assertEquals(2L, cap.samples)
        assertTrue(cap.p50Us in 900L..1023L)

        val enc = snapshot.stage(LatencyStage.ENCODE)
        assertEquals(1L, enc.samples)
        assertTrue(enc.p50Us in 4000L..4351L)

        val recv = snapshot.stage(LatencyStage.RECV)
        assertEquals(0L, recv.samples)
        assertEquals(0L, recv.p50Us)

        assertEquals(0L, window.samples(LatencyStage.CAPTURE))
    }

    @Test
    fun concurrentRecordingIsThreadSafe() {
        val histogram = LatencyHistogram()
        val threads = 4
        val recordsPerThread = 2500
        val pool = Executors.newFixedThreadPool(threads)

        for (t in 0 until threads) {
            pool.execute {
                for (i in 0 until recordsPerThread) {
                    histogram.record(1000L + (i % 100))
                }
            }
        }

        pool.shutdown()
        assertTrue(pool.awaitTermination(5, TimeUnit.SECONDS))
        val snapshot = histogram.takeSnapshot()
        assertEquals((threads * recordsPerThread).toLong(), snapshot.samples)
        assertTrue(snapshot.p50Us > 0L)
    }

    @Test
    fun latencyFormatterOutputsContractStagesAndLabels() {
        val window = LatencyWindow()
        window.record(LatencyStage.RECV, 1200L)
        window.record(LatencyStage.DECODE, 5400L)
        // reassemble_us and present_us are unrecorded

        val snapshot = window.takeSnapshot(1000L)
        val hostWindow = Opv1Protocol.HostTimingWindow(
            capture = Opv1Protocol.StageWindow(p50Us = 1100L, p95Us = 1500L, p99Us = 1800L),
            encode = Opv1Protocol.StageWindow(p50Us = 3200L, p95Us = 4000L, p99Us = 4500L),
            send = Opv1Protocol.StageWindow(p50Us = 200L, p95Us = 300L, p99Us = 400L),
            samples = 60L,
        )

        val text = LatencyFormatter.formatLatencyStages(snapshot, hostWindow)
        assertTrue(text.contains("capture_us: 1.1/1.5 ms (host est.)"))
        assertTrue(text.contains("encode_us: 3.2/4.0 ms (host est.)"))
        assertTrue(text.contains("send_us: 0.2/0.3 ms (host est.)"))
        assertTrue(text.contains("recv_us: 1.1/1.1 ms (viewer)") || text.contains("recv_us: 1.2/1.2 ms (viewer)"))
        assertTrue(text.contains("reassemble_us: not measured"))
        assertTrue(text.contains("decode_us: 5.1/5.1 ms (viewer)") || text.contains("decode_us: 5.4/5.4 ms (viewer)"))
        assertTrue(text.contains("present_us: not measured"))
        assertFalse(text.contains("0.0 ms"))

        // When hostWindow is null or empty
        val emptyText = LatencyFormatter.formatLatencyStages(snapshot, null)
        assertTrue(emptyText.contains("capture_us: not measured"))
        assertTrue(emptyText.contains("encode_us: not measured"))
        assertTrue(emptyText.contains("send_us: not measured"))
        assertFalse(emptyText.contains("0.0 ms"))
    }

    private data class TestCase(
        val value: Long,
        val expectedIndex: Int,
        val expectedUpper: Long,
    )
}
