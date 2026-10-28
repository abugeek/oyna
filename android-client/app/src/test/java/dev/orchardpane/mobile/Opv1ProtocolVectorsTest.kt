package dev.orchardpane.mobile

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.InputStream
import java.math.BigInteger

class Opv1ProtocolVectorsTest {

    @Test
    fun conformanceVectorsFromCorpus() {
        val stream: InputStream = javaClass.classLoader?.getResourceAsStream("opv1-vectors.json")
            ?: error("resource opv1-vectors.json not found in test classpath")
        val jsonText = stream.bufferedReader().use { it.readText() }
        val array = JSONArray(jsonText)
        assertTrue("vector corpus must contain entries", array.length() > 0)

        var expectedErrors = 0
        var expectedDecoded = 0
        for (i in 0 until array.length()) {
            if (array.getJSONObject(i).has("error")) {
                expectedErrors++
            } else {
                expectedDecoded++
            }
        }

        var decodedCount = 0
        var errorCount = 0

        for (i in 0 until array.length()) {
            val entry = array.getJSONObject(i)
            val name = entry.getString("name")
            val version = entry.getInt("version")
            assertEquals(1, version)
            val description = entry.getString("description")
            assertTrue(description.isNotEmpty())
            val hex = entry.getString("hex")
            val bytes = hexToBytes(hex)

            if (entry.has("error")) {
                errorCount++
                assertErrorEntry(name, bytes, entry.getString("error"))
            } else {
                decodedCount++
                assertDecodedEntry(name, bytes, entry.getJSONObject("decoded"))
            }
        }

        assertEquals("valid decodable frames count mismatch", expectedDecoded, decodedCount)
        assertEquals("error cases count mismatch", expectedErrors, errorCount)
    }

    @Test
    fun timingPayloadCompatAndStages() {
        fun makePayload(length: Int): ByteArray {
            val full = ByteArray(80)
            val b = java.nio.ByteBuffer.wrap(full).order(java.nio.ByteOrder.BIG_ENDIAN)
            b.putInt(7) // framePts
            b.putLong(1000L) // captureHostUs
            b.putLong(9000L) // sendHostUs
            b.putInt(8000) // estimateUs
            b.putInt(900) // captureUs
            b.putInt(3500) // encodeUs
            b.putInt(120) // sendUs
            b.putInt(0) // reserved
            // window: capture, encode, send [p50, p95, p99]
            b.putInt(1000); b.putInt(1100); b.putInt(1200)
            b.putInt(4000); b.putInt(4300); b.putInt(4400)
            b.putInt(200); b.putInt(220); b.putInt(240)
            b.putInt(58) // samples
            return if (length <= 80) full.copyOf(length) else full.copyOf(length)
        }

        assertNull("payload < 24 must return null", Opv1Protocol.TimingPayload.parse(makePayload(23)))

        val p24 = Opv1Protocol.TimingPayload.parse(makePayload(24))
        assertNotNull("payload 24 must parse", p24)
        assertEquals(7L, p24?.framePts)
        assertEquals(1000L, p24?.captureHostUs)
        assertEquals(9000L, p24?.sendHostUs)
        assertEquals(8000L, p24?.estimateUs)
        assertNull(p24?.captureUs)
        assertNull(p24?.hostWindow)
        assertArrayEquals(makePayload(24), p24?.encode())

        val p39 = Opv1Protocol.TimingPayload.parse(makePayload(39))
        assertNotNull(p39)
        assertNull(p39?.captureUs)
        assertNull(p39?.hostWindow)

        val p40 = Opv1Protocol.TimingPayload.parse(makePayload(40))
        assertNotNull(p40)
        assertEquals(900L, p40?.captureUs)
        assertEquals(3500L, p40?.encodeUs)
        assertEquals(120L, p40?.sendUs)
        assertNull(p40?.hostWindow)
        assertArrayEquals(makePayload(40), p40?.encode())

        val p79 = Opv1Protocol.TimingPayload.parse(makePayload(79))
        assertNotNull(p79)
        assertEquals(900L, p79?.captureUs)
        assertNull(p79?.hostWindow)

        val p80 = Opv1Protocol.TimingPayload.parse(makePayload(80))
        assertNotNull(p80)
        assertEquals(900L, p80?.captureUs)
        assertEquals(3500L, p80?.encodeUs)
        assertEquals(120L, p80?.sendUs)
        val window = p80?.hostWindow
        assertNotNull(window)
        assertEquals(1000L, window?.capture?.p50Us)
        assertEquals(1100L, window?.capture?.p95Us)
        assertEquals(1200L, window?.capture?.p99Us)
        assertEquals(4000L, window?.encode?.p50Us)
        assertEquals(4300L, window?.encode?.p95Us)
        assertEquals(4400L, window?.encode?.p99Us)
        assertEquals(200L, window?.send?.p50Us)
        assertEquals(220L, window?.send?.p95Us)
        assertEquals(240L, window?.send?.p99Us)
        assertEquals(58L, window?.samples)
        assertArrayEquals(makePayload(80), p80?.encode())

        val p85 = Opv1Protocol.TimingPayload.parse(makePayload(85))
        assertNotNull(p85)
        assertEquals(p80, p85)
    }

