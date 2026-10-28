package dev.orchardpane.mobile

import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.KeyFactory
import java.security.KeyStore
import java.security.MessageDigest
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.PKCS8EncodedKeySpec
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLServerSocket
import javax.net.ssl.SSLSocket

class StreamClientPairingRetryTest {

    private object Fixture {
        val CERT_DER: ByteArray = Base64.getDecoder().decode(
            "MIIBJTCBzAIJAKimXH5NP4rLMAoGCCqGSM49BAMCMBsxGTAXBgNVBAMMEG9yY2hh" +
                "cmRwYW5lLWhvc3QwHhcNMjYxMDI4MTEyNzE4WhcNMzYxMDI1MTEyNzE4WjAbMRkw" +
                "FwYDVQQDDBBvcmNoYXJkcGFuZS1ob3N0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcD" +
                "QgAE0ivOR+J1u6c+NjEJY84erFrdxlEw9YHEPA2gwHyI+Njxkr+v4sqq+jXTpjts" +
                "i8/0+OzfjACGZ+4+ULIHW0Nu1TAKBggqhkjOPQQDAgNIADBFAiBaQMucOFWMD/96" +
                "qjtijQncUXTEr0TMjI18RRUE6V43SQIhAIufiCG6ZtnREPfILMBJ8jnUR1b6TVYo" +
                "qLYWOJeE0zKk",
        )

        val KEY_DER: ByteArray = Base64.getDecoder().decode(
            "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgiIH0Jl8Xb1Es4LDN" +
                "4AgyhbLfIHQaoNg02Rbwpg6bNDuhRANCAATSK85H4nW7pz42MQljzh6sWt3GUTD1" +
                "gcQ8DaDAfIj42PGSv6/iyqr6NdOmO2yLz/T47N+MAIZn7j5QsgdbQ27V",
        )

        val CERT_FINGERPRINT: ByteArray = MessageDigest.getInstance("SHA-256").digest(CERT_DER)

        fun createSslServerSocket(port: Int = 0): SSLServerSocket {
            val keyFactory = KeyFactory.getInstance("EC")
            val privKey = keyFactory.generatePrivate(PKCS8EncodedKeySpec(KEY_DER))
            val certFactory = CertificateFactory.getInstance("X.509")
            val cert = certFactory.generateCertificate(ByteArrayInputStream(CERT_DER)) as X509Certificate

            val ks = KeyStore.getInstance("PKCS12")
            ks.load(null, null)
            ks.setKeyEntry("host", privKey, "test".toCharArray(), arrayOf(cert))

            val kmf = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
            kmf.init(ks, "test".toCharArray())

            val sslContext = SSLContext.getInstance("TLSv1.3")
            sslContext.init(kmf.keyManagers, null, null)

            val server = sslContext.serverSocketFactory.createServerSocket(
                port,
                50,
                InetAddress.getByName("127.0.0.1"),
            ) as SSLServerSocket
            server.enabledProtocols = arrayOf("TLSv1.3")
            server.reuseAddress = true
            return server
        }

        fun sendAck(stream: java.io.OutputStream) {
            val ackPayload = ByteBuffer.allocate(24).order(ByteOrder.BIG_ENDIAN).apply {
                put(0) // status: ok
                put(VideoCodec.H264.wire.toByte())
                putShort(1280.toShort())
                putShort(720.toShort())
                putShort(60.toShort())
                putInt(0)
                putFloat(1280f)
                putFloat(720f)
            }.array()
            stream.write(StreamClient.encodePacket(StreamClient.TYPE_ACK, ackPayload))
            stream.flush()
        }
    }

    @Test
    fun pairingStoreReceivesEnrolledKeyAfterOpa2Pairing() {
        assertTrue("PairingV2Native JNI library must be loaded", PairingV2Native.available)
        val server = Fixture.createSslServerSocket()
        val serverPort = server.localPort
        val pin = "482190"
        val tracker = PinTracker(initialPin = pin)
        val executor = Executors.newSingleThreadExecutor()
        val store = PairingStore()
        val keyEnrolledLatch = CountDownLatch(1)

        val client = StreamClient(
            host = "127.0.0.1",
            port = serverPort,
            udp = false,
            pairingCode = pin,
            pairingStore = store,
            onPairedKeyEnrolled = { keyEnrolledLatch.countDown() },
        )

        try {
            executor.submit {
                server.use { listener ->
                    listener.soTimeout = 5_000
                    val conn = listener.accept() as SSLSocket
                    conn.use { sslConn ->
                        sslConn.soTimeout = 5_000
                        val res = PairingV2Protocol.acceptPairing(
                            input = sslConn.inputStream,
                            output = sslConn.outputStream,
                            channelBinding = Fixture.CERT_FINGERPRINT,
                            pinTracker = tracker,
                        )
                        assertEquals(PairingProtocolVersion.V2, res.protocol)
                        val input = DataInputStream(sslConn.inputStream)
                        val hello = StreamClient.decodePacket(input)
                        assertEquals(StreamClient.TYPE_HELLO, hello.kind)
                        Fixture.sendAck(sslConn.outputStream)
                    }
                }
            }

            client.start()
            assertTrue("onPairedKeyEnrolled must be triggered", keyEnrolledLatch.await(5, TimeUnit.SECONDS))
            val saved = store.loadPairedHost("127.0.0.1", serverPort)
            assertNotNull("PairingStore must have saved the enrolled key", saved)
            requireNotNull(saved)
            assertArrayEquals(Fixture.CERT_FINGERPRINT, saved.fingerprint)
            assertFalse(saved.isPin)
            assertEquals(32, saved.token.size)
        } finally {
            client.stop()
            executor.shutdownNow()
            server.close()
        }
    }

