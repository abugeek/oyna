package dev.orchardpane.mobile

import android.media.MediaCodecList
import android.media.MediaFormat
import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.io.IOException
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketException
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * OPV1 TCP client for the OrchardStream host.
 *
 * Networking and input writes run on [Dispatchers.IO]; the UI observes
 * [status] and [videoSize], while a decoder consumes [framesChannel].
 */
class StreamClient(
    private val host: String,
    private val port: Int,
) {
    data class Frame(
        val data: ByteArray,
        val ptsUs: Long,
        val keyframe: Boolean,
    )

    data class VideoSize(
        val width: Int,
        val height: Int,
        val fps: Int,
        val codec: String,
        val transport: String,
    )

    private data class Packet(val kind: Int, val payload: ByteArray)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _status = MutableStateFlow("connecting to $host:$port")
    val status: StateFlow<String> = _status.asStateFlow()
    private val _videoSize = MutableStateFlow<VideoSize?>(null)
    val videoSize: StateFlow<VideoSize?> = _videoSize.asStateFlow()

    private val frames = Channel<Frame>(capacity = 16, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    val framesChannel: ReceiveChannel<Frame> = frames

    private val outgoing = Channel<ByteArray>(capacity = 256, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    private val lock = Any()

    @Volatile
    private var socket: Socket? = null

    @Volatile
    private var output: OutputStream? = null

    @Volatile
    private var connected = false

    private var job: Job? = null

    private val hevcSupported: Boolean by lazy {
        val codecs = MediaCodecList(MediaCodecList.REGULAR_CODECS)
        codecs.codecInfos.any { info ->
            !info.isEncoder && info.supportedTypes.any {
                it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, ignoreCase = true)
            }
        }
    }

    fun start() {
        Log.i(TAG, "start $host:$port")
        if (job?.isActive == true) {
            return
        }
        job = scope.launch {
            val writer = launch { writerLoop() }
            try {
                connectionLoop()
            } finally {
                writer.cancel()
                closeSocket()
            }
        }
    }

    fun stop() {
        job?.cancel()
        job = null
        scope.cancel()
        closeSocket()
        frames.close()
        outgoing.close()
    }

    fun sendPointer(x: Int, y: Int, buttons: Int, action: Int, scrollX: Int = 0, scrollY: Int = 0) {
        if (!connected) {
            return
        }
        val clampedX = x.coerceIn(0, 0xFFFF)
        val clampedY = y.coerceIn(0, 0xFFFF)
        outgoing.trySend(packet(TYPE_MOUSE, mousePayload(clampedX, clampedY, buttons, action, scrollX, scrollY)))
    }

    fun sendRelative(dx: Int, dy: Int, buttons: Int, scrollX: Int = 0, scrollY: Int = 0) {
        if (!connected) {
            return
        }
        val x = dx.coerceIn(-32768, 32767) and 0xFFFF
        val y = dy.coerceIn(-32768, 32767) and 0xFFFF
        outgoing.trySend(
            packet(
                TYPE_MOUSE,
                mousePayload(x, y, buttons, ACTION_RELATIVE, scrollX, scrollY),
            ),
        )
    }

    fun sendKey(down: Boolean, keysym: Int) {
        if (!connected) {
            return
        }
        val payload = ByteBuffer.allocate(6).order(ByteOrder.BIG_ENDIAN).apply {
            put(if (down) 1 else 0)
            put(0)
            putInt(keysym)
        }.array()
        outgoing.trySend(packet(TYPE_KEY, payload))
    }

    fun requestKeyframe() {
        if (connected) {
            outgoing.trySend(packet(TYPE_CONTROL, byteArrayOf(CONTROL_REQUEST_KEYFRAME.toByte())))
        }
    }

    private suspend fun writerLoop() {
        for (packet in outgoing) {
            val stream = synchronized(lock) { output } ?: continue
            try {
                synchronized(lock) {
                    stream.write(packet)
                    stream.flush()
                }
            } catch (error: IOException) {
                _status.value = "send failed: ${error.message ?: error.javaClass.simpleName}"
                closeSocket()
            }
        }
    }

    private suspend fun connectionLoop() {
        while (currentCoroutineContext().isActive) {
            try {
                connectOnce()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (timeout: SocketTimeoutException) {
                Log.e(TAG, "timeout")
                if (currentCoroutineContext().isActive) {
                    _status.value = "stream timeout; reconnecting"
                }
            } catch (closed: EOFException) {
                Log.e(TAG, "EOF: ${closed.message}")
                if (currentCoroutineContext().isActive) {
                    _status.value = "disconnected; reconnecting"
                }
            } catch (closed: SocketException) {
                Log.e(TAG, "socket error: ${closed.message}")
                if (currentCoroutineContext().isActive) {
                    _status.value = "disconnected; reconnecting"
                }
            } catch (error: IOException) {
                Log.e(TAG, "connection failed", error)
                if (currentCoroutineContext().isActive) {
                    _status.value = "error: ${error.message ?: "I/O"}; reconnecting"
                }
            } finally {
                closeSocket()
            }
            if (!currentCoroutineContext().isActive) {
                break
            }
            delay(1_000)
        }
    }

    private suspend fun connectOnce() {
        val target = InetSocketAddress(host, port)
        val candidate = Socket().apply {
            tcpNoDelay = true
            connect(target, 4_000)
            soTimeout = 15_000
        }
        socket = candidate
        synchronized(lock) {
            output = candidate.getOutputStream()
            connected = true
        }
        _status.value = "connected $host:$port"
        outgoing.send(helloPacket())

        val input = DataInputStream(BufferedInputStream(candidate.getInputStream()))
        val reply = readPacket(input)
        Log.i(TAG, "ack kind=${reply.kind} size=${reply.payload.size}")
        if (reply.kind != TYPE_ACK || reply.payload.size < 9 || reply.payload[0].toInt() != 0) {
            throw IOException("host rejected hello")
        }
        val width = u16(reply.payload, 2)
        val height = u16(reply.payload, 4)
        val fps = u16(reply.payload, 6)
        val codec = if (reply.payload[1].toInt() == 2) "HEVC" else "H.264"
        val transport = if (reply.payload.size > 20 && reply.payload[20].toInt() != 0) {
            "UDP media"
        } else {
            "TCP media"
        }
        _videoSize.value = VideoSize(width, height, fps, codec, transport)
        _status.value = "$codec ${width}x$height@$fps $transport"
        requestKeyframe()

        while (currentCoroutineContext().isActive) {
            val packet = readPacket(input)
            if (packet.kind == TYPE_VIDEO && packet.payload.size >= 12) {
                val ptsUs = ByteBuffer.wrap(packet.payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                val keyframe = (packet.payload[8].toInt() and 1) != 0
                frames.trySend(
                    Frame(
                        data = packet.payload.copyOfRange(12, packet.payload.size),
                        ptsUs = ptsUs,
                        keyframe = keyframe,
                    ),
                )
            }
        }
    }

    private fun helloPacket(): ByteArray {
        val requestedCodec = if (hevcSupported) 2 else 1
        Log.i(TAG, "requesting ${if (requestedCodec == 2) "HEVC" else "H.264"}")
        val payload = ByteArrayOutputStream(15).also { bytes ->
            DataOutputStream(bytes).apply {
                writeShort(1)
                writeByte(requestedCodec)
                writeByte(0)
                writeShort(1280)
                writeShort(720)
                writeShort(61)
                writeInt(4_000)
                writeByte(72)
                flush()
            }
        }.toByteArray()
        return packet(TYPE_HELLO, payload)
    }

    private fun mousePayload(
        x: Int,
        y: Int,
        buttons: Int,
        action: Int,
        scrollX: Int,
        scrollY: Int,
    ): ByteArray = ByteBuffer.allocate(12).order(ByteOrder.BIG_ENDIAN).apply {
        putShort(x.toShort())
        putShort(y.toShort())
        put(buttons.toByte())
        put(action.toByte())
        putShort(0)
        putShort(scrollX.toShort())
        putShort(scrollY.toShort())
    }.array()

    private fun packet(kind: Int, payload: ByteArray): ByteArray {
        val bytes = ByteArray(HEADER_SIZE + payload.size)
        MAGIC.copyInto(bytes, 0)
        bytes[4] = kind.toByte()
        bytes[12] = (payload.size ushr 24).toByte()
        bytes[13] = (payload.size ushr 16).toByte()
        bytes[14] = (payload.size ushr 8).toByte()
        bytes[15] = payload.size.toByte()
        payload.copyInto(bytes, HEADER_SIZE)
        return bytes
    }

    private fun readPacket(input: DataInputStream): Packet {
        val header = ByteArray(HEADER_SIZE)
        input.readFully(header)
        if (!header.copyOfRange(0, 4).contentEquals(MAGIC)) {
            throw IOException("bad OPV1 magic")
        }
        val length = ByteBuffer.wrap(header, 12, 4).order(ByteOrder.BIG_ENDIAN).int
        if (length < 0 || length > 16 * 1024 * 1024) {
            throw IOException("bad OPV1 length $length")
        }
        val payload = ByteArray(length)
        input.readFully(payload)
        return Packet(header[4].toInt() and 0xFF, payload)
    }

    private fun closeSocket() {
        connected = false
        synchronized(lock) {
            output = null
        }
        val current = socket
        socket = null
        runCatching { current?.close() }
    }

    private fun u16(bytes: ByteArray, offset: Int): Int =
        ((bytes[offset].toInt() and 0xFF) shl 8) or (bytes[offset + 1].toInt() and 0xFF)

    companion object {
        private const val TAG = "OrchardMobile"
        private val MAGIC = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'V'.code.toByte(), '1'.code.toByte())
        private const val HEADER_SIZE = 16
        private const val TYPE_HELLO = 1
        private const val TYPE_ACK = 2
        private const val TYPE_VIDEO = 3
        private const val TYPE_MOUSE = 4
        private const val TYPE_KEY = 5
        private const val TYPE_CONTROL = 6
        private const val ACTION_RELATIVE = 4
        private const val CONTROL_REQUEST_KEYFRAME = 1
    }
}




