package dev.orchardpane.mobile

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.PipedInputStream
import java.io.PipedOutputStream
import java.net.Socket
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

class PairingV2Test {
    private fun hex(bytes: ByteArray): String =
        bytes.joinToString("") { "%02x".format(it.toInt() and 0xFF) }

    @Test
    fun goldenKeyScheduleVectorMatchesDesignSection2_7() {
        assertTrue("PairingV2Native JNI library must be loaded", PairingV2Native.available)
        val binding = ByteArray(32) { 0x11 }
        val clientId = "client-0001"
        val pakeC = ByteArray(48) { 0x22 }
        val pakeS = ByteArray(32) { 0x33 }
        val k1 = ByteArray(32) { 0x44 }
        val k2 = ByteArray(32) { 0x55 }

        val vector = PairingV2Native.keyScheduleVector(binding, clientId, pakeC, pakeS, k1, k2)
        assertNotNull("golden vector derivation must succeed", vector)
        requireNotNull(vector)

        assertEquals(
            "6f72636861726470616e652d706169722d763220636f6e74657874" +
                "1111111111111111111111111111111111111111111111111111111111111111" +
                "0b636c69656e742d30303031" +
                "403131313131313131313131313131313131313131313131313131313131313131" +
                "3131313131313131313131313131313131313131313131313131313131313131",
            hex(vector.context),
        )
        assertEquals(
            "6f72636861726470616e652d706169722d7632207472616e736372697074" +
                "010b636c69656e742d30303031" +
                "403131313131313131313131313131313131313131313131313131313131313131" +
                "3131313131313131313131313131313131313131313131313131313131313131" +
                "1111111111111111111111111111111111111111111111111111111111111111" +
                "2222222222222222222222222222222222222222222222222222222222222222" +
                "22222222222222222222222222222222" +
                "3333333333333333333333333333333333333333333333333333333333333333",
            hex(vector.transcript),
        )
        assertEquals(
            "0e7cdf77fa8aa9ba86095d7f714f272fa82aacfffe7caca2340cd85ab81a0409",
            hex(vector.kClient),
        )
        assertEquals(
            "404338640965774d34afa81544fc23c0c1d637538dfe529a86f70dd4c825630d",
            hex(vector.kServer),
        )
        assertEquals(
            "e7d3174612a1ccb477dcc4f1f07c1ac06da82a8c37d6769b2a47efedc7c19901",
            hex(vector.token),
        )
        assertEquals(
            "d02e89ebf41c8b9dfb69d01db6825ce87c119351dd43f4e2e01b514eb40bca3c",
            hex(vector.confirmC),
        )
        assertEquals(
            "c35b6fb5e363dca614d4a65f04c9558943651987392ff6d99bee400ca8d18f56",
            hex(vector.confirmS),
        )
    }

    @Test
    fun opa2ClientAndHostRoundTripWithCorrectPin() {
        val pin = "482190"
        val clientId = "client-0001"
        val binding = ByteArray(32) { 0x11 }
        val tracker = PinTracker(initialPin = pin)

        val clientToServer = PipedOutputStream()
        val serverInput = PipedInputStream(clientToServer, 4096)
        val serverToClient = PipedOutputStream()
        val clientInput = PipedInputStream(serverToClient, 4096)

        val pool = Executors.newFixedThreadPool(2)
        try {
            val clientFuture = pool.submit(
                Callable {
                    PairingV2Protocol.pairClient(
                        input = clientInput,
                        output = clientToServer,
                        pin = pin,
                        clientId = clientId,
                        channelBinding = binding,
                    )
                },
            )
            val serverFuture = pool.submit(
                Callable {
                    PairingV2Protocol.acceptPairing(
                        input = serverInput,
                        output = serverToClient,
                        channelBinding = binding,
                        pinTracker = tracker,
                    )
                },
            )

            val clientKey = clientFuture.get(5, TimeUnit.SECONDS)
            val serverResult = serverFuture.get(5, TimeUnit.SECONDS)

            assertEquals(PairingProtocolVersion.V2, serverResult.protocol)
            assertEquals(clientId, serverResult.clientId)
            assertArrayEquals(binding, clientKey.fingerprint)
            assertArrayEquals(clientKey.token, serverResult.token)
            assertFalse(clientKey.isPin)
        } finally {
            pool.shutdownNow()
        }
    }