    @Test
    fun connectWithNoPinUsesStoredKey() {
        val server = Fixture.createSslServerSocket()
        val serverPort = server.localPort
        val fakeToken = ByteArray(32) { (it + 1).toByte() }
        val storedKey = PairingKey.fromParts(Fixture.CERT_FINGERPRINT, fakeToken)
        val store = PairingStore().apply {
            savePairedHost("127.0.0.1", serverPort, storedKey)
        }
        val executor = Executors.newSingleThreadExecutor()
        val authReceivedLatch = CountDownLatch(1)
        val testCompleteLatch = CountDownLatch(1)

        val client = StreamClient(
            host = "127.0.0.1",
            port = serverPort,
            udp = false,
            pairingCode = null, // No PIN supplied!
            pairingStore = store,
        )

        try {
            executor.submit {
                server.use { listener ->
                    listener.soTimeout = 5_000
                    val conn = listener.accept() as SSLSocket
                    conn.use { sslConn ->
                        sslConn.soTimeout = 5_000
                        val input = DataInputStream(sslConn.inputStream)
                        val authHeader = ByteArray(36)
                        input.readFully(authHeader)
                        val magicOpa1 = byteArrayOf(
                            'O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte(),
                        )
                        assertTrue(
                            "OPA1 header must start with MAGIC_OPA1",
                            authHeader.copyOfRange(0, 4).contentEquals(magicOpa1),
                        )
                        assertArrayEquals(fakeToken, authHeader.copyOfRange(4, 36))
                        // Respond auth OK (OPA1 + 1)
                        sslConn.outputStream.write(magicOpa1 + byteArrayOf(1))
                        sslConn.outputStream.flush()
                        authReceivedLatch.countDown()
                        val hello = StreamClient.decodePacket(input)
                        assertEquals(StreamClient.TYPE_HELLO, hello.kind)
                        Fixture.sendAck(sslConn.outputStream)
                        testCompleteLatch.await(5, TimeUnit.SECONDS)
                    }
                }
            }

            client.start()
            assertTrue("server must receive pinned TLS auth token", authReceivedLatch.await(5, TimeUnit.SECONDS))
            // Client status should reflect pinned TLS
            var connected = false
            for (i in 0 until 50) {
                val st = client.status.value
                if (st.contains("pinned TLS 1.3") || st.contains("TLS/TCP media")) {
                    connected = true
                    break
                }
                Thread.sleep(50)
            }
            assertTrue("client status must indicate pinned TLS 1.3 connection: ${client.status.value}", connected)
            testCompleteLatch.countDown()
        } finally {
            client.stop()
            executor.shutdownNow()
            server.close()
        }
    }

    @Test
    @Suppress("SwallowedException")
    fun confirmationMismatchFailureProducesExactlyOneAttemptAndTerminalStatus() {
        assertTrue("PairingV2Native JNI library must be loaded", PairingV2Native.available)
        val server = Fixture.createSslServerSocket()
        val serverPort = server.localPort
        val hostPin = "111111"
        val clientWrongPin = "999999"
        val tracker = PinTracker(initialPin = hostPin)
        val attemptCount = AtomicInteger(0)
        val executor = Executors.newFixedThreadPool(2)
        val store = PairingStore()

        val client = StreamClient(
            host = "127.0.0.1",
            port = serverPort,
            udp = false,
            pairingCode = clientWrongPin,
            pairingStore = store,
        )

        try {
            executor.submit {
                server.use { listener ->
                    listener.soTimeout = 5_000
                    while (!listener.isClosed) {
                        try {
                            val conn = listener.accept() as SSLSocket
                            attemptCount.incrementAndGet()
                            conn.use { sslConn ->
                                sslConn.soTimeout = 5_000
                                try {
                                    PairingV2Protocol.acceptPairing(
                                        input = sslConn.inputStream,
                                        output = sslConn.outputStream,
                                        channelBinding = Fixture.CERT_FINGERPRINT,
                                        pinTracker = tracker,
                                    )
                                } catch (e: Exception) {
                                    // Server expectedly observes confirmation mismatch
                                }
                            }
                        } catch (e: IOException) {
                            break
                        }
                    }
                }
            }

            client.start()

            // Wait up to 2 seconds for client status to transition to terminal
            var terminalStatusReached = false
            for (i in 0 until 40) {
                if (client.status.value == "wrong or expired PIN") {
                    terminalStatusReached = true
                    break
                }
                Thread.sleep(50)
            }

            assertTrue(
                "client status must reach terminal 'wrong or expired PIN', got: ${client.status.value}",
                terminalStatusReached,
            )
            // Wait an additional 1.5s to ensure no further retry occurs
            Thread.sleep(1500)
            assertEquals("must make exactly one attempt before terminating", 1, attemptCount.get())
        } finally {
            client.stop()
            executor.shutdownNow()
            server.close()
        }
    }

