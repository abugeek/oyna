package dev.orchardpane.mobile

import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.io.IOException
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.system.measureNanoTime

class StreamClientTest {
    @Test
    fun closeSocketWithBlockedWriterReturnsWithin100Ms() {
        val writeEntered = CountDownLatch(1)
        val unblockWrite = CountDownLatch(1)
        val blockingOut = object : OutputStream() {
            override fun write(b: Int) {
                writeEntered.countDown()
                unblockWrite.await(5, TimeUnit.SECONDS)
            }

            override fun write(b: ByteArray, off: Int, len: Int) {
                writeEntered.countDown()
                unblockWrite.await(5, TimeUnit.SECONDS)
            }
        }
        val socketClosed = CountDownLatch(1)
        val fakeSocket = object : Socket() {
            override fun close() {
                socketClosed.countDown()
                super.close()
            }
        }

        val client = StreamClient(host = "127.0.0.1", port = 5901, udp = false)
        val callerExecutor = Executors.newSingleThreadExecutor()
        try {
            client.attachSessionForTest(fakeSocket, blockingOut)
            client.sendKey(true, 0x61)
            assertTrue(
                "writer coroutine should enter blocking OutputStream.write",
                writeEntered.await(1, TimeUnit.SECONDS),
            )

            val elapsedMs = callerExecutor.submit<Long> {
                measureNanoTime {
                    client.closeSocket()
                } / 1_000_000L
            }.get(100, TimeUnit.MILLISECONDS)

            assertTrue("closeSocket() took ${elapsedMs}ms (> 100ms)", elapsedMs < 100)
            assertTrue(
                "socket.close() should be called before closeSocket() returns",
                socketClosed.await(100, TimeUnit.MILLISECONDS),
            )
        } finally {
            unblockWrite.countDown()
            callerExecutor.shutdownNow()
            client.stop()
        }
    }