    private fun assertErrorEntry(name: String, bytes: ByteArray, expectedCode: String) {
        try {
            Opv1Protocol.decodePacket(bytes)
            fail("$name: expected Opv1Exception with code $expectedCode, but decode succeeded")
        } catch (e: Opv1Exception) {
            assertEquals("$name: error code mismatch", expectedCode, e.code)
        }
        try {
            Opv1Protocol.decodePacketExact(bytes)
            fail("$name: expected decodePacketExact to throw")
        } catch (e: Opv1Exception) {
            assertTrue(
                "$name: expected exact error or payload_length_mismatch",
                e.code == expectedCode || e.code == Opv1Protocol.ERROR_PAYLOAD_LENGTH_MISMATCH,
            )
        }
    }

    private fun assertDecodedEntry(name: String, bytes: ByteArray, decoded: JSONObject) {
        val expectedType = decoded.getString("type")
        val expectedTypeId = decoded.getInt("type_id")
        val expectedFlags = decoded.getInt("flags")
        val expectedReserved = decoded.getInt("reserved")
        val expectedSequence = decoded.getLong("sequence")
        val expectedPayloadLen = decoded.getInt("payload_len")
        val expectedConsumed = decoded.getInt("consumed")
        val expectedPayloadHex = decoded.getString("payload_hex")

        val packet = Opv1Protocol.decodePacket(bytes)
        assertEquals("$name: type name", expectedType, packet.kind.wireName)
        assertEquals("$name: type id", expectedTypeId, packet.kind.wireId)
        assertEquals("$name: flags", expectedFlags, packet.flags)
        assertEquals("$name: reserved", expectedReserved, packet.reserved)
        assertEquals("$name: sequence", expectedSequence, packet.sequence)
        assertEquals("$name: payload_len", expectedPayloadLen, packet.payloadLen)
        assertEquals("$name: consumed", expectedConsumed, packet.consumed)
        assertEquals("$name: payload length", expectedPayloadLen, packet.payload.size)
        assertEquals("$name: payload hex", expectedPayloadHex, bytesToHex(packet.payload))

        assertU64Fields(name, packet.payload, decoded.getJSONObject("u64_fields"))

        if (packet.consumed == bytes.size) {
            val reEncoded = Opv1Protocol.encode(packet)
            assertArrayEquals("$name: round-trip re-encode mismatch", bytes, reEncoded)
            val exactPacket = Opv1Protocol.decodePacketExact(bytes)
            assertEquals(packet, exactPacket)
        } else {
            try {
                Opv1Protocol.decodePacketExact(bytes)
                fail("$name: expected decodePacketExact to reject trailing bytes")
            } catch (e: Opv1Exception) {
                assertEquals(Opv1Protocol.ERROR_PAYLOAD_LENGTH_MISMATCH, e.code)
            }
        }
    }

    private fun assertU64Fields(name: String, payload: ByteArray, u64Fields: JSONObject) {
        val keys = u64Fields.keys()
        while (keys.hasNext()) {
            val key = keys.next()
            val expectedU64Str = u64Fields.getString(key)
            val actualU64: BigInteger = when (key) {
                "pts_us" -> BigInteger(1, payload.copyOfRange(0, 8))
                "client_send_us" -> BigInteger(1, payload.copyOfRange(0, 8))
                "host_recv_us" -> BigInteger(1, payload.copyOfRange(8, 16))
                "host_send_us" -> BigInteger(1, payload.copyOfRange(16, 24))
                "capture_host_us" -> BigInteger(1, payload.copyOfRange(4, 12))
                "send_host_us" -> BigInteger(1, payload.copyOfRange(12, 20))
                else -> error("$name: unhandled u64_field $key")
            }
            assertEquals("$name: u64_field $key", expectedU64Str, actualU64.toString())
        }
    }

