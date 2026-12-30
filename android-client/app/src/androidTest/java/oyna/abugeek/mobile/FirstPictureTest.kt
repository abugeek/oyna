package oyna.abugeek.mobile

import android.graphics.SurfaceTexture
import android.util.Base64
import android.util.Log
import android.view.Surface
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test

class FirstPictureTest {
    @Test
    fun changedFormatAndStopCancelPendingSurfaceWaits() {
        val frames = Channel<StreamClient.Frame>(1)
        val initial = StreamClient.VideoSize(1280, 720, 30, VideoCodec.H264, "test")
        val sizes = MutableStateFlow<StreamClient.VideoSize?>(initial)
        val first = CountDownLatch(1)
        val second = CountDownLatch(2)
        val cancelled = CountDownLatch(2)
        val decoder = VideoDecoder(PlaybackClock())
        try {
            decoder.start({
                try {
                    second.countDown()
                    first.countDown()
                    awaitCancellation()
                } finally {
                    cancelled.countDown()
                }
            }, sizes, frames)
            assertTrue(first.await(3, TimeUnit.SECONDS))
            sizes.value = initial.copy(fps = 60)
            assertTrue(second.await(3, TimeUnit.SECONDS))
            decoder.stop()
            assertTrue(cancelled.await(3, TimeUnit.SECONDS))
        } finally {
            decoder.stop()
            frames.close()
        }
    }

    @Test
    fun coldHardwareCanAcceptASmallerNegotiatedPicture() = runBlocking {
        assumeTrue(DecoderCapabilities.hardwareSupports(VideoCodec.H264, 1280, 720))
        assumeTrue(DecoderCapabilities.hardwareSupports(VideoCodec.H264, 960, 540))
        val opening = checkNotNull(VideoDecoder.prepareOpening(
            this, "cold-hardware-test", StreamQuality(width = 1280, height = 720)))
        assertNull(opening.previousSize)
        withTimeout(3_000) {
            val component = checkNotNull(opening.take(VideoCodec.H264, 960, 540))
            try {
                assertTrue(component.codecInfo.isHardwareAccelerated)
            } finally {
                component.release()
            }
        }
    }

    @Test
    fun singleIdrReachesSurfaceWithoutFollowupFrames() {
        checkPicture(VideoCodec.H264, blackIdr(), 0)
    }

    @Test
    fun stagedOpeningBindsTheRealSurfaceBeforeASingleIdr() = runBlocking {
        assumeTrue(DecoderCapabilities.hardwareSupports(VideoCodec.H264, 1280, 720))
        val source = "staged-idr"
        val opening = checkNotNull(VideoDecoder.prepareOpening(this, source, StreamQuality(width = 1280, height = 720)))
        val texture = SurfaceTexture(false)
        val surface = Surface(texture)
        val arrived = CountDownLatch(1)
        texture.setOnFrameAvailableListener { arrived.countDown() }
        val frames = Channel<StreamClient.Frame>(1)
        val trace = FirstFrameTrace(0, System.nanoTime())
        val decoder = VideoDecoder(PlaybackClock(), startup = trace, source = source).apply { reportRenders = true }
        try {
            val window = CompletableDeferred<Surface>()
            decoder.start({ window.await() }, MutableStateFlow(StreamClient.VideoSize(1280, 720, 30, VideoCodec.H264, "test")),
                frames, opening)
            val frame = StreamClient.Frame(blackIdr(), 1_000L, true)
            trace.received(frame.arrivedNs)
            assertTrue(frames.trySend(frame).isSuccess)
            assertTrue(!arrived.await(200, TimeUnit.MILLISECONDS))
            trace.surfaceReady(System.nanoTime())
            window.complete(surface)
            assertTrue(arrived.await(4, TimeUnit.SECONDS))
        } finally {
            decoder.stop()
            opening.cancel()
            frames.close()
            surface.release()
            texture.release()
        }
    }

    private fun blackIdr(): ByteArray {
        // One black 720p IDR, x264 bframes=0:ref=1:threads=1, SEI removed.
        val idr = Base64.decode(
            "AAAAAWdkAB+stAKALdgIgAAAAwCAAAAZB4wZUAAAAAFo7w8siwAAAWWIhAr//vZzfAprbbCVLgV292aj5dCS5fsQ" +
                "YPrQAAADAAADAAADAAADAVBmYQdGv0ySuoAAAAMAAD3AAD4AAG6AATMAA9gADJAAOIAA/gAEyAAhoAD7AAYoADrA" +
                "AAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAAD" +
                "AAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADANmB",
            Base64.DEFAULT,
        )
        return idr
    }

