package oyna.abugeek.mobile

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.*
import org.junit.Test

class OpeningDecoderTest {
    @Test fun coldComponentRequiresTheNegotiatedSizeAndDoesNotSizeTheSurface() = runBlocking {
        val component = Any()
        val opening = OpeningDecoder(this, VideoCodec.H264, null,
            create = { component }, release = { fail("already handed off") },
            supportsSize = { value, width, height -> value === component && width == 1114 && height == 720 })
        assertNull(opening.previousSize)
        assertSame(component, opening.take(VideoCodec.H264, 1114, 720))
        assertNull(opening.take(VideoCodec.H264, 1114, 720))
        opening.cancel()
    }

    @Test fun coldMismatchRejectsAndReleasesExactlyOnce() = runBlocking {
        for (codec in listOf(VideoCodec.H264, VideoCodec.HEVC)) {
            val created = CompletableDeferred<Unit>()
            val released = CompletableDeferred<Unit>()
            val checks = AtomicInteger()
            val opening = OpeningDecoder(this, VideoCodec.H264, null,
                create = { created.complete(Unit); Any() },
                release = { check(released.complete(Unit)) },
                supportsSize = { _, _, _ -> checks.incrementAndGet(); false })
            withTimeout(3_000) {
                created.await()
                assertNull(opening.take(codec, 1114, 720))
                released.await()
                assertEquals(if (codec == VideoCodec.H264) 1 else 0, checks.get())
                opening.cancel()
            }
        }
    }

    @Test fun matchingFormatHasExactlyOneOwner() = runBlocking {
        val component = Any()
        val releases = AtomicInteger()
        val opening = OpeningDecoder(this, VideoCodec.H264, 1280 to 720,
            create = { component }, release = { releases.incrementAndGet() })
        withTimeout(3_000) {
            assertSame(component, opening.take(VideoCodec.H264, 1280, 720))
            assertNull(opening.take(VideoCodec.H264, 1280, 720))
        }
        opening.cancel()
        assertEquals(0, releases.get())
    }

    @Test fun mismatchedFormatDiscardsTheComponent() = runBlocking {
        for ((codec, width, height) in listOf(
            Triple(VideoCodec.HEVC, 1280, 720),
            Triple(VideoCodec.H264, 1278, 720),
            Triple(VideoCodec.H264, 1280, 722),
        )) {
            val created = CompletableDeferred<Unit>()
            val released = CompletableDeferred<Unit>()
            val opening = OpeningDecoder(this, VideoCodec.H264, 1280 to 720,
                create = { created.complete(Unit); Any() },
                release = { check(released.complete(Unit)) })
            withTimeout(3_000) {
                created.await()
                assertNull(opening.take(codec, width, height))
                released.await()
                assertNull(opening.take(VideoCodec.H264, 1280, 720))
            }
        }
    }

    @Test fun cancelledDuringAllocationReleasesLateResult() = runBlocking {
        val started = CompletableDeferred<Unit>()
        val finish = CountDownLatch(1)
        val disposed = CompletableDeferred<Unit>()
        val releases = AtomicInteger()
        val opening = OpeningDecoder(this, VideoCodec.H264, 1280 to 720,
            create = {
                started.complete(Unit)
                check(finish.await(3, TimeUnit.SECONDS))
                Any()
            },
            release = {
                releases.incrementAndGet()
                disposed.complete(Unit)
            })
        withTimeout(3_000) {
            started.await()
            opening.cancel()
            assertNull(opening.take(VideoCodec.H264, 1280, 720))
            finish.countDown()
            disposed.await()
        }
        assertEquals(1, releases.get())
    }

    @Test fun expiryUnblocksTheReceiverBeforeVendorAllocationReturns() = runBlocking {
        val started = CompletableDeferred<Unit>()
        val finish = CountDownLatch(1)
        val released = CompletableDeferred<Unit>()
        val opening = OpeningDecoder(this, VideoCodec.H264, 1280 to 720,
            create = {
                started.complete(Unit)
                check(finish.await(5, TimeUnit.SECONDS))
                Any()
            },
            release = { released.complete(Unit) },
            lifetimeMs = 300)
        withTimeout(3_000) {
            try {
                started.await()
                assertNull(opening.take(VideoCodec.H264, 1280, 720))
                assertFalse(released.isCompleted)
            } finally {
                finish.countDown()
            }
            released.await()
        }
    }

    @Test fun expiredOrFailedOffersFallBackToNormalAllocation() = runBlocking {
        val released = CompletableDeferred<Unit>()
        val opening = OpeningDecoder(this, VideoCodec.H264, 1280 to 720,
            create = { Any() }, release = { released.complete(Unit) }, lifetimeMs = 80)
        withTimeout(3_000) {
            released.await()
            assertNull(opening.take(VideoCodec.H264, 1280, 720))
            val failed = OpeningDecoder<Any>(this, VideoCodec.H264, 1280 to 720,
                create = { null }, release = { fail("nothing allocated") })
            assertNull(failed.take(VideoCodec.H264, 1280, 720))
        }
    }

    @Test fun onlySmallValidPreviousPicturesSetTheOpeningBufferSize() {
        assertTrue(canSizeOpeningSurface(1114, 720))
        assertTrue(canSizeOpeningSurface(1080, 1920))
        assertFalse(canSizeOpeningSurface(0, 720))
        assertFalse(canSizeOpeningSurface(1920, 1200))
        assertFalse(canSizeOpeningSurface(1922, 720))
        assertFalse(canSizeOpeningSurface(65535, 65535))
    }
}
