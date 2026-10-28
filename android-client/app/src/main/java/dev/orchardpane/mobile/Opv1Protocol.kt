package dev.orchardpane.mobile

import java.io.DataInputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * OPV1 TCP wire protocol framing and packet parser.
 *
 * Implements the byte-exact specification in docs/design/opv1-wire.md.
 * Header format:
 *   magic (4B "OPV1") + type (1B) + flags (1B) + reserved (2B) + sequence (4B) + payload_len (4B)
 * All framing fields are big-endian unsigned integers.
 * Maximum payload is 16 MiB (16,777,216 bytes).
 */
object Opv1Protocol {
    val MAGIC: ByteArray = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'V'.code.toByte(), '1'.code.toByte())
    const val HEADER_SIZE: Int = 16
    const val MAX_OPV1_PAYLOAD: Int = 16 * 1024 * 1024 // 16 MiB

    // Stable cross-language error codes
    const val ERROR_BAD_MAGIC: String = "bad_magic"
    const val ERROR_TRUNCATED: String = "truncated"
    const val ERROR_UNKNOWN_TYPE: String = "unknown_type"
    const val ERROR_LENGTH_EXCEEDS_MAX: String = "length_exceeds_max"
    const val ERROR_PAYLOAD_LENGTH_MISMATCH: String = "payload_length_mismatch"
    const val ERROR_BUFFER_TOO_SMALL: String = "buffer_too_small"

    sealed class PacketType(val wireId: Int, val wireName: String) {
        data object Hello : PacketType(1, "hello")
        data object HelloAck : PacketType(2, "helloAck")
        data object Video : PacketType(3, "video")
        data object Mouse : PacketType(4, "mouse")
        data object Key : PacketType(5, "key")
        data object Control : PacketType(6, "control")
        data object Ping : PacketType(7, "ping")
        data object Pong : PacketType(8, "pong")
        data object Nack : PacketType(9, "nack")
        data object Feedback : PacketType(10, "feedback")
        data object Timing : PacketType(11, "timing")
        data object Capabilities : PacketType(12, "capabilities")
        data object Audio : PacketType(13, "audio")
        data object Clipboard : PacketType(14, "clipboard")
        data object Notice : PacketType(15, "notice")
        data object Gamepad : PacketType(16, "gamepad")
        data class Unknown(val id: Int) : PacketType(id, "unknown")

        companion object {
            fun fromWire(value: Int): PacketType = when (value) {
                1 -> Hello
                2 -> HelloAck
                3 -> Video
                4 -> Mouse
                5 -> Key
                6 -> Control
                7 -> Ping
                8 -> Pong
                9 -> Nack
                10 -> Feedback
                11 -> Timing
                12 -> Capabilities
                13 -> Audio
                14 -> Clipboard
                15 -> Notice
                16 -> Gamepad
                else -> Unknown(value)
            }

            @Throws(Opv1Exception::class)
            fun tryFromWire(value: Int): PacketType = when (val type = fromWire(value)) {
                is Unknown -> throw Opv1Exception(ERROR_UNKNOWN_TYPE, "unknown OPV1 packet type $value")
                else -> type
            }
        }
    }

    data class Header(
        val kind: PacketType,
        val flags: Int,
        val reserved: Int,
        val sequence: Long,
        val payloadLen: Int,
    ) {
        val totalFrameSize: Int get() = HEADER_SIZE + payloadLen
    }

    data class Packet(
        val header: Header,
        val payload: ByteArray,
        val consumed: Int = HEADER_SIZE + payload.size,
        val recvUs: Long = 0L,
    ) {
        val kind: PacketType get() = header.kind
        val flags: Int get() = header.flags
        val reserved: Int get() = header.reserved
        val sequence: Long get() = header.sequence
        val payloadLen: Int get() = header.payloadLen

        override fun equals(other: Any?): Boolean {
            if (this === other) return true
            if (other !is Packet) return false
            return header == other.header &&
                payload.contentEquals(other.payload) &&
                consumed == other.consumed
        }

        override fun hashCode(): Int {
            var result = header.hashCode()
            result = 31 * result + payload.contentHashCode()
            result = 31 * result + consumed
            return result
        }
    }

    @Throws(Opv1Exception::class)
    fun decodeHeader(bytes: ByteArray, offset: Int = 0, length: Int = bytes.size - offset): Header {
        checkHeaderLength(length)
        if (!isOpv1Magic(bytes, offset)) {
            throw Opv1Exception(ERROR_BAD_MAGIC, "invalid OPV1 magic")
        }
        val typeId = bytes[offset + 4].toInt() and 0xFF
        val kind = PacketType.fromWire(typeId)
        val flags = bytes[offset + 5].toInt() and 0xFF
        val reserved = ((bytes[offset + 6].toInt() and 0xFF) shl 8) or (bytes[offset + 7].toInt() and 0xFF)
        val sequence = ((bytes[offset + 8].toLong() and 0xFF) shl 24) or
            ((bytes[offset + 9].toLong() and 0xFF) shl 16) or
            ((bytes[offset + 10].toLong() and 0xFF) shl 8) or
            (bytes[offset + 11].toLong() and 0xFF)
        val rawLen = ((bytes[offset + 12].toLong() and 0xFF) shl 24) or
            ((bytes[offset + 13].toLong() and 0xFF) shl 16) or
            ((bytes[offset + 14].toLong() and 0xFF) shl 8) or
            (bytes[offset + 15].toLong() and 0xFF)

        if (rawLen > MAX_OPV1_PAYLOAD) {
            throw Opv1Exception(
                ERROR_LENGTH_EXCEEDS_MAX,
                "OPV1 payload length $rawLen exceeds the $MAX_OPV1_PAYLOAD-byte maximum",
            )
        }
        return Header(kind, flags, reserved, sequence, rawLen.toInt())
    }

    @Throws(Opv1Exception::class)
    fun decodePacket(bytes: ByteArray, offset: Int = 0, length: Int = bytes.size - offset): Packet {
        val header = decodeHeader(bytes, offset, length)
        val total = HEADER_SIZE + header.payloadLen
        if (length < total) {
            throw Opv1Exception(
                ERROR_TRUNCATED,
                "truncated OPV1 frame: needed $total bytes, got $length",
            )
        }
        val payload = bytes.copyOfRange(offset + HEADER_SIZE, offset + total)
        return Packet(header, payload, total)
    }

    @Throws(Opv1Exception::class)
    fun decodePacket(buffer: ByteBuffer): Packet {
        val remaining = buffer.remaining()
        val temp = ByteArray(remaining)
        val pos = buffer.position()
        buffer.get(temp)
        try {
            val packet = decodePacket(temp, 0, remaining)
            buffer.position(pos + packet.consumed)
            return packet
        } catch (e: Opv1Exception) {
            buffer.position(pos)
            throw e
        }
    }

    @Throws(IOException::class)
    fun decodePacket(input: DataInputStream): Packet {
        val headerBytes = ByteArray(HEADER_SIZE)
        input.readFully(headerBytes)
        val header = decodeHeader(headerBytes, 0, HEADER_SIZE)
        val startNs = System.nanoTime()
        val payload = ByteArray(header.payloadLen)
        input.readFully(payload)
        val recvUs = ((System.nanoTime() - startNs) / 1000L).coerceAtLeast(0L)
        return Packet(header, payload, HEADER_SIZE + payload.size, recvUs)
    }

    @Throws(IOException::class)
    fun decodePacket(input: InputStream): Packet {
        val headerBytes = readBytesFully(input, HEADER_SIZE)
        val header = decodeHeader(headerBytes, 0, HEADER_SIZE)
        val startNs = System.nanoTime()
        val payload = readBytesFully(input, header.payloadLen)
        val recvUs = ((System.nanoTime() - startNs) / 1000L).coerceAtLeast(0L)
        return Packet(header, payload, HEADER_SIZE + payload.size, recvUs)
    }

    @Throws(Opv1Exception::class)
    fun decodePacketExact(bytes: ByteArray, offset: Int = 0, length: Int = bytes.size - offset): Packet {
        val packet = decodePacket(bytes, offset, length)
        if (packet.consumed != length) {
            throw Opv1Exception(
                ERROR_PAYLOAD_LENGTH_MISMATCH,
                "OPV1 payload length mismatch: expected ${packet.consumed}, got $length",
            )
        }
        return packet
    }

    @Throws(Opv1Exception::class)
    fun encode(packet: Packet): ByteArray {
        validatePayloadMatch(packet.header.payloadLen, packet.payload.size)
        val out = ByteArray(HEADER_SIZE + packet.payload.size)
        encodeInto(out, 0, packet.header, packet.payload)
        return out
    }

    @Throws(Opv1Exception::class)
    fun encode(
        kind: PacketType,
        flags: Int = 0,
        payload: ByteArray = ByteArray(0),
        sequence: Long = 0L,
        reserved: Int = 0,
    ): ByteArray {
        val header = Header(kind, flags, reserved, sequence, payload.size)
        return encode(Packet(header, payload, HEADER_SIZE + payload.size))
    }

    @Throws(Opv1Exception::class)
    fun encodeInto(
        destination: ByteArray,
        destOffset: Int = 0,
        header: Header,
        payload: ByteArray,
    ): Int {
        val total = HEADER_SIZE + payload.size
        validateEncodeBounds(destination.size - destOffset, total)
        validatePayloadMatch(header.payloadLen, payload.size)

        MAGIC.copyInto(destination, destOffset)
        destination[destOffset + 4] = header.kind.wireId.toByte()
        destination[destOffset + 5] = header.flags.toByte()
        destination[destOffset + 6] = (header.reserved ushr 8).toByte()
        destination[destOffset + 7] = header.reserved.toByte()
        destination[destOffset + 8] = (header.sequence ushr 24).toByte()
        destination[destOffset + 9] = (header.sequence ushr 16).toByte()
        destination[destOffset + 10] = (header.sequence ushr 8).toByte()
        destination[destOffset + 11] = header.sequence.toByte()
        destination[destOffset + 12] = (payload.size ushr 24).toByte()
        destination[destOffset + 13] = (payload.size ushr 16).toByte()
        destination[destOffset + 14] = (payload.size ushr 8).toByte()
        destination[destOffset + 15] = payload.size.toByte()
        payload.copyInto(destination, destOffset + HEADER_SIZE)
        return total
    }

    // --- Application payload models & codecs ---

    data class HelloPayload(
        val version: Int,
        val codec: Int,
        val flags: Int,
        val width: Int,
        val height: Int,
        val fps: Int,
        val bitrateKbps: Int,
        val quality: Int? = null,
        val udpPort: Int? = null,
        val udpSession: Int? = null,
        val codecMask: Int? = null,
    ) {
        val matchRefresh: Boolean get() = (flags and 0x01) != 0
        val requestUdp: Boolean get() = (flags and 0x02) != 0
        val sessionKeys: Boolean get() = (flags and 0x04) != 0

        fun encode(): ByteArray {
            val hasUdp = requestUdp && udpPort != null && udpSession != null
            val baseLen = if (hasUdp) 21 else (if (quality != null) 15 else 14)
            val totalLen = baseLen + (if (codecMask != null) 1 else 0)
            val out = ByteArray(totalLen)
            val b = ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN)
            b.putShort(version.toShort())
            b.put(codec.toByte())
            b.put(flags.toByte())
            b.putShort(width.toShort())
            b.putShort(height.toShort())
            b.putShort(fps.toShort())
            b.putInt(bitrateKbps)
            if (quality != null) {
                out[14] = quality.toByte()
            }
            if (hasUdp) {
                b.position(15)
                b.putShort(udpPort.toShort())
                b.putInt(udpSession)
                if (codecMask != null) {
                    out[21] = codecMask.toByte()
                }
            } else if (codecMask != null) {
                out[15] = codecMask.toByte()
            }
            return out
        }

        companion object {
            fun parse(payload: ByteArray): HelloPayload? {
                if (payload.size < 14) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                val version = b.getShort(0).toInt() and 0xFFFF
                val codec = payload[2].toInt() and 0xFF
                val flags = payload[3].toInt() and 0xFF
                val width = b.getShort(4).toInt() and 0xFFFF
                val height = b.getShort(6).toInt() and 0xFFFF
                val fps = b.getShort(8).toInt() and 0xFFFF
                val bitrateKbps = b.getInt(10)
                val quality = if (payload.size >= 15) payload[14].toInt() and 0xFF else null
                val hasUdp = (flags and 0x02) != 0
                if (hasUdp && payload.size < 21) return null
                val udpPort = if (hasUdp && payload.size >= 21) b.getShort(15).toInt() and 0xFFFF else null
                val udpSession = if (hasUdp && payload.size >= 21) b.getInt(17) else null
                val maskOffset = if (hasUdp) 21 else 15
                val codecMask = if (payload.size > maskOffset) payload[maskOffset].toInt() and 0xFF else null
                return HelloPayload(
                    version, codec, flags, width, height, fps, bitrateKbps, quality, udpPort, udpSession, codecMask,
                )
            }
        }
    }

    data class HelloAckPayload(
        val status: Int,
        val codec: Int,
        val width: Int,
        val height: Int,
        val fps: Int,
        val displayId: Long,
        val displayWidthPts: Float,
        val displayHeightPts: Float,
        val transport: Int,
        val inputSpace: Int,
        val udpSourcePort: Int = 0,
        val uplinkFlags: Int = 0,
        val sessionNonce: ByteArray? = null,
    ) {
        val isOk: Boolean get() = status == 0
        val isUdp: Boolean get() = transport == 1
        val isDesktopPoints: Boolean get() = inputSpace == 1
        val uplinkNack: Boolean get() = (uplinkFlags and 0x01) != 0
        val sessionKeys: Boolean get() = (uplinkFlags and 0x02) != 0

        fun encode(): ByteArray {
            val hasNonce = sessionKeys && sessionNonce != null && sessionNonce.size == 16
            val len = if (hasNonce) 41 else (if (uplinkFlags != 0 || udpSourcePort != 0) 25 else 22)
            val out = ByteArray(len)
            val b = ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN)
            b.put(status.toByte())
            b.put(codec.toByte())
            b.putShort(width.toShort())
            b.putShort(height.toShort())
            b.putShort(fps.toShort())
            b.putInt(displayId.toInt())
            b.putFloat(displayWidthPts)
            b.putFloat(displayHeightPts)
            b.put(transport.toByte())
            b.put(inputSpace.toByte())
            if (len >= 25) {
                b.putShort(udpSourcePort.toShort())
                b.put(uplinkFlags.toByte())
            }
            if (hasNonce) {
                sessionNonce.copyInto(out, 25)
            }
            return out
        }

        companion object {
            // D-07: Minimum ack length is 21 bytes. Senders emit 21, 24, 25, or 41.
            fun parse(payload: ByteArray): HelloAckPayload? {
                if (payload.size < 21) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                val status = payload[0].toInt() and 0xFF
                val codec = payload[1].toInt() and 0xFF
                val width = b.getShort(2).toInt() and 0xFFFF
                val height = b.getShort(4).toInt() and 0xFFFF
                val fps = b.getShort(6).toInt() and 0xFFFF
                val displayId = b.getInt(8).toLong() and 0xFFFFFFFFL
                val displayWidthPts = b.getFloat(12)
                val displayHeightPts = b.getFloat(16)
                val transport = payload[20].toInt() and 0xFF
                val inputSpace = if (payload.size >= 22) payload[21].toInt() and 0xFF else 0
                val udpSourcePort = if (payload.size >= 24) b.getShort(22).toInt() and 0xFFFF else 0
                val uplinkFlags = if (payload.size >= 25) payload[24].toInt() and 0xFF else 0
                val sessionNonce = if ((uplinkFlags and 0x02) != 0) {
                    if (payload.size < 41) return null // malformed: nonce flag without 16-byte nonce
                    payload.copyOfRange(25, 41)
                } else {
                    null
                }
                return HelloAckPayload(
                    status, codec, width, height, fps, displayId, displayWidthPts, displayHeightPts,
                    transport, inputSpace, udpSourcePort, uplinkFlags, sessionNonce,
                )
            }
        }
    }

    data class VideoPayload(
        val ptsUs: Long,
        val keyframe: Boolean,
        val accessUnit: ByteArray,
    ) {
        companion object {
            fun parse(payload: ByteArray): VideoPayload? {
                if (payload.size < 12) return null
                val ptsUs = ByteBuffer.wrap(payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                val keyframe = (payload[8].toInt() and 1) != 0
                val accessUnit = payload.copyOfRange(12, payload.size)
                return VideoPayload(ptsUs, keyframe, accessUnit)
            }

            fun encode(ptsUs: Long, keyframe: Boolean, accessUnit: ByteArray): ByteArray {
                val out = ByteArray(12 + accessUnit.size)
                ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN).putLong(ptsUs)
                out[8] = if (keyframe) 1 else 0
                accessUnit.copyInto(out, 12)
                return out
            }
        }
    }

    data class MousePayload(
        val x: Int,
        val y: Int,
        val buttons: Int,
        val action: Int,
        val scrollX: Int,
        val scrollY: Int,
    ) {
        companion object {
            const val ACTION_MOVE = 0
            const val ACTION_DOWN = 1
            const val ACTION_UP = 2
            const val ACTION_SCROLL = 3
            const val ACTION_RELATIVE = 4

            fun parse(payload: ByteArray): MousePayload? {
                if (payload.size < 12) return null
                val action = payload[5].toInt() and 0xFF
                if (action !in 0..4) return null // D-08: unknown mouse action ignored
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                val x = b.getShort(0).toInt()
                val y = b.getShort(2).toInt()
                val buttons = payload[4].toInt() and 0xFF
                val scrollX = b.getShort(8).toInt()
                val scrollY = b.getShort(10).toInt()
                return MousePayload(x, y, buttons, action, scrollX, scrollY)
            }

            fun encode(
                x: Int,
                y: Int,
                buttons: Int,
                action: Int,
                scrollX: Int = 0,
                scrollY: Int = 0,
            ): ByteArray {
                val out = ByteArray(12)
                ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN).apply {
                    putShort(x.toShort())
                    putShort(y.toShort())
                    put(buttons.toByte())
                    put(action.toByte())
                    putShort(0) // reserved
                    putShort(scrollX.toShort())
                    putShort(scrollY.toShort())
                }
                return out
            }
        }
    }

    data class KeyPayload(
        val down: Boolean,
        val keysym: Long,
    ) {
        companion object {
            fun parse(payload: ByteArray): KeyPayload? {
                if (payload.size < 6) return null
                val down = payload[0].toInt() != 0
                val keysym = ByteBuffer.wrap(payload, 2, 4).order(ByteOrder.BIG_ENDIAN).int.toLong() and 0xFFFFFFFFL
                return KeyPayload(down, keysym)
            }

            fun encode(down: Boolean, keysym: Long): ByteArray {
                val out = ByteArray(6)
                out[0] = if (down) 1 else 0
                out[1] = 0
                ByteBuffer.wrap(out, 2, 4).order(ByteOrder.BIG_ENDIAN).putInt(keysym.toInt())
                return out
            }
        }
    }

    data class ControlPayload(
        val command: Int,
        val value: Long,
    ) {
        companion object {
            const val COMMAND_REQUEST_KEYFRAME = 1
            const val COMMAND_SET_BITRATE = 2
            const val COMMAND_SET_FPS = 3
            const val COMMAND_CAPABILITIES = 20
            const val COMMAND_AUDIO = 21
            const val COMMAND_SELECT_DISPLAY = 22
            const val COMMAND_CLIPBOARD_READ = 23

            fun parse(payload: ByteArray): ControlPayload? {
                if (payload.isEmpty()) return null
                val command = payload[0].toInt() and 0xFF
                val value = if (payload.size >= 5) {
                    ByteBuffer.wrap(payload, 1, 4).order(ByteOrder.BIG_ENDIAN).int.toLong() and 0xFFFFFFFFL
                } else {
                    0L
                }
                return ControlPayload(command, value)
            }

            fun encode(command: Int, value: Long? = null): ByteArray = if (value == null) {
                byteArrayOf(command.toByte())
            } else {
                val out = ByteArray(5)
                out[0] = command.toByte()
                ByteBuffer.wrap(out, 1, 4).order(ByteOrder.BIG_ENDIAN).putInt(value.toInt())
                out
            }
        }
    }

    object PingPayload {
        // D-12: Ping 0..8 bytes, missing bytes are 0
        fun parse(payload: ByteArray): Long {
            if (payload.isEmpty()) return 0L
            val b = ByteArray(8)
            payload.copyInto(b, 0, 0, minOf(8, payload.size))
            return ByteBuffer.wrap(b).order(ByteOrder.BIG_ENDIAN).long
        }

        fun encode(timestampUs: Long): ByteArray =
            ByteBuffer.allocate(8).order(ByteOrder.BIG_ENDIAN).putLong(timestampUs).array()
    }

    data class PongPayload(
        val clientSendUs: Long,
        val hostRecvUs: Long,
        val hostSendUs: Long,
    ) {
        companion object {
            // D-13: Short pong (< 24 bytes) ignored instead of fatal.
            fun parse(payload: ByteArray): PongPayload? {
                if (payload.size < 24) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                return PongPayload(b.getLong(0), b.getLong(8), b.getLong(16))
            }

            fun encode(clientSendUs: Long, hostRecvUs: Long, hostSendUs: Long): ByteArray {
                val out = ByteArray(24)
                ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN)
                    .putLong(clientSendUs)
                    .putLong(hostRecvUs)
                    .putLong(hostSendUs)
                return out
            }
        }
    }

    data class NackPayload(
        val frameId: Int,
        val groupId: Int,
        val indices: ByteArray,
    ) {
        companion object {
            // D-10: Payload is exactly 7 + n bytes; trailing bytes rejected.
            fun parse(payload: ByteArray): NackPayload? {
                if (payload.size < 7) return null
                val count = payload[6].toInt() and 0xFF
                if (count == 0 || payload.size != 7 + count) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                val frameId = b.getInt(0)
                val groupId = b.getShort(4).toInt() and 0xFFFF
                val indices = payload.copyOfRange(7, 7 + count)
                return NackPayload(frameId, groupId, indices)
            }

            fun encode(frameId: Int, groupId: Int, indices: ByteArray): ByteArray {
                require(indices.isNotEmpty() && indices.size <= 255) { "NACK indices must be in 1..255" }
                val out = ByteArray(7 + indices.size)
                ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN)
                    .putInt(frameId)
                    .putShort(groupId.toShort())
                    .put(indices.size.toByte())
                indices.copyInto(out, 7)
                return out
            }
        }
    }

    data class FeedbackPayload(
        val receivedPackets: Long,
        val lostPackets: Long,
        val nackRequests: Long,
        val fecRecoveredPackets: Long,
        val rttMs: Long,
        val arrivalGapP95Ms: Long,
        val decodeQueueDepth: Int,
        val playoutQueueDepth: Int,
    ) {
        companion object {
            fun parse(payload: ByteArray): FeedbackPayload? {
                if (payload.size < 28) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                return FeedbackPayload(
                    receivedPackets = b.getInt(0).toLong() and 0xFFFFFFFFL,
                    lostPackets = b.getInt(4).toLong() and 0xFFFFFFFFL,
                    nackRequests = b.getInt(8).toLong() and 0xFFFFFFFFL,
                    fecRecoveredPackets = b.getInt(12).toLong() and 0xFFFFFFFFL,
                    rttMs = b.getInt(16).toLong() and 0xFFFFFFFFL,
                    arrivalGapP95Ms = b.getInt(20).toLong() and 0xFFFFFFFFL,
                    decodeQueueDepth = b.getShort(24).toInt() and 0xFFFF,
                    playoutQueueDepth = b.getShort(26).toInt() and 0xFFFF,
                )
            }

            fun encode(payload: FeedbackPayload): ByteArray {
                val out = ByteArray(28)
                ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN)
                    .putInt(payload.receivedPackets.toInt())
                    .putInt(payload.lostPackets.toInt())
                    .putInt(payload.nackRequests.toInt())
                    .putInt(payload.fecRecoveredPackets.toInt())
                    .putInt(payload.rttMs.toInt())
                    .putInt(payload.arrivalGapP95Ms.toInt())
                    .putShort(payload.decodeQueueDepth.toShort())
                    .putShort(payload.playoutQueueDepth.toShort())
                return out
            }
        }
    }

    data class StageWindow(
        val p50Us: Long,
        val p95Us: Long,
        val p99Us: Long,
    )

    data class HostTimingWindow(
        val capture: StageWindow,
        val encode: StageWindow,
        val send: StageWindow,
        val samples: Long,
    )

    data class TimingPayload(
        val framePts: Long,
        val captureHostUs: Long,
        val sendHostUs: Long,
        val estimateUs: Long,
        val captureUs: Long? = null,
        val encodeUs: Long? = null,
        val sendUs: Long? = null,
        val hostWindow: HostTimingWindow? = null,
    ) {
        fun encode(): ByteArray {
            val totalSize = when {
                hostWindow != null -> 80
                captureUs != null || encodeUs != null || sendUs != null -> 40
                else -> 24
            }
            val out = ByteArray(totalSize)
            val b = ByteBuffer.wrap(out).order(ByteOrder.BIG_ENDIAN)
            b.putInt((framePts and 0xFFFFFFFFL).toInt())
            b.putLong(captureHostUs)
            b.putLong(sendHostUs)
            b.putInt((estimateUs and 0xFFFFFFFFL).toInt())
            if (totalSize >= 40) {
                b.putInt(((captureUs ?: 0L) and 0xFFFFFFFFL).toInt())
                b.putInt(((encodeUs ?: 0L) and 0xFFFFFFFFL).toInt())
                b.putInt(((sendUs ?: 0L) and 0xFFFFFFFFL).toInt())
                b.putInt(0) // reserved, must be 0
            }
            val window = hostWindow
            if (window != null && totalSize >= 80) {
                writeStageWindow(b, window.capture)
                writeStageWindow(b, window.encode)
                writeStageWindow(b, window.send)
                b.putInt((window.samples and 0xFFFFFFFFL).toInt())
            }
            return out
        }

        companion object {
            private fun writeStageWindow(b: ByteBuffer, stage: StageWindow) {
                b.putInt((stage.p50Us and 0xFFFFFFFFL).toInt())
                b.putInt((stage.p95Us and 0xFFFFFFFFL).toInt())
                b.putInt((stage.p99Us and 0xFFFFFFFFL).toInt())
            }

            private fun readStageWindow(b: ByteBuffer, offset: Int): StageWindow =
                StageWindow(
                    p50Us = b.getInt(offset).toLong() and 0xFFFFFFFFL,
                    p95Us = b.getInt(offset + 4).toLong() and 0xFFFFFFFFL,
                    p99Us = b.getInt(offset + 8).toLong() and 0xFFFFFFFFL,
                )

            fun parse(payload: ByteArray): TimingPayload? {
                if (payload.size < 24) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                val framePts = b.getInt(0).toLong() and 0xFFFFFFFFL
                val captureHostUs = b.getLong(4)
                val sendHostUs = b.getLong(12)
                val estimateUs = b.getInt(20).toLong() and 0xFFFFFFFFL
                if (payload.size < 40) {
                    return TimingPayload(framePts, captureHostUs, sendHostUs, estimateUs)
                }
                val captureUs = b.getInt(24).toLong() and 0xFFFFFFFFL
                val encodeUs = b.getInt(28).toLong() and 0xFFFFFFFFL
                val sendUs = b.getInt(32).toLong() and 0xFFFFFFFFL
                // bytes 36..40 are reserved, ignored on read
                if (payload.size < 80) {
                    return TimingPayload(
                        framePts, captureHostUs, sendHostUs, estimateUs,
                        captureUs, encodeUs, sendUs,
                    )
                }
                val hostWindow = HostTimingWindow(
                    capture = readStageWindow(b, 40),
                    encode = readStageWindow(b, 52),
                    send = readStageWindow(b, 64),
                    samples = b.getInt(76).toLong() and 0xFFFFFFFFL,
                )
                return TimingPayload(
                    framePts, captureHostUs, sendHostUs, estimateUs,
                    captureUs, encodeUs, sendUs, hostWindow,
                )
            }
        }
    }

    data class AudioPayload(
        val ptsUs: Long,
        val sampleRate: Int,
        val channels: Int,
        val encoding: Int,
        val samplesPerFrame: Int,
        val body: ByteArray,
    ) {
        companion object {
            // D-14: Encoding 1 (PCM) requires >= 1 whole frame. Empty body dropped without closing.
            fun parse(payload: ByteArray): AudioPayload? {
                if (payload.size < 16) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                val ptsUs = b.getLong(0)
                val sampleRate = b.getInt(8)
                val channels = payload[12].toInt() and 0xFF
                val encoding = payload[13].toInt() and 0xFF
                val samplesPerFrame = b.getShort(14).toInt() and 0xFFFF
                val body = payload.copyOfRange(16, payload.size)
                if (encoding == 1) {
                    val frameBytes = channels * 2
                    if (frameBytes == 0 || body.size < frameBytes || body.size % frameBytes != 0) {
                        return null
                    }
                }
                return AudioPayload(ptsUs, sampleRate, channels, encoding, samplesPerFrame, body)
            }
        }
    }

    object NoticePayload {
        // D-15: Notice max 2048 bytes, truncated on UTF-8 scalar boundary
        fun parse(payload: ByteArray): String? {
            if (payload.size > 2048) return null
            return try {
                String(payload, Charsets.UTF_8)
            } catch (_: Exception) {
                null
            }
        }

        fun encode(text: String): ByteArray {
            val bytes = text.toByteArray(Charsets.UTF_8)
            if (bytes.size <= 2048) return bytes
            val sb = StringBuilder()
            var byteCount = 0
            var i = 0
            while (i < text.length) {
                val cp = text.codePointAt(i)
                val count = Character.charCount(cp)
                val cpBytes = String(Character.toChars(cp)).toByteArray(Charsets.UTF_8).size
                if (byteCount + cpBytes > 2048) break
                sb.appendCodePoint(cp)
                byteCount += cpBytes
                i += count
            }
            return sb.toString().toByteArray(Charsets.UTF_8)
        }
    }

    object CapabilitiesPayload {
        fun parse(payload: ByteArray): String? {
            if (payload.size > 32 * 1024) return null
            return try {
                String(payload, Charsets.UTF_8)
            } catch (_: Exception) {
                null
            }
        }
    }

    object ClipboardPayload {
        fun parse(payload: ByteArray): String? {
            if (payload.size > 65536) return null
            return try {
                String(payload, Charsets.UTF_8)
            } catch (_: Exception) {
                null
            }
        }
    }

    data class GamepadPayload(
        val controllerId: Int,
        val buttonBitmask: Int,
        val leftTrigger: Int,
        val rightTrigger: Int,
        val leftStickX: Int,
        val leftStickY: Int,
        val rightStickX: Int,
        val rightStickY: Int,
    ) {
        companion object {
            fun parse(payload: ByteArray): GamepadPayload? {
                if (payload.size < 13) return null
                val b = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
                return GamepadPayload(
                    controllerId = payload[0].toInt() and 0xFF,
                    buttonBitmask = b.getShort(1).toInt() and 0xFFFF,
                    leftTrigger = payload[3].toInt() and 0xFF,
                    rightTrigger = payload[4].toInt() and 0xFF,
                    leftStickX = b.getShort(5).toInt(),
                    leftStickY = b.getShort(7).toInt(),
                    rightStickX = b.getShort(9).toInt(),
                    rightStickY = b.getShort(11).toInt(),
                )
            }
        }
    }
}