    @Test
    fun singleHevcIdrInUdpPayload() {
        assumeTrue(DecoderCapabilities.hardwareSupports(VideoCodec.HEVC, 1280, 720))
        // One black 720p IDR, x265 bframes=0:ref=1, SEI removed.
        val idr = Base64.decode(
            "AAAAAUABDAH//wFgAAADAJAAAAMAAAMAXboCQAAAAAFCAQEBYAAAAwCQAAADAAADAF2gAoCALRZbqSTK8BaAgAAA" +
                "AwCAAAAMhAAAAAFEAcFytGJAAAABKAGvHRhoF1lVVFE00kr3AVv/8k7+xwAf0TKUFaImkgAAAwAAAwAAAwAAAwAA" +
                "noCpccoFGIEngAAAAwAAAwAAAwAAAwAAFTCTDZQgAAADAAADAAADAAADAAADAABLwIcAAAMAAAMAAAMAAAMAAAMA" +
                "AAMAAXMAAAMAAAMAAAMAAAMAAAMAAAMAALWAAAADAAADAAADAAADAAADAAADAAvYAAADAAADAAADAAADAAADAAAD" +
                "AFHAAAADAAADAAADAAADAAADAAADATkAAAMAAAMAAAMAAAMAAAMAAAMCygAAAwAAAwAAAwAAAwAAAwAABHQAAAMA" +
                "AAMAAAMAAAMAAAMAAAdsAAADAAADAAADAAADAAADAAAnoA==",
            Base64.DEFAULT,
        )
        checkPicture(VideoCodec.HEVC, ByteArray(12) + idr, 12)
    }

    private fun checkPicture(codec: VideoCodec, data: ByteArray, offset: Int) {
        repeat(5) {
            val texture = SurfaceTexture(false)
            val surface = Surface(texture)
            val arrived = CountDownLatch(1)
            var nanos = 0L
            texture.setOnFrameAvailableListener {
                nanos = System.nanoTime()
                arrived.countDown()
            }
            val frames = Channel<StreamClient.Frame>(1)
            val start = System.nanoTime()
            val trace = FirstFrameTrace(0, start)
            // Use a distinct source for late layout. The second run can
            // configure before arrival without a previous parameter set.
            val source = if (it == 0) "late-layout" else "single-idr"
            val released = CountDownLatch(1)
            val decoder = VideoDecoder(
                PlaybackClock(), startup = trace, source = source,
                onFirstFrame = { released.countDown() },
            ).apply {
                reportRenders = it == 1
            }
            try {
                val window = CompletableDeferred<Surface>()
                val sizes = MutableStateFlow<StreamClient.VideoSize?>(null)
                val size = StreamClient.VideoSize(1280, 720, 30, codec, "test")
                if (it % 2 == 0) sizes.value = size
                decoder.start({ window.await() }, sizes, frames)
                // Exercise both orders, including a lone IDR queued before
                // layout that has no following frame to wake the decoder.
                if (it != 0) window.complete(surface)
                if (it % 2 != 0) sizes.value = size
                Thread.sleep(if (it == 1) 200 else 50)
                val frame = StreamClient.Frame(data, 1_000L, true, offset = offset)
                trace.received(frame.arrivedNs)
                assertTrue(frames.trySend(frame).isSuccess)
                if (it == 0) window.complete(surface)
                assertTrue("No picture from the initial IDR", arrived.await(3, TimeUnit.SECONDS))
                assertTrue("Missing release", released.await(1, TimeUnit.SECONDS))
                Log.i("OynaTest", "codec=$codec surface_us=${(nanos - frame.arrivedNs) / 1000} " +
                    "start_to_surface_us=${(nanos - start) / 1000}")
            } finally {
                decoder.stop()
                frames.close()
                surface.release()
                texture.release()
            }
            // Even when the drain started without CSD, the next launch
            // should have the verified dimensions of the released image.
            if (it == 1) runBlocking {
                val next = checkNotNull(VideoDecoder.prepareOpening(
                    this, source, StreamQuality(codec = codec, width = 1280, height = 720)))
                try {
                    assertEquals(1280 to 720, next.previousSize)
                    assertEquals(codec, next.codec)
                } finally {
                    next.cancel()
                }
            }
        }
    }
}