    @Test
    fun disagreementD04MaxPayloadLimitAndD05HelloPolicy() {
        // Framing enforces 16 MiB maximum payload
        val header16Mib = Opv1Protocol.Header(
            kind = Opv1Protocol.PacketType.Video,
            flags = 0,
            reserved = 0,
            sequence = 0L,
            payloadLen = Opv1Protocol.MAX_OPV1_PAYLOAD,
        )
        assertEquals(Opv1Protocol.MAX_OPV1_PAYLOAD, header16Mib.payloadLen)

        // Declared payload of 16 MiB + 1 must be rejected before allocating
        val oversizeBytes = ByteArray(16)
        Opv1Protocol.MAGIC.copyInto(oversizeBytes, 0)
        oversizeBytes[4] = Opv1Protocol.PacketType.Video.wireId.toByte()
        // 16 * 1024 * 1024 + 1 = 0x01000001
        oversizeBytes[12] = 0x01
        oversizeBytes[13] = 0x00
        oversizeBytes[14] = 0x00
        oversizeBytes[15] = 0x01

        try {
            Opv1Protocol.decodeHeader(oversizeBytes)
            fail("expected length_exceeds_max for payload > 16 MiB")
        } catch (e: Opv1Exception) {
            assertEquals(Opv1Protocol.ERROR_LENGTH_EXCEEDS_MAX, e.code)
        }

        // D-05: Hello over 4096 bytes is valid framing but subject to application policy
        val largeHelloPayload = ByteArray(4097)
        largeHelloPayload[0] = 0
        largeHelloPayload[1] = 1 // version 1
        largeHelloPayload[2] = 1 // codec
        val helloPacketBytes = Opv1Protocol.encode(
            kind = Opv1Protocol.PacketType.Hello,
            flags = 0,
            payload = largeHelloPayload,
        )
        val decoded = Opv1Protocol.decodePacket(helloPacketBytes)
        assertEquals(4097, decoded.payloadLen)
        // Application policy: reject if hello payload exceeds 4096
        val helloAppPolicyAccept = decoded.payload.size <= 4096
        assertFalse("application policy must reject hello payload > 4096", helloAppPolicyAccept)
    }

    @Test
    fun disagreementD07HelloAckMinimumLength21() {
        // Minimum length is 21 bytes. Senders emit 21, 24, 25, or 41.
        val ack9 = ByteArray(9)
        ack9[0] = 0 // status ok
        // In the old implementation, 9 bytes was accepted by StreamClient.
        // Under D-07, 9 bytes is below client minimum (21 bytes).
        assertNull("9-byte helloAck must be rejected", Opv1Protocol.HelloAckPayload.parse(ack9))

        // 20 bytes is also rejected
        val ack20 = ByteArray(20)
        assertNull("20-byte helloAck must be rejected", Opv1Protocol.HelloAckPayload.parse(ack20))

        // 21 bytes (legacy ack through input space byte default)
        val ack21 = ByteArray(21)
        val parsed21 = Opv1Protocol.HelloAckPayload.parse(ack21)
        assertNotNull("21-byte helloAck must be accepted", parsed21)
        assertEquals(0, parsed21?.inputSpace)

        // 24 bytes (legacy ack through source port)
        val ack24 = ByteArray(24)
        val parsed24 = Opv1Protocol.HelloAckPayload.parse(ack24)
        assertNotNull("24-byte helloAck must be accepted", parsed24)

        // 25 bytes (standard ack through uplink flags)
        val ack25 = ByteArray(25)
        val parsed25 = Opv1Protocol.HelloAckPayload.parse(ack25)
        assertNotNull("25-byte helloAck must be accepted", parsed25)

        // 41 bytes with nonce flag (bit 1 of uplink flags = 0x02)
        val ack41 = ByteArray(41)
        ack41[24] = 0x02 // session keys flag
        val parsed41 = Opv1Protocol.HelloAckPayload.parse(ack41)
        assertNotNull("41-byte helloAck with nonce must be accepted", parsed41)
        assertNotNull(parsed41?.sessionNonce)

        // Session keys flag set but fewer than 41 bytes is malformed
        val ackMalformed = ByteArray(25)
        ackMalformed[24] = 0x02
        assertNull(
            "helloAck with session keys flag but no nonce must be rejected",
            Opv1Protocol.HelloAckPayload.parse(ackMalformed),
        )
    }

