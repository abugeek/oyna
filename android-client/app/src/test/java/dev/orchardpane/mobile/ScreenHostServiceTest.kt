package dev.orchardpane.mobile

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

class ScreenHostServiceTest {
    @Test
    fun encodeVideoHeaderMatchesOpv1VideoWireFormat() {
        val header = ByteArray(ScreenHostService.VIDEO_TOTAL_HEADER_SIZE)
        val frameBytes = byteArrayOf(0, 0, 0, 1, 0x65.toByte(), 0x11, 0x22, 0x33)
        val ptsUs = 987_654_321L

        ScreenHostService.encodeVideoHeader(
            target = header,
            frameSize = frameBytes.size,
            ptsUs = ptsUs,
            keyframe = true,
        )

        val wire = ByteArrayOutputStream().apply {
            write(header)
            write(frameBytes)
        }.toByteArray()

        val decoded = StreamClient.decodePacket(DataInputStream(ByteArrayInputStream(wire)))
        assertEquals(StreamClient.TYPE_VIDEO, decoded.kind)
        assertEquals(ScreenHostService.VIDEO_SUBHEADER_SIZE + frameBytes.size, decoded.payload.size)
        val decodedPts = ByteBuffer.wrap(decoded.payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long
        val decodedKeyframe = (decoded.payload[8].toInt() and 1) != 0
        assertEquals(ptsUs, decodedPts)
        assertTrue(decodedKeyframe)
        assertArrayEquals(frameBytes, decoded.payload.copyOfRange(12, decoded.payload.size))
    }

    @Test
    fun extractFrameToPoolReusesBuffersWithZeroAllocationsAfterWarmup() {
        val pool = ScreenHostService.FrameBufferPool(maxPooledBuffers = 4)
        val codecConfig = byteArrayOf(0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xCE.toByte())
        val idrSlice = byteArrayOf(0, 0, 0, 1, 0x65, 1, 2, 3, 4, 5)
        val pSlice = byteArrayOf(0, 0, 0, 1, 0x41, 9, 8, 7)

        val directBuffer = ByteBuffer.allocateDirect(64).apply {
            put(idrSlice)
            put(pSlice)
        }

        // Warmup: acquire and release one frame so the pool has a reusable buffer.
        val warmup = ScreenHostService.extractFrameToPool(
            buffer = directBuffer,
            offset = 0,
            size = idrSlice.size,
            keyframe = true,
            ptsUs = 1_000L,
            codecConfig = codecConfig,
            pool = pool,
        )
        assertEquals(codecConfig.size + idrSlice.size, warmup.size)
        assertArrayEquals(codecConfig + idrSlice, warmup.data.copyOf(warmup.size))
        warmup.release(pool)
        assertEquals(1, pool.allocations)

        // Run 100 iterations of keyframe + inter-frame extraction; allocations must remain 1.
        repeat(100) { iter ->
            val keyFrame = ScreenHostService.extractFrameToPool(
                buffer = directBuffer,
                offset = 0,
                size = idrSlice.size,
                keyframe = true,
                ptsUs = iter * 16_666L,
                codecConfig = codecConfig,
                pool = pool,
            )
            assertEquals(codecConfig.size + idrSlice.size, keyFrame.size)
            keyFrame.release(pool)

            val interFrame = ScreenHostService.extractFrameToPool(
                buffer = directBuffer,
                offset = idrSlice.size,
                size = pSlice.size,
                keyframe = false,
                ptsUs = iter * 16_666L + 8_333L,
                codecConfig = codecConfig,
                pool = pool,
            )
            assertEquals(pSlice.size, interFrame.size)
            assertArrayEquals(pSlice, interFrame.data.copyOf(interFrame.size))
            interFrame.release(pool)
        }

        assertEquals(
            "expected zero heap allocations after pool warmup",
            1,
            pool.allocations,
        )
    }

    @Test
    fun videoFrameQueueDropsOldestNonKeyframeOnBackpressure() {
        val pool = ScreenHostService.FrameBufferPool(maxPooledBuffers = 8)
        val queue = ScreenHostService.VideoFrameQueue(capacity = 4, pool = pool)

        val idr = ScreenHostService.Frame(byteArrayOf(1), ptsUs = 10L, keyframe = true)
        val p1 = ScreenHostService.Frame(byteArrayOf(2), ptsUs = 20L, keyframe = false)
        val p2 = ScreenHostService.Frame(byteArrayOf(3), ptsUs = 30L, keyframe = false)
        val p3 = ScreenHostService.Frame(byteArrayOf(4), ptsUs = 40L, keyframe = false)
        val p4 = ScreenHostService.Frame(byteArrayOf(5), ptsUs = 50L, keyframe = false)

        listOf(idr, p1, p2, p3, p4).forEach { frame ->
            queue.offer(frame)
            // Release caller reference so queue owns the remaining reference.
            frame.release(pool)
        }

        assertEquals(4, queue.size())
        val drained = buildList {
            while (true) {
                val next = queue.poll() ?: break
                add(next.ptsUs to next.keyframe)
                next.release(pool)
            }
        }
        // IDR@10 must be preserved and P@20 (oldest non-keyframe) must be dropped.
        assertEquals(
            listOf(
                10L to true,
                30L to false,
                40L to false,
                50L to false,
            ),
            drained,
        )
        assertTrue(drained.first().second)
        assertFalse(drained.any { it.first == 20L })
    }

    @Test
    fun prepareHandshakeAndStreamSocketRestoreTimeoutAfterPairingReset() {
        val recordedTimeouts = mutableListOf<Int>()
        val fakeSocket = object : java.net.Socket() {
            private var currentTimeout = 0

            override fun setSoTimeout(timeout: Int) {
                currentTimeout = timeout
                recordedTimeouts.add(timeout)
            }

            override fun getSoTimeout(): Int = currentTimeout
        }

        // PairingStore.authenticate saves and restores the caller's soTimeout (EXTRA-09).
        ScreenHostService.prepareHandshakeSocket(fakeSocket) {
            PairingV2Protocol.authenticateSocketWithTimeoutRestore(
                socket = fakeSocket,
                authTimeoutMs = PairingStore.AUTH_TIMEOUT_MS,
            ) {
                // Inside authenticate, AUTH_TIMEOUT_MS is active.
            }
        }
        assertEquals(ScreenHostService.HANDSHAKE_TIMEOUT_MS, fakeSocket.soTimeout)
        assertEquals(
            listOf(
                ScreenHostService.HANDSHAKE_TIMEOUT_MS,
                PairingStore.AUTH_TIMEOUT_MS,
                ScreenHostService.HANDSHAKE_TIMEOUT_MS,
            ),
            recordedTimeouts,
        )

        ScreenHostService.prepareStreamSocket(fakeSocket)
        assertEquals(ScreenHostService.STREAM_TIMEOUT_MS, fakeSocket.soTimeout)
    }
}