private fun isOpv1Magic(bytes: ByteArray, offset: Int): Boolean =
    bytes.copyOfRange(offset, offset + 4).contentEquals(Opv1Protocol.MAGIC)

private fun checkHeaderLength(length: Int) {
    if (length < Opv1Protocol.HEADER_SIZE) {
        throw Opv1Exception(
            Opv1Protocol.ERROR_TRUNCATED,
            "truncated OPV1 header: needed ${Opv1Protocol.HEADER_SIZE} bytes, got $length",
        )
    }
}

private fun validateEncodeBounds(available: Int, needed: Int) {
    if (available < needed) {
        throw Opv1Exception(
            Opv1Protocol.ERROR_BUFFER_TOO_SMALL,
            "OPV1 encode buffer too small: needed $needed bytes, got $available",
        )
    }
}

private fun validatePayloadMatch(declared: Int, actual: Int) {
    if (declared != actual) {
        throw Opv1Exception(
            Opv1Protocol.ERROR_PAYLOAD_LENGTH_MISMATCH,
            "OPV1 payload length mismatch: expected $declared, got $actual",
        )
    }
    if (actual > Opv1Protocol.MAX_OPV1_PAYLOAD) {
        throw Opv1Exception(
            Opv1Protocol.ERROR_LENGTH_EXCEEDS_MAX,
            "OPV1 payload length $actual exceeds the ${Opv1Protocol.MAX_OPV1_PAYLOAD}-byte maximum",
        )
    }
}

private fun readBytesFully(input: InputStream, count: Int): ByteArray {
    val bytes = ByteArray(count)
    var offset = 0
    while (offset < count) {
        val read = input.read(bytes, offset, count - offset)
        if (read < 0) throw EOFException("connection closed before reading $count bytes")
        offset += read
    }
    return bytes
}

class Opv1Exception(
    val code: String,
    message: String,
) : IOException(message)