    @Test
    fun opa2RejectsWrongPinAndRotatesAfterFiveAttempts() {
        val hostPin = "482190"
        val binding = ByteArray(32) { 0x11 }
        val tracker = PinTracker(initialPin = hostPin)

        for (attempt in 1..5) {
            val clientToServer = PipedOutputStream()
            val serverInput = PipedInputStream(clientToServer, 4096)
            val serverToClient = PipedOutputStream()
            val clientInput = PipedInputStream(serverToClient, 4096)
            val pool = Executors.newFixedThreadPool(2)
            try {
                val clientFuture = pool.submit(
                    Callable {
                        runCatching {
                            PairingV2Protocol.pairClient(
                                input = clientInput,
                                output = clientToServer,
                                pin = "123456",
                                clientId = "client-0001",
                                channelBinding = binding,
                            )
                        }.exceptionOrNull()
                    },
                )
                val serverFuture = pool.submit(
                    Callable {
                        runCatching {
                            PairingV2Protocol.acceptPairing(
                                input = serverInput,
                                output = serverToClient,
                                channelBinding = binding,
                                pinTracker = tracker,
                            )
                        }.exceptionOrNull()
                    },
                )
                val clientErr = clientFuture.get(5, TimeUnit.SECONDS)
                val serverErr = serverFuture.get(5, TimeUnit.SECONDS)
                if (attempt < 5) {
                    assertTrue("attempt $attempt client err=$clientErr", clientErr is PairingConfirmMismatchException)
                    assertTrue("attempt $attempt server err=$serverErr", serverErr is PairingConfirmMismatchException)
                    assertEquals(5 - attempt, tracker.attemptsRemaining())
                } else {
                    assertTrue("attempt 5 client err=$clientErr", clientErr is PairingTooManyAttemptsException)
                    assertTrue("attempt 5 server err=$serverErr", serverErr is PairingTooManyAttemptsException)
                }
            } finally {
                pool.shutdownNow()
            }
        }
        assertEquals(1, tracker.regenerations())
        assertNotEquals(hostPin, tracker.pin())
        assertEquals(5, tracker.attemptsRemaining())
    }

    @Test
    fun opa2PinSingleUseAnd120SecondExpiry() {
        var nowMs = 1_000L
        val tracker = PinTracker(initialPin = "482190", clockMs = { nowMs })
        tracker.beginAttempt()
        tracker.recordSuccess()
        try {
            tracker.beginAttempt()
            fail("consumed PIN must reject second attempt")
        } catch (_: PairingPinExpiredException) {
            // Expected
        }

        tracker.regenerate()
        tracker.beginAttempt()
        nowMs += 120_001L
        try {
            tracker.beginAttempt()
            fail("expired PIN must reject attempt after 120s")
        } catch (_: PairingPinExpiredException) {
            // Expected
        }
    }

    @Test
    fun opa2DetectsMitmCertificateSwap() {
        val pin = "482190"
        val clientBinding = ByteArray(32) { 0xAA.toByte() }
        val hostBinding = ByteArray(32) { 0xBB.toByte() }
        val tracker = PinTracker(initialPin = pin)

        val clientToServer = PipedOutputStream()
        val serverInput = PipedInputStream(clientToServer, 4096)
        val serverToClient = PipedOutputStream()
        val clientInput = PipedInputStream(serverToClient, 4096)
        val pool = Executors.newFixedThreadPool(2)
        try {
            val clientFuture = pool.submit(
                Callable {
                    runCatching {
                        PairingV2Protocol.pairClient(
                            input = clientInput,
                            output = clientToServer,
                            pin = pin,
                            clientId = "client-0001",
                            channelBinding = clientBinding,
                        )
                    }.exceptionOrNull()
                },
            )
            val serverFuture = pool.submit(
                Callable {
                    runCatching {
                        PairingV2Protocol.acceptPairing(
                            input = serverInput,
                            output = serverToClient,
                            channelBinding = hostBinding,
                            pinTracker = tracker,
                        )
                    }.exceptionOrNull()
                },
            )
            val clientErr = clientFuture.get(5, TimeUnit.SECONDS)
            val serverErr = serverFuture.get(5, TimeUnit.SECONDS)
            assertTrue("MITM client err=$clientErr", clientErr is PairingConfirmMismatchException)
            assertTrue("MITM server err=$serverErr", serverErr is PairingConfirmMismatchException)
        } finally {
            pool.shutdownNow()
        }
    }

