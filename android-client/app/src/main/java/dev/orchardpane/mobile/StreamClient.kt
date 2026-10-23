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
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketException
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.SecureRandom
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.TrustManager
import kotlin.random.Random
import org.json.JSONObject

/**
 * OPV1 TCP client for the OrchardStream host.
 *
 * Networking and input writes run on [Dispatchers.IO]; the UI observes
 * [status] and [videoSize], while a decoder consumes [framesChannel].
 */
class StreamClient(
    private val host: String,
    private val port: Int,
    udp: Boolean = true,
    private val forceH264: Boolean = false,
    pairingCode: String? = null,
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
        val pointWidth: Int = width,
        val pointHeight: Int = height,
    )

    data class RemoteDisplay(
        val id: Int,
        val name: String,
        val width: Int,
        val height: Int,
    )

    data class HostFeatures(
        val version: Int = 1,
        val audio: Boolean = false,
        val clipboard: Boolean = false,
        val displays: List<RemoteDisplay> = emptyList(),
        val frameRateControl: Boolean = false,
    )

    data class AudioPacket(
        val ptsUs: Long,
        val sampleRate: Int,
        val channels: Int,
        val pcm: ByteArray,
    )

    private data class Packet(val kind: Int, val payload: ByteArray)

    private class HostBusyException : IOException("host is already streaming to another client")

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _status = MutableStateFlow("connecting to $host:$port")
    val status: StateFlow<String> = _status.asStateFlow()
    private val _videoSize = MutableStateFlow<VideoSize?>(null)
    val videoSize: StateFlow<VideoSize?> = _videoSize.asStateFlow()
    private val _features = MutableStateFlow(HostFeatures())
    val features: StateFlow<HostFeatures> = _features.asStateFlow()
    private val _clipboardText = MutableStateFlow<String?>(null)
    val clipboardText: StateFlow<String?> = _clipboardText.asStateFlow()
    private val _notice = MutableStateFlow("")
    val notice: StateFlow<String> = _notice.asStateFlow()
    private val _audioEnabled = MutableStateFlow(true)
    val audioEnabled: StateFlow<Boolean> = _audioEnabled.asStateFlow()

    private val audio = Channel<AudioPacket>(capacity = 32, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    val audioPackets: ReceiveChannel<AudioPacket> = audio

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

    @Volatile
    private var helloCodec = 0

    private var job: Job? = null

    private val pairing: PairingKey? = PairingKey.parse(pairingCode)
    private val pairingInvalid = !pairingCode.isNullOrBlank() && pairing == null

    // OPV2 datagrams are encrypted when a pairing token is present.
    private var wantsUdp = udp && Opv2Receiver.available

    val paired: Boolean
        get() = pairing != null

    @Volatile
    private var udpSocket: DatagramSocket? = null

    @Volatile
    private var udpReceiver: Opv2Receiver? = null

    private var udpJob: Job? = null
    private var udpPort = 0
    private var udpSessionId = 0
    @Volatile
    private var udpSourcePort = 0
    private var currentFps = 30

    @Volatile
    private var lastUdpTransport = false

    @Volatile
    private var lastAckStatus = -1

    @Volatile
    private var handshakeComplete = false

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
        audio.close()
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

    fun setAudio(enabled: Boolean) {
        _audioEnabled.value = enabled
        if (connected && _features.value.audio) {
            sendControl(CONTROL_AUDIO, if (enabled) 1 else 0)
        }
    }

    fun requestClipboard() {
        if (connected && _features.value.clipboard) {
            sendControl(CONTROL_CLIPBOARD_READ)
        }
    }

    fun sendClipboard(text: CharSequence) {
        if (!connected || !_features.value.clipboard) {
            return
        }
        val payload = clipboardBytes(text.toString()) ?: return
        Log.i(TAG, "sending clipboard bytes=${payload.size}")
        outgoing.trySend(packet(TYPE_CLIPBOARD, payload))
    }

    fun selectDisplay(displayId: Int) {
        if (connected && _features.value.displays.any { it.id == displayId }) {
            Log.i(TAG, "selecting display $displayId")
            sendControl(CONTROL_SELECT_DISPLAY, displayId)
        }
    }

    private fun sendControl(command: Int, value: Int? = null) {
        if (!connected) {
            return
        }
        val payload = if (value == null) {
            byteArrayOf(command.toByte())
        } else {
            ByteBuffer.allocate(5).order(ByteOrder.BIG_ENDIAN).apply {
                put(command.toByte())
                putInt(value)
            }.array()
        }
        outgoing.trySend(packet(TYPE_CONTROL, payload))
    }

    private fun clipboardBytes(text: String): ByteArray? {
        if (text.isEmpty()) {
            return null
        }
        val bytes = text.toByteArray(Charsets.UTF_8)
        if (bytes.size <= CLIPBOARD_LIMIT) {
            return bytes
        }
        // Trim on a UTF-8 code-point boundary. A truncated scalar would make
        // the host reject the whole clipboard update.
        var end = CLIPBOARD_LIMIT
        while (end > 0 && (bytes[end].toInt() and 0xC0) == 0x80) {
            end--
        }
        return bytes.copyOf(end)
    }

    private suspend fun writerLoop() {
        for (packet in outgoing) {
            if (!handshakeComplete) {
                // The hello is written directly so no queued control/report
                // can reach the host before it.
                continue
            }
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
            } catch (busy: HostBusyException) {
                Log.w(TAG, "host busy")
                if (currentCoroutineContext().isActive) {
                    _status.value = "host already streaming to another client; retrying"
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
        if (pairingInvalid) {
            throw IOException("invalid pairing code")
        }
        val target = InetSocketAddress(host, port)
        val candidate: Socket
        val input: DataInputStream
        if (pairing != null) {
            val raw = Socket().apply {
                tcpNoDelay = true
                connect(target, 4_000)
                soTimeout = 15_000
            }
            socket = raw
            val secure = createPinnedSocket(raw)
            secure.startHandshake()
            socket = secure
            input = DataInputStream(BufferedInputStream(secure.inputStream))
            authenticatePairing(secure, input)
            candidate = secure
        } else {
            candidate = Socket().apply {
                tcpNoDelay = true
                connect(target, 4_000)
                soTimeout = 15_000
            }
            socket = candidate
            input = DataInputStream(BufferedInputStream(candidate.getInputStream()))
        }
        synchronized(lock) {
            output = candidate.getOutputStream()
            connected = true
        }
        _status.value = if (pairing != null) {
            "connected $host:$port (pinned TLS 1.3)"
        } else {
            "connected $host:$port"
        }
        handshakeComplete = false
        udpPort = 0
        udpSessionId = 0
        if (wantsUdp) {
            try {
                val datagram = DatagramSocket().apply { soTimeout = 10 }
                val session = Random.nextInt(1, Int.MAX_VALUE)
                val receiver = Opv2Receiver(session, pairing?.token)
                udpSocket = datagram
                udpReceiver = receiver
                udpPort = datagram.localPort
                udpSessionId = session
                Log.i(TAG, "OPV2 UDP listening on ${datagram.localPort} session=$session")
            } catch (error: Exception) {
                Log.w(TAG, "OPV2 UDP setup failed; using TCP", error)
                runCatching { udpSocket?.close() }
                udpSocket = null
                udpReceiver?.close()
                udpReceiver = null
                udpPort = 0
                udpSessionId = 0
            }
        }
        val hello = helloPacket()
        synchronized(lock) {
            val stream = output ?: throw IOException("stream closed before hello")
            stream.write(hello)
            stream.flush()
        }

        val reply = readPacket(input)
        Log.i(TAG, "ack kind=${reply.kind} size=${reply.payload.size}")
        if (reply.kind != TYPE_ACK) {
            throw IOException("host did not acknowledge hello")
        }
        if (!applyAck(reply.payload)) {
            when (lastAckStatus) {
                1 -> throw HostBusyException()
                2 -> if (helloCodec == 2) {
                    helloCodec = 1
                    Log.w(TAG, "HEVC rejected by host; retrying with H.264")
                }
            }
            throw IOException("host rejected hello (status $lastAckStatus)")
        }
        if (lastUdpTransport) {
            val datagram = udpSocket
            val receiver = udpReceiver
            if (datagram != null && receiver != null) {
                udpJob = scope.launch { udpLoop(datagram, receiver) }
            }
        } else {
            udpJob?.cancel()
            udpJob = null
            runCatching { udpSocket?.close() }
            udpSocket = null
            udpReceiver?.close()
            udpReceiver = null
            udpPort = 0
            udpSessionId = 0
        }
        handshakeComplete = true
        requestKeyframe()
        sendControl(CONTROL_CAPABILITIES)

        while (currentCoroutineContext().isActive) {
            val packet = readPacket(input)
            when (packet.kind) {
                TYPE_ACK -> {
                    if (applyAck(packet.payload)) {
                        requestKeyframe()
                        sendControl(CONTROL_CAPABILITIES)
                    }
                }
                TYPE_VIDEO -> {
                    if (packet.payload.size >= 12) {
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
                TYPE_CAPABILITIES -> applyCapabilities(packet.payload)
                TYPE_AUDIO -> applyAudio(packet.payload)
                TYPE_CLIPBOARD -> {
                    if (packet.payload.size <= CLIPBOARD_LIMIT) {
                        val text = String(packet.payload, Charsets.UTF_8)
                        Log.i(TAG, "host clipboard bytes=${packet.payload.size}")
                        _clipboardText.value = text
                    }
                }
                TYPE_NOTICE -> {
                    _notice.value = String(
                        packet.payload.copyOfRange(0, minOf(2048, packet.payload.size)),
                        Charsets.UTF_8,
                    )
                }
            }
        }
    }

    private fun createPinnedSocket(raw: Socket): SSLSocket {
        val key = pairing ?: throw IOException("pairing key missing")
        val context = SSLContext.getInstance("TLS")
        context.init(null, arrayOf<TrustManager>(PinnedTrustManager(key)), SecureRandom())
        val secure = context.socketFactory.createSocket(raw, host, port, true) as SSLSocket
        secure.enabledProtocols = arrayOf("TLSv1.3")
        secure.soTimeout = 15_000
        secure.tcpNoDelay = true
        return secure
    }

    private fun authenticatePairing(secure: SSLSocket, input: DataInputStream) {
        val key = pairing ?: throw IOException("pairing key missing")
        val message = ByteArray(36)
        MAGIC_OPA1.copyInto(message, 0)
        key.token.copyInto(message, 4)
        val stream = secure.outputStream
        stream.write(message)
        stream.flush()
        val reply = ByteArray(5)
        input.readFully(reply)
        if (!reply.copyOfRange(0, 4).contentEquals(MAGIC_OPA1) || reply[4].toInt() != 1) {
            throw IOException("paired authentication rejected")
        }
        Log.i(TAG, "OPA1 pairing authenticated")
    }

    private fun applyAck(payload: ByteArray): Boolean {
        lastAckStatus = payload.firstOrNull()?.toInt() ?: -1
        if (payload.size < 9 || lastAckStatus != 0) {
            return false
        }
        val width = u16(payload, 2)
        val height = u16(payload, 4)
        val fps = u16(payload, 6)
        val pointWidth = if (payload.size >= 20) {
            ByteBuffer.wrap(payload, 12, 4).order(ByteOrder.BIG_ENDIAN).float.toInt()
        } else {
            width
        }.takeIf { it > 0 } ?: width
        val pointHeight = if (payload.size >= 20) {
            ByteBuffer.wrap(payload, 16, 4).order(ByteOrder.BIG_ENDIAN).float.toInt()
        } else {
            height
        }.takeIf { it > 0 } ?: height
        val pointInput = payload.size > 21 && payload[21].toInt() == 1
        val inputWidth = if (pointInput) pointWidth else width
        val inputHeight = if (pointInput) pointHeight else height
        val codec = if (payload[1].toInt() == 2) "HEVC" else "H.264"
        val udpTransport = payload.size > 20 && payload[20].toInt() != 0
        lastUdpTransport = udpTransport
        udpSourcePort = if (udpTransport && payload.size >= 24) u16(payload, 22) else 0
        currentFps = fps
        val transport = when {
            pairing != null && udpTransport -> "TLS + AES-GCM UDP"
            udpTransport -> "UDP media"
            pairing != null -> "TLS/TCP media"
            else -> "TCP media"
        }
        _videoSize.value = VideoSize(
            width,
            height,
            fps,
            codec,
            transport,
            inputWidth,
            inputHeight,
        )
        _status.value = "$codec ${width}x$height@$fps $transport"
        return true
    }

    private fun applyCapabilities(payload: ByteArray) {
        if (payload.isEmpty() || payload.size > 32_768) {
            return
        }
        val json = runCatching { JSONObject(String(payload, Charsets.UTF_8)) }.getOrNull() ?: return
        if (json.optInt("version", 0) != 1) {
            return
        }
        val displays = buildList {
            val array = json.optJSONArray("displays") ?: return@buildList
            for (index in 0 until minOf(32, array.length())) {
                val item = array.optJSONObject(index) ?: continue
                add(
                    RemoteDisplay(
                        id = item.optInt("id", 0),
                        name = item.optString("name", "Display ${index + 1}"),
                        width = item.optInt("width", 0),
                        height = item.optInt("height", 0),
                    ),
                )
            }
        }
        val updated = HostFeatures(
            version = 1,
            audio = json.optBoolean("audio", false),
            clipboard = json.optBoolean("clipboard", false),
            displays = displays,
            frameRateControl = json.optBoolean("frameRateControl", false),
        )
        Log.i(TAG, "capabilities audio=${updated.audio} clipboard=${updated.clipboard} displays=${displays.size}")
        _features.value = updated
        if (updated.audio) {
            sendControl(CONTROL_AUDIO, if (_audioEnabled.value) 1 else 0)
        }
    }

    private fun applyAudio(payload: ByteArray) {
        if (payload.size < 17) {
            return
        }
        val rate = ByteBuffer.wrap(payload, 8, 4).order(ByteOrder.BIG_ENDIAN).int
        val channels = payload[12].toInt() and 0xFF
        val format = payload[13].toInt() and 0xFF
        if (format != 1 || rate !in intArrayOf(24_000, 44_100, 48_000) || channels !in 1..2) {
            return
        }
        val pcmSize = payload.size - 16
        if (pcmSize <= 0 || pcmSize % (channels * 2) != 0 || pcmSize > rate * channels * 2 / 5) {
            return
        }
        audio.trySend(
            AudioPacket(
                ptsUs = ByteBuffer.wrap(payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long,
                sampleRate = rate,
                channels = channels,
                pcm = payload.copyOfRange(16, payload.size),
            ),
        )
    }

    private suspend fun udpLoop(socket: DatagramSocket, receiver: Opv2Receiver) {
        val buffer = ByteArray(MAX_DATAGRAM_SIZE)
        var lastPoll = 0L
        var lastReport = 0L
        var lastDatagramAt = System.nanoTime()
        var sawDatagram = false
        if (udpSourcePort != 0) {
            runCatching {
                val address = InetAddress.getByName(host)
                val punch = DatagramPacket(ByteArray(1), 1, address, udpSourcePort)
                repeat(3) { socket.send(punch) }
                Log.i(TAG, "OPV2 UDP punch sent to $host:$udpSourcePort from ${socket.localPort}")
            }.onFailure {
                Log.w(TAG, "OPV2 UDP punch failed", it)
            }
        }
        try {
            var ingestErrors = 0
            while (currentCoroutineContext().isActive) {
                try {
                    val datagram = DatagramPacket(buffer, buffer.size)
                    socket.receive(datagram)
                    if (datagram.length in 1..buffer.size) {
                        sawDatagram = true
                        lastDatagramAt = System.nanoTime()
                        val result = receiver.ingest(datagram.data.copyOf(datagram.length))
                        if (result != 0 && ingestErrors++ < 5) {
                            Log.w(TAG, "OPV2 UDP ingest error code=$result")
                        }
                    }
                } catch (_: SocketTimeoutException) {
                    // Poll/report below keeps the FEC receiver and sender alive.
                } catch (error: IOException) {
                    if (!currentCoroutineContext().isActive) {
                        break
                    }
                    Log.w(TAG, "UDP receive failed", error)
                    break
                }
                val receivedFrames = drainUdpFrames(receiver)
                val now = System.nanoTime()
                if (receivedFrames == 0 && !sawDatagram &&
                    now - lastDatagramAt >= 3_000_000_000L) {
                    // Some emulators/NATs cannot receive host-initiated UDP on
                    // the address they used for TCP. Once the punch succeeds and
                    // any datagram arrives, keep the session on UDP: a static
                    // screen can legitimately produce no video frames.
                    Log.w(TAG, "no UDP datagrams; reconnecting over TCP")
                    wantsUdp = false
                    closeSocket()
                    return
                }
                if (now - lastPoll >= 5_000_000L) {
                    if (receiver.poll()) {
                        requestKeyframe()
                    }
                    while (true) {
                        val control = receiver.control() ?: break
                        outgoing.trySend(packet(TYPE_NACK, control))
                    }
                    lastPoll = now
                }
                if (now - lastReport >= 1_000_000_000L) {
                    val report = receiver.report(0, 1000 / maxOf(1, currentFps))
                    if (report != null) {
                        outgoing.trySend(packet(TYPE_FEEDBACK, report))
                    }
                    lastReport = now
                }
            }
        } finally {
            runCatching { receiver.close() }
            runCatching { socket.close() }
            if (udpReceiver === receiver) {
                udpReceiver = null
            }
        }
    }

    private fun drainUdpFrames(receiver: Opv2Receiver): Int {
        var received = 0
        repeat(32) {
            val raw = receiver.pop() ?: return received
            if (raw.size >= 12) {
                val ptsUs = ByteBuffer.wrap(raw, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                val keyframe = (raw[8].toInt() and 1) != 0
                frames.trySend(
                    Frame(
                        data = raw.copyOfRange(12, raw.size),
                        ptsUs = ptsUs,
                        keyframe = keyframe,
                    ),
                )
                received++
            }
        }
        return received
    }

    private fun helloPacket(): ByteArray {
        if (helloCodec == 0) {
            helloCodec = if (forceH264) 1 else if (hevcSupported) 2 else 1
        }
        val requestedCodec = helloCodec
        val hasUdp = udpPort != 0 && udpSessionId != 0
        Log.i(TAG, "requesting ${if (requestedCodec == 2) "HEVC" else "H.264"}${if (hasUdp) " + OPV2 UDP" else ""}")
        val payload = ByteArrayOutputStream(if (hasUdp) 21 else 15).also { bytes ->
            DataOutputStream(bytes).apply {
                writeShort(1)
                writeByte(requestedCodec)
                writeByte(if (hasUdp) 2 else 0)
                writeShort(1280)
                writeShort(720)
                writeShort(61)
                writeInt(6_000)
                writeByte(72)
                if (hasUdp) {
                    writeShort(udpPort)
                    writeInt(udpSessionId)
                }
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
        handshakeComplete = false
        synchronized(lock) {
            output = null
        }
        val runningUdp = udpJob
        udpJob = null
        runningUdp?.cancel()
        runCatching { udpSocket?.close() }
        udpSocket = null
        if (runningUdp == null) {
            val receiver = udpReceiver
            udpReceiver = null
            receiver?.close()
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
        private val MAGIC_OPA1 =
            byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte())
        private const val HEADER_SIZE = 16
        private const val TYPE_HELLO = 1
        private const val TYPE_ACK = 2
        private const val TYPE_VIDEO = 3
        private const val TYPE_MOUSE = 4
        private const val TYPE_KEY = 5
        private const val TYPE_CONTROL = 6
        private const val TYPE_NACK = 9
        private const val TYPE_FEEDBACK = 10
        private const val TYPE_CAPABILITIES = 12
        private const val TYPE_AUDIO = 13
        private const val TYPE_CLIPBOARD = 14
        private const val TYPE_NOTICE = 15
        private const val CONTROL_REQUEST_KEYFRAME = 1
        private const val CONTROL_CAPABILITIES = 20
        private const val CONTROL_AUDIO = 21
        private const val CONTROL_SELECT_DISPLAY = 22
        private const val CONTROL_CLIPBOARD_READ = 23
        private const val CLIPBOARD_LIMIT = 65_536
        private const val MAX_DATAGRAM_SIZE = 2_048
        private const val ACTION_RELATIVE = 4
    }
}




