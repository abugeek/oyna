package dev.orchardpane.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class CodecLifecycleTest {
    @Test
    fun teardownJoinsActiveWorkerBeforeCodecStopAndSurfaceRelease() {
        val events = CopyOnWriteArrayList<String>()
        val running = AtomicBoolean(true)
        val workerInDequeue = CountDownLatch(1)
        val workerActive = AtomicBoolean(false)
        val stoppedWHILEWorkerActive = AtomicBoolean(false)

        val worker = Thread(
            {
                workerActive.set(true)
                workerInDequeue.countDown()
                while (running.get()) {
                    Thread.sleep(5)
                }
                // Simulate final dequeueOutputBuffer returning after stopFeeding signals exit
                Thread.sleep(15)
                events.add("workerExited")
                workerActive.set(false)
            },
            "test-codec-drain",
        ).apply { start() }

        assertTrue(workerInDequeue.await(1, TimeUnit.SECONDS))

        val fakeCodec = object : CodecHandle {
            override fun stop() {
                if (workerActive.get()) {
                    stoppedWHILEWorkerActive.set(true)
                    throw IllegalStateException("MediaCodec.stop() called while worker thread still active")
                }
                events.add("codecStop")
            }

            override fun release() {
                if (workerActive.get()) {
                    stoppedWHILEWorkerActive.set(true)
                    throw IllegalStateException("MediaCodec.release() called while worker thread still active")
                }
                events.add("codecRelease")
            }
        }

        CodecLifecycle.teardown(
            tag = "CodecLifecycleTest",
            label = "test codec",
            codec = fakeCodec,
            workers = listOf(worker),
            joinTimeoutMs = 500L,
            stopFeeding = {
                events.add("stopFeeding")
                running.set(false)
            },
            releaseSurface = {
                events.add("surfaceRelease")
            },
            releaseAuxiliary = {
                events.add("auxiliaryRelease")
            },
        )

        assertFalse("codec.stop()/release() must not run before worker exits", stoppedWHILEWorkerActive.get())
        assertFalse("worker thread must have terminated", worker.isAlive)
        assertEquals(
            listOf(
                "stopFeeding",
                "workerExited",
                "codecStop",
                "surfaceRelease",
                "codecRelease",
                "auxiliaryRelease",
            ),
            events.toList(),
        )
    }

    @Test
    fun hasOpusEncoderChecksCodecListInsteadOfInstantiatingEncoder() {
        assertFalse(
            PlaybackAudioCapture.hasOpusEncoder(
                listOf(
                    false to listOf("audio/opus"), // decoder only
                    true to listOf("audio/mp4a-latm", "video/avc"),
                ),
            ),
        )
        assertTrue(
            PlaybackAudioCapture.hasOpusEncoder(
                listOf(
                    false to listOf("audio/opus"),
                    true to listOf("AUDIO/OPUS"),
                ),
            ),
        )
    }
}