    @Test
    fun disagreementD08UnknownMouseActionIgnored() {
        val validActionBytes = Opv1Protocol.MousePayload.encode(
            x = 100, y = 200, buttons = 1, action = Opv1Protocol.MousePayload.ACTION_DOWN,
        )
        assertNotNull(Opv1Protocol.MousePayload.parse(validActionBytes))

        // Action 7 is unknown: must be ignored (parse returns null, never inject, connection stays open)
        val unknownActionBytes = validActionBytes.clone()
        unknownActionBytes[5] = 7.toByte()
        assertNull(
            "unknown mouse action must return null to ignore injection",
            Opv1Protocol.MousePayload.parse(unknownActionBytes),
        )
    }

    @Test
    fun disagreementD09UnknownControlCommandIgnored() {
        val unknownCommandBytes = byteArrayOf(99.toByte(), 0, 0, 0, 5)
        val parsed = Opv1Protocol.ControlPayload.parse(unknownCommandBytes)
        assertNotNull(parsed)
        assertEquals(99, parsed?.command)
        assertEquals(5L, parsed?.value)
        // Host should ignore unknown command without closing connection
    }

    @Test
    fun disagreementD10NackTrailingBytesRejected() {
        val validNack = Opv1Protocol.NackPayload.encode(100, 1, byteArrayOf(1, 2, 3))
        assertEquals(7 + 3, validNack.size)
        assertNotNull(Opv1Protocol.NackPayload.parse(validNack))

        // Trailing byte after declared nack indices
        val trailingNack = validNack.copyOf(validNack.size + 1)
        trailingNack[validNack.size] = 0xFF.toByte()
        assertNull("NACK with trailing byte must be rejected", Opv1Protocol.NackPayload.parse(trailingNack))

        // Count = 0 is invalid
        val zeroCountNack = validNack.clone()
        zeroCountNack[6] = 0
        assertNull("NACK with count 0 must be rejected", Opv1Protocol.NackPayload.parse(zeroCountNack))
    }

    @Test
    fun disagreementD11GamepadPacketType16() {
        val gamepadBytes = ByteArray(13)
        val packet = Opv1Protocol.encode(Opv1Protocol.PacketType.Gamepad, payload = gamepadBytes)
        val decoded = Opv1Protocol.decodePacket(packet)
        assertEquals(Opv1Protocol.PacketType.Gamepad, decoded.kind)
        assertEquals(16, decoded.kind.wireId)
        assertNotNull(Opv1Protocol.GamepadPayload.parse(decoded.payload))
    }

    @Test
    fun disagreementD12PingEmptyAndFull() {
        // Full 8-byte ping
        val fullPing = Opv1Protocol.PingPayload.encode(987_654_321L)
        assertEquals(987_654_321L, Opv1Protocol.PingPayload.parse(fullPing))

        // Empty ping: missing timestamp treated as 0
        assertEquals(0L, Opv1Protocol.PingPayload.parse(ByteArray(0)))

        // Short 4-byte ping: missing bytes zero-padded
        val shortPing = byteArrayOf(0, 0, 0, 1)
        val parsedShort = Opv1Protocol.PingPayload.parse(shortPing)
        assertEquals(0x0000000100000000L, parsedShort)
    }

    @Test
    fun disagreementD13ShortPongIgnored() {
        val fullPong = Opv1Protocol.PongPayload.encode(10L, 20L, 30L)
        assertEquals(24, fullPong.size)
        val parsed = Opv1Protocol.PongPayload.parse(fullPong)
        assertNotNull(parsed)
        assertEquals(10L, parsed?.clientSendUs)
        assertEquals(20L, parsed?.hostRecvUs)
        assertEquals(30L, parsed?.hostSendUs)

        // Shorter pong (< 24 bytes) must be ignored, not fatal
        val shortPong = fullPong.copyOf(23)
        assertNull("short pong must return null", Opv1Protocol.PongPayload.parse(shortPong))
    }

    @Test
    fun disagreementD14AudioEmptyPcmDropped() {
        // Valid PCM audio: 16-byte header + >= 1 whole frame (2 channels * 2 bytes = 4 bytes)
        val validPcm = ByteArray(16 + 4)
        validPcm[12] = 2 // channels = 2
        validPcm[13] = 1 // encoding = 1 (PCM)
        assertNotNull(Opv1Protocol.AudioPayload.parse(validPcm))

        // Empty PCM: 16-byte header with 0 body bytes must be dropped
        val emptyPcm = ByteArray(16)
        emptyPcm[12] = 2
        emptyPcm[13] = 1
        assertNull("empty PCM body must be dropped", Opv1Protocol.AudioPayload.parse(emptyPcm))

        // Incomplete PCM frame: 16 + 3 bytes (not multiple of 4)
        val partialPcm = ByteArray(16 + 3)
        partialPcm[12] = 2
        partialPcm[13] = 1
        assertNull("partial PCM frame must be dropped", Opv1Protocol.AudioPayload.parse(partialPcm))
    }