    @Test
    fun opa2MalformedAndTruncatedFramesAreRejectedWithinBounds() {
        val binding = ByteArray(32) { 0x11 }
        val tracker = PinTracker(initialPin = "482190")

        // 1. Unsupported version (version = 2)
        val badVersionHello = byteArrayOf(
            'O'.code.toByte(),
            'P'.code.toByte(),
            'A'.code.toByte(),
            '2'.code.toByte(),
            2,
            4,
        )
        val out1 = ByteArrayOutputStream()
        val err1 = runCatching {
            PairingV2Protocol.acceptPairing(ByteArrayInputStream(badVersionHello), out1, binding, tracker)
        }.exceptionOrNull()
        assertTrue(
            "expected PairingUnsupportedVersionException, got $err1",
            err1 is PairingUnsupportedVersionException,
        )
        assertArrayEquals(
            byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), 'E'.code.toByte(), 5, 2),
            out1.toByteArray(),
        )

        // 2. Oversized client_id length (65 > MAX_CLIENT_ID_LEN) rejected before allocation
        val oversizedIdHello = byteArrayOf(
            'O'.code.toByte(),
            'P'.code.toByte(),
            'A'.code.toByte(),
            '2'.code.toByte(),
            1,
            65,
        )
        val out2 = ByteArrayOutputStream()
        val err2 = runCatching {
            PairingV2Protocol.acceptPairing(ByteArrayInputStream(oversizedIdHello), out2, binding, tracker)
        }.exceptionOrNull()
        assertTrue("expected PairingMalformedException, got $err2", err2 is PairingMalformedException)
        assertArrayEquals(
            byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), 'E'.code.toByte(), 6, 0),
            out2.toByteArray(),
        )

        // 3. Zero client_id length rejected
        val zeroIdHello = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '2'.code.toByte(), 1, 0)
        val out3 = ByteArrayOutputStream()
        val err3 = runCatching {
            PairingV2Protocol.acceptPairing(ByteArrayInputStream(zeroIdHello), out3, binding, tracker)
        }.exceptionOrNull()
        assertTrue("expected PairingMalformedException, got $err3", err3 is PairingMalformedException)
    }

    @Test
    fun v2ClientNeverFallsBackSilentlyToOpa1() {
        val binding = ByteArray(32) { 0x11 }

        // Case A: Silent v1 host closes stream on OPA2 hello (EOF on first byte)
        val errEof = runCatching {
            PairingV2Protocol.pairClient(
                input = ByteArrayInputStream(ByteArray(0)),
                output = ByteArrayOutputStream(),
                pin = "482190",
                clientId = "client-0001",
                channelBinding = binding,
            )
        }.exceptionOrNull()
        assertTrue(
            "expected LegacyPairingRequiredException on EOF, got $errEof",
            errEof is LegacyPairingRequiredException,
        )

        // Case B: Server replies with OPA1\x01
        val opa1Reply = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte(), 1)
        val errOpa1 = runCatching {
            PairingV2Protocol.pairClient(
                input = ByteArrayInputStream(opa1Reply),
                output = ByteArrayOutputStream(),
                pin = "482190",
                clientId = "client-0001",
                channelBinding = binding,
            )
        }.exceptionOrNull()
        assertTrue(
            "expected LegacyPairingRequiredException on OPA1, got $errOpa1",
            errOpa1 is LegacyPairingRequiredException,
        )

        // Case C: Server sends OPAE reason 4 (LegacyRejected)
        val opaeLegacy = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), 'E'.code.toByte(), 4, 0)
        val errAbort = runCatching {
            PairingV2Protocol.pairClient(
                input = ByteArrayInputStream(opaeLegacy),
                output = ByteArrayOutputStream(),
                pin = "482190",
                clientId = "client-0001",
                channelBinding = binding,
            )
        }.exceptionOrNull()
        assertTrue(
            "expected LegacyPairingRequiredException on OPAE(4), got $errAbort",
            errAbort is LegacyPairingRequiredException,
        )
    }

    @Test
    fun hostAcceptsStoredV2ClientTokensOnLaterOpa1ReconnectEvenWhenLegacyDisabled() {
        val binding = ByteArray(32) { 0x11 }
        val enrolledToken = ByteArray(32) { 0x77 }
        val tracker = PinTracker(initialPin = "482190")

        // Reconnect using stored v2 token over OPA1 when allowLegacyPairing = false
        val opa1Reconnect = ByteArrayOutputStream().apply {
            write(byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte()))
            write(enrolledToken)
        }.toByteArray()
        val serverOut = ByteArrayOutputStream()
        val result = PairingV2Protocol.acceptPairing(
            input = ByteArrayInputStream(opa1Reconnect),
            output = serverOut,
            channelBinding = binding,
            pinTracker = tracker,
            storedTokens = listOf(enrolledToken),
            allowLegacyPairing = false,
        )
        assertEquals(PairingProtocolVersion.V1, result.protocol)
        assertArrayEquals(enrolledToken, result.token)
        assertArrayEquals(
            byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte(), 1),
            serverOut.toByteArray(),
        )

        // Legacy PIN-derived OPA1 token must be rejected when allowLegacyPairing = false
        val legacyPinToken = PairingKey.parse("482190")!!.token
        val opa1LegacyPin = ByteArrayOutputStream().apply {
            write(byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte()))
            write(legacyPinToken)
        }.toByteArray()
        val legacyErr = runCatching {
            PairingV2Protocol.acceptPairing(
                input = ByteArrayInputStream(opa1LegacyPin),
                output = ByteArrayOutputStream(),
                channelBinding = binding,
                pinTracker = tracker,
                storedTokens = listOf(enrolledToken),
                allowLegacyPairing = false,
            )
        }.exceptionOrNull()
        assertTrue(
            "expected LegacyPairingRequiredException, got $legacyErr",
            legacyErr is LegacyPairingRequiredException,
        )
    }

    @Test
    fun extra09AuthenticateSavesAndRestoresCallerSoTimeout() {
        val recordedTimeouts = mutableListOf<Int>()
        val fakeSocket = object : Socket() {
            private var currentTimeout = 10_000

            override fun setSoTimeout(timeout: Int) {
                currentTimeout = timeout
                recordedTimeouts.add(timeout)
            }

            override fun getSoTimeout(): Int = currentTimeout
        }

        PairingV2Protocol.authenticateSocketWithTimeoutRestore(fakeSocket, authTimeoutMs = 10_000) {
            assertEquals(10_000, fakeSocket.soTimeout)
        }
        assertEquals("caller timeout must be restored, not zeroed", 10_000, fakeSocket.soTimeout)
    }

    @Test
    fun secretsAreRedactedFromToString() {
        val secretPin = "482190"
        val secretToken = ByteArray(32) { 0x5A }
        val keyFromPin = PairingKey.parse(secretPin)!!
        val keyFromParts = PairingKey.fromParts(ByteArray(32) { 0x11 }, secretToken)
        val tracker = PinTracker(initialPin = secretPin)
        val serverResult = ServerPairingResult(PairingProtocolVersion.V2, "client-0001", secretToken)

        val combined = listOf(
            keyFromPin.toString(),
            keyFromParts.toString(),
            tracker.toString(),
            serverResult.toString(),
        ).joinToString(" | ")

        assertFalse("PIN must never appear in toString()", combined.contains(secretPin))
        assertFalse("token hex must never appear in toString()", combined.contains(hex(secretToken)))
    }
}
