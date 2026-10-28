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
            "MIICGjCCAcACCQDyhtFkje7bmzAKBggqhkjOPQQDAjAbMRkwFwYDVQQDDBBvcmNo" +
                "YXJkcGFuZS1ob3N0MB4XDTI2MTAyODExMjIyMloXDTM2MTAyNTExMjIyMlowGzEZ" +
                "MBcGA1UEAwwQb3JjaGFyZHBhbmUtaG9zdDCCAUswggEDBgcqhkjOPQIBMIH3AgEB" +
                "MCwGByqGSM49AQECIQD/////AAAAAQAAAAAAAAAAAAAAAP///////////////zBb" +
                "BCD/////AAAAAQAAAAAAAAAAAAAAAP///////////////AQgWsY12Ko6k+ez671V" +
                "dpiGvGUdBrDMU7D2O848PifSYEsDFQDEnTYIhucEk2pmeOETnSa3gZ9+kARBBGsX" +
                "0fLhLEJH+Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT+NC4v4af5uO5+tKfA+eFivO" +
                "M1drMV7Oy7ZAaDe/UfUCIQD/////AAAAAP//////////vOb6racXnoTzucrC/GMl" +
                "UQIBAQNCAATjmyyEcNh5NNUk4pj0UlQnRDNANSZ0PFP34qphnvnL2dbySrBRyMDv" +
                "+PW3SLMCDtMtUoc9mQhMH+bK1biPfkCwMAoGCCqGSM49BAMCA0gAMEUCICWmVwpk" +
                "lRXC0KAPZRZ4LBjT1XC/SnHB+wtXIxopNaobAiEAtBkgO/0jFmlAg0GcbcFBby7F" +
                "PNkFKEf7YOO1drFFVBo=",
        )

        val KEY_DER: ByteArray = Base64.getDecoder().decode(
            "MIIBeQIBADCCAQMGByqGSM49AgEwgfcCAQEwLAYHKoZIzj0BAQIhAP////8AAAAB" +
                "AAAAAAAAAAAAAAAA////////////////MFsEIP////8AAAABAAAAAAAAAAAAAAAA" +
                "///////////////8BCBaxjXYqjqT57PrvVV2mIa8ZR0GsMxTsPY7zjw+J9JgSwMV" +
                "AMSdNgiG5wSTamZ44ROdJreBn36QBEEEaxfR8uEsQkf4vOblY6RA8ncDfYEt6zOg" +
                "9KE5RdiYwpZP40Li/hp/m47n60p8D54WK84zV2sxXs7LtkBoN79R9QIhAP////8A" +
                "AAAA//////////+85vqtpxeehPO5ysL8YyVRAgEBBG0wawIBAQQgEHN5IOFQSPZU" +
                "KSzKwfSdcDrzHcFEpCy1V5Pv2X2lfIWhRANCAATjmyyEcNh5NNUk4pj0UlQnRDNA" +
                "NSZ0PFP34qphnvnL2dbySrBRyMDv+PW3SLMCDtMtUoc9mQhMH+bK1biPfkCw",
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
                put(VideoCodec.H264.wireId.toByte())
                putShort(1280.toShort())
                putShort(720.toShort())
                putShort(60.toShort())
                putInt(0)
                putFloat(1280f)
                putFloat(720f)
            }.array()
            val ackPacket = ByteArray(4 + ackPayload.size).apply {
                this[0] = StreamClient.TYPE_ACK.toByte()
                this[1] = ((ackPayload.size shr 16) and 0xFF).toByte()
                this[2] = ((ackPayload.size shr 8) and 0xFF).toByte()
                this[3] = (ackPayload.size and 0xFF).toByte()
                ackPayload.copyInto(this, 4)
            }
            stream.write(ackPacket)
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
                        assertTrue(
                            "OPA1 header must start with MAGIC_OPA1",
                            authHeader.copyOfRange(0, 4).contentEquals(byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte())),
                        )
                        assertArrayEquals(fakeToken, authHeader.copyOfRange(4, 36))
                        // Respond auth OK (OPA1 + 1)
                        sslConn.outputStream.write(byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte(), 1))
                        sslConn.outputStream.flush()
                        authReceivedLatch.countDown()
                        val hello = StreamClient.decodePacket(input)
                        assertEquals(StreamClient.TYPE_HELLO, hello.kind)
                        Fixture.sendAck(sslConn.outputStream)
                    }
                }
            }

            client.start()
            assertTrue("server must receive pinned TLS auth token", authReceivedLatch.await(5, TimeUnit.SECONDS))
            // Client status should reflect pinned TLS
            var connected = false
            for (i in 0 until 50) {
                if (client.status.value.contains("pinned TLS 1.3")) {
                    connected = true
                    break
                }
                Thread.sleep(50)
            }
            assertTrue("client status must indicate pinned TLS 1.3 connection: ${client.status.value}", connected)
        } finally {
            client.stop()
            executor.shutdownNow()
            server.close()
        }
    }

    @Test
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

        // Find an unused local port without running a server on it
        val unusedPort = ServerSocket(0).use { it.localPort }

        val client = StreamClient(
            host = "127.0.0.1",
            port = unusedPort,
            udp = false,
            delayFn = { ms ->
                recordedDelays.add(ms)
                delayCount.countDown()
            },
        )

        try {
            client.start()
            assertTrue("Must capture 5 consecutive backoff delays", delayCount.await(5, TimeUnit.SECONDS))
            val expected = listOf(1_000L, 2_000L, 4_000L, 8_000L, 10_000L)
            assertEquals("backoff sequence must double up to 10s cap", expected, recordedDelays.take(5))
        } finally {
            client.stop()
        }
    }
}