    @Test
    fun disagreementD15NoticeTruncationAndCap() {
        val asciiNotice = "Hello, world!"
        assertArrayEquals(
            asciiNotice.toByteArray(Charsets.UTF_8),
            Opv1Protocol.NoticePayload.encode(asciiNotice),
        )

        // Notice over 2048 bytes truncated at scalar boundary
        val longText = "A".repeat(3000)
        val encodedLong = Opv1Protocol.NoticePayload.encode(longText)
        assertEquals(2048, encodedLong.size)

        // Multi-byte Unicode scalar boundary check: '🦀' is 4 UTF-8 bytes
        // 511 * 4 = 2044 bytes, 512 * 4 = 2048 bytes
        val crabText = "🦀".repeat(600)
        val encodedCrab = Opv1Protocol.NoticePayload.encode(crabText)
        assertEquals(2048, encodedCrab.size)
        // Verify valid UTF-8 string decoding without replacement characters
        val decodedCrab = String(encodedCrab, Charsets.UTF_8)
        assertEquals(512, decodedCrab.codePoints().count().toInt())

        // If a scalar would overflow 2048 bytes:
        val textWithEndingCrab = "A".repeat(2047) + "🦀"
        val encodedEnding = Opv1Protocol.NoticePayload.encode(textWithEndingCrab)
        // 'A' * 2047 is 2047 bytes; adding '🦀' (4 bytes) would make 2051 > 2048, so it must stop at 2047 bytes
        assertEquals(2047, encodedEnding.size)
        assertEquals("A".repeat(2047), String(encodedEnding, Charsets.UTF_8))

        // Receiver cap: notice > 2048 is ignored
        assertNull(Opv1Protocol.NoticePayload.parse(ByteArray(2049)))
    }

    @Test
    fun disagreementD16SequencePreservedOnReencode() {
        val header = Opv1Protocol.Header(
            kind = Opv1Protocol.PacketType.Ping,
            flags = 0,
            reserved = 0,
            sequence = 0xDEADBEEFL,
            payloadLen = 0,
        )
        val packet = Opv1Protocol.Packet(header, ByteArray(0))
        val encoded = Opv1Protocol.encode(packet)
        val decoded = Opv1Protocol.decodePacket(encoded)
        assertEquals(0xDEADBEEFL, decoded.sequence)
    }

    @Test
    fun disagreementD17StreamConsumedVsExact() {
        // Buffer containing two packets concatenated
        val ping = Opv1Protocol.encode(
            Opv1Protocol.PacketType.Ping,
            payload = Opv1Protocol.PingPayload.encode(1L),
        )
        val pong = Opv1Protocol.encode(
            Opv1Protocol.PacketType.Pong,
            payload = Opv1Protocol.PongPayload.encode(1L, 2L, 3L),
        )
        val combined = ping + pong

        // decodePacket consumes only the first packet and returns consumed = ping.size
        val packet1 = Opv1Protocol.decodePacket(combined)
        assertEquals(Opv1Protocol.PacketType.Ping, packet1.kind)
        assertEquals(ping.size, packet1.consumed)

        // Remainder can be decoded next
        val packet2 = Opv1Protocol.decodePacket(combined, offset = packet1.consumed)
        assertEquals(Opv1Protocol.PacketType.Pong, packet2.kind)
        assertEquals(pong.size, packet2.consumed)

        // decodePacketExact rejects trailing bytes with payload_length_mismatch
        try {
            Opv1Protocol.decodePacketExact(combined)
            fail("expected decodePacketExact to reject concatenated buffer")
        } catch (e: Opv1Exception) {
            assertEquals(Opv1Protocol.ERROR_PAYLOAD_LENGTH_MISMATCH, e.code)
        }
    }

    private fun hexToBytes(hex: String): ByteArray {
        val len = hex.length
        val data = ByteArray(len / 2)
        var i = 0
        while (i < len) {
            data[i / 2] = ((Character.digit(hex[i], 16) shl 4) + Character.digit(hex[i + 1], 16)).toByte()
            i += 2
        }
        return data
    }

    private fun bytesToHex(bytes: ByteArray): String {
        val hexChars = "0123456789abcdef"
        val result = StringBuilder(bytes.size * 2)
        for (b in bytes) {
            val octet = b.toInt() and 0xFF
            result.append(hexChars[octet ushr 4])
            result.append(hexChars[octet and 0x0F])
        }
        return result.toString()
    }
}