    @Test
    @Suppress("SwallowedException")
    fun fingerprintMismatchIsTerminal() {
        val server = Fixture.createSslServerSocket()
        val serverPort = server.localPort
        val wrongFingerprint = ByteArray(32) { 0x55.toByte() }
        val storedKey = PairingKey.fromParts(wrongFingerprint, ByteArray(32) { 0xAA.toByte() })
        val store = PairingStore().apply {
            savePairedHost("127.0.0.1", serverPort, storedKey)
        }
        val attemptCount = AtomicInteger(0)
        val executor = Executors.newFixedThreadPool(2)

        val client = StreamClient(
            host = "127.0.0.1",
            port = serverPort,
            udp = false,
            pairingCode = null,
            pairingStore = store,
        )

        try {
            executor.submit {
                server.use { listener ->
                    listener.soTimeout = 5_000
                    while (!listener.isClosed) {
                        try {
                            val conn = listener.accept() as SSLSocket
                            attemptCount.incrementAndGet()
                            conn.use { sslConn ->
                                sslConn.soTimeout = 5_000
                                sslConn.startHandshake()
                            }
                        } catch (e: IOException) {
                            // Handshake failure expected on client cert rejection
                        }
                    }
                }
            }

            client.start()

            var terminalStatusReached = false
            for (i in 0 until 40) {
                if (client.status.value == "host identity changed") {
                    terminalStatusReached = true
                    break
                }
                Thread.sleep(50)
            }

            assertTrue(
                "client status must reach terminal 'host identity changed', got: ${client.status.value}",
                terminalStatusReached,
            )
            // Wait an additional 1.5s to confirm no retry
            Thread.sleep(1500)
            assertEquals("must make exactly one attempt before terminating", 1, attemptCount.get())
        } finally {
            client.stop()
            executor.shutdownNow()
            server.close()
        }
    }

    @Test
    fun reconnectDelaySequenceBacksOffAndResets() {
        val recordedDelays = CopyOnWriteArrayList<Long>()
        val delayCount = CountDownLatch(5)
        val serverReadyLatch = CountDownLatch(1)
        val resetDelayLatch = CountDownLatch(1)
        var serverListening = false

        val serverSocket = ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))
        val serverPort = serverSocket.localPort
        serverSocket.close() // Start closed so attempts fail initially

        val client = StreamClient(
            host = "127.0.0.1",
            port = serverPort,
            udp = false,
            delayFn = { ms ->
                recordedDelays.add(ms)
                delayCount.countDown()
                if (recordedDelays.size == 5) {
                    serverReadyLatch.await(5, TimeUnit.SECONDS)
                }
                if (recordedDelays.size >= 6) {
                    resetDelayLatch.countDown()
                }
            },
        )

        val executor = Executors.newSingleThreadExecutor()
        try {
            client.start()
            assertTrue("Must capture 5 consecutive backoff delays", delayCount.await(5, TimeUnit.SECONDS))
            val expectedBackoff = listOf(1_000L, 2_000L, 4_000L, 8_000L, 10_000L)
            assertEquals("backoff sequence must double up to 10s cap", expectedBackoff, recordedDelays.take(5))

            // Now start the server on serverPort so the next connection succeeds and completes handshake
            val freshServer = ServerSocket(serverPort, 1, InetAddress.getByName("127.0.0.1"))
            executor.submit {
                freshServer.use { listener ->
                    listener.soTimeout = 5_000
                    val conn = listener.accept()
                    conn.use { rawConn ->
                        rawConn.soTimeout = 5_000
                        val input = DataInputStream(rawConn.getInputStream())
                        val hello = StreamClient.decodePacket(input)
                        assertEquals(StreamClient.TYPE_HELLO, hello.kind)
                        Fixture.sendAck(rawConn.getOutputStream())
                        // Handshake is now complete in client. Close socket to trigger reconnection!
                    }
                }
            }
            serverReadyLatch.countDown()

            assertTrue("Must capture post-reset reconnect delay", resetDelayLatch.await(5, TimeUnit.SECONDS))
            assertEquals(
                "reconnect delay must reset to initial 1s after completed handshake",
                1_000L,
                recordedDelays.last(),
            )
        } finally {
            client.stop()
            executor.shutdownNow()
        }
    }
}