    @Test
    fun tcpOnlyClientSendsKeepalivePingPacketsRecognisedByWindowsHost() {
        val pingPayloads = CopyOnWriteArrayList<ByteArray>()
        val twoPingsReceived = CountDownLatch(2)
        val serverSocket = ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))
        val serverExecutor = Executors.newSingleThreadExecutor()

        val client = StreamClient(host = "127.0.0.1", port = serverSocket.localPort, udp = false)
        try {
            serverExecutor.submit {
                serverSocket.use { listener ->
                    listener.soTimeout = 5_000
                    listener.accept().use { conn ->
                        conn.soTimeout = 5_000
                        val input = DataInputStream(conn.getInputStream())
                        val output = conn.getOutputStream()

                        val hello = StreamClient.decodePacket(input)
                        assertEquals(StreamClient.TYPE_HELLO, hello.kind)

                        // 24-byte ACK with status=0, codec=H264(1), 1280x720@60, udpTransport=0.
                        val ackPayload = ByteBuffer.allocate(24).order(ByteOrder.BIG_ENDIAN).apply {
                            put(0) // status = 0 (accepted)
                            put(1) // codec = H.264
                            putShort(1280)
                            putShort(720)
                            putShort(60)
                            putInt(6_000)
                            putFloat(1280f)
                            putFloat(720f)
                            put(0) // udpTransport = 0 (TCP-only)
                            put(0)
                            putShort(0)
                        }.array()
                        output.write(StreamClient.encodePacket(StreamClient.TYPE_ACK, ackPayload))
                        output.flush()

                        while (twoPingsReceived.count > 0) {
                            val packet = StreamClient.decodePacket(input)
                            if (packet.kind == StreamClient.TYPE_PING) {
                                pingPayloads.add(packet.payload)
                                // Reply with 24-byte TYPE_PONG matching crates/windows-host/src/host.rs
                                if (packet.payload.size >= 8) {
                                    val clientSendUs = ByteBuffer.wrap(packet.payload, 0, 8)
                                        .order(ByteOrder.BIG_ENDIAN)
                                        .long
                                    val nowUs = System.nanoTime() / 1_000L
                                    val pongPayload = ByteBuffer.allocate(24)
                                        .order(ByteOrder.BIG_ENDIAN)
                                        .putLong(clientSendUs)
                                        .putLong(nowUs)
                                        .putLong(nowUs)
                                        .array()
                                    output.write(StreamClient.encodePacket(StreamClient.TYPE_PONG, pongPayload))
                                    output.flush()
                                }
                                twoPingsReceived.countDown()
                            }
                        }
                    }
                }
            }

            client.start()
            assertTrue(
                "expected at least 2 TCP keepalive TYPE_PING packets within 2.5s",
                twoPingsReceived.await(2_500, TimeUnit.MILLISECONDS),
            )
            assertTrue(pingPayloads.size >= 2)
            for (payload in pingPayloads) {
                assertEquals("TYPE_PING payload must be 8-byte u64 timestamp", 8, payload.size)
                val tsUs = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN).long
                assertTrue("timestamp must be positive", tsUs > 0L)
            }
        } finally {
            client.stop()
            runCatching { serverSocket.close() }
            serverExecutor.shutdownNow()
        }
    }

    @Test
    fun opv1PacketEncodeAndDecodeRoundTripAndBounds() {
        val pingBytes = StreamClient.pingPayload(123_456_789L)
        val encoded = StreamClient.encodePacket(StreamClient.TYPE_PING, pingBytes)
        assertEquals(StreamClient.HEADER_SIZE + 8, encoded.size)
        assertArrayEquals(
            byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'V'.code.toByte(), '1'.code.toByte()),
            encoded.copyOfRange(0, 4),
        )
        val decoded = StreamClient.decodePacket(DataInputStream(ByteArrayInputStream(encoded)))
        assertEquals(StreamClient.TYPE_PING, decoded.kind)
        assertArrayEquals(pingBytes, decoded.payload)
        assertEquals(
            123_456_789L,
            ByteBuffer.wrap(decoded.payload).order(ByteOrder.BIG_ENDIAN).long,
        )

        val keyEncoded = StreamClient.encodePacket(
            StreamClient.TYPE_KEY,
            StreamClient.keyPayload(down = true, keysym = 0xFF0D),
        )
        val keyDecoded = StreamClient.decodePacket(DataInputStream(ByteArrayInputStream(keyEncoded)))
        assertEquals(StreamClient.TYPE_KEY, keyDecoded.kind)
        assertEquals(1, keyDecoded.payload[0].toInt())
        assertEquals(0xFF0D, ByteBuffer.wrap(keyDecoded.payload, 2, 4).order(ByteOrder.BIG_ENDIAN).int)

        // Bad magic should throw IOException
        val badMagic = encoded.clone().apply { this[0] = 'X'.code.toByte() }
        try {
            StreamClient.decodePacket(DataInputStream(ByteArrayInputStream(badMagic)))
            fail("expected IOException for bad magic")
        } catch (expected: IOException) {
            assertTrue(expected.message.orEmpty().contains("magic"))
        }

        // Oversized length (> 16 MiB) should throw IOException
        val oversized = ByteArray(StreamClient.HEADER_SIZE).apply {
            StreamClient.MAGIC.copyInto(this, 0)
            this[4] = StreamClient.TYPE_VIDEO.toByte()
            ByteBuffer.wrap(this, 12, 4)
                .order(ByteOrder.BIG_ENDIAN)
                .putInt(StreamClient.MAX_PACKET_PAYLOAD_BYTES + 1)
        }
        try {
            StreamClient.decodePacket(DataInputStream(ByteArrayInputStream(oversized)))
            fail("expected IOException for oversized payload")
        } catch (expected: IOException) {
            assertTrue(expected.message.orEmpty().contains("length"))
        }
    }

    @Test
    fun outboundChannelsSuspendInputAndDropOldestTelemetry() = runBlocking {
        val client = StreamClient(host = "127.0.0.1", port = 5901, udp = false)
        try {
            // Fill telemetry channel beyond capacity (32); DROP_OLDEST should never block and
            // should retain the newest 32 packets (indices 1..32).
            for (index in 0..StreamClient.OUTBOUND_CHANNEL_CAPACITY) {
                client.enqueueTelemetry(byteArrayOf(index.toByte()))
            }
            val firstTelemetry = client.telemetryPackets.tryReceive().getOrNull()
            assertArrayEquals(byteArrayOf(1), firstTelemetry)

            // Fill input channel to capacity (32); the 33rd sendInputSuspended must suspend until
            // one slot is drained.
            for (index in 0 until StreamClient.OUTBOUND_CHANNEL_CAPACITY) {
                assertTrue(client.inputPackets.trySend(byteArrayOf(index.toByte())).isSuccess)
            }
            val extraSend = async {
                client.sendInputSuspended(byteArrayOf(99))
            }
            delay(30)
            assertFalse("33rd input packet should suspend when channel is full", extraSend.isCompleted)

            val firstInput = client.inputPackets.receive()
            assertArrayEquals(byteArrayOf(0), firstInput)
            extraSend.await()
            assertTrue(extraSend.isCompleted)
        } finally {
            client.stop()
        }
    }
}
