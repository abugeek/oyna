package dev.orchardpane.mobile

import android.os.Looper
import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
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
import java.security.MessageDigest
import java.security.SecureRandom
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLException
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
    private val preferredCodec: VideoCodec = VideoCodec.H264,
    pairingCode: String? = null,
    @Volatile private var requestedFps: Int = 60,
    private val telemetry: StreamTelemetry? = null,
    /** Diagnostic switch: false keeps UDP even when frame completion is poor. */
    private val udpLossFallback: Boolean = true,
    private val requestedWidth: Int = 1280,
    private val requestedHeight: Int = 720,
    @Volatile private var requestedBitrateKbps: Int = 6_000,
    private val requestedQualityPercent: Int = 72,
    private val pairingStore: PairingStore? = null,
    private val clientId: String = pairingStore?.clientId ?: PairingV2Protocol.generateClientId(),
    @Volatile private var allowLegacyPinFallback: Boolean = false,
    private val onPairedKeyEnrolled: ((PairingKey) -> Unit)? = null,
    private val delayFn: suspend (Long) -> Unit = { delay(it) },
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
        val codec: VideoCodec,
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
        val heartbeat: Boolean = false,
        /** Encodings the host can send; empty means PCM only. */
        val audioCodecs: List<String> = emptyList(),
    )

    data class AudioPacket(
        val ptsUs: Long,
        val sampleRate: Int,
        val channels: Int,
        val pcm: ByteArray,
        /** Local monotonic arrival time, for the playout clock. */
        val receivedNs: Long = System.nanoTime(),
        /** Frames lost on the network immediately before this one. */
        val lostBefore: Int = 0,
    )

    internal data class Packet(val kind: Int, val payload: ByteArray)

    /**
     * Input/control queue that keeps a TCP stall from replaying stale motion.
     *
     * Absolute moves collapse to the newest one. Relative gamepad motion
     * (left stick) and wheel deltas (right stick) accumulate, so holding a
     * stick through a retransmission burst produces the same total movement
     * instead of a long backlog. Keys, buttons, clipboard, NACK, and feedback
     * packets are never coalesced.
     */
    private class OutboundQueue {
        private val queue = ArrayDeque<Packet>()
        private var pointerMove: ByteArray? = null
        private var relative: ByteArray? = null
        private var relativeDx = 0
        private var relativeDy = 0
        private var relativeButtons = 0
        private var relativeScrollX = 0
        private var relativeScrollY = 0

        @Synchronized
        fun add(packet: Packet) {
            if (packet.kind == TYPE_MOUSE && packet.payload.size >= 6) {
                when (packet.payload[5].toInt()) {
                    ACTION_MOVE -> {
                        flushRelative()
                        pointerMove = packet.payload
                        return
                    }
                    ACTION_RELATIVE -> {
                        flushPointerMove()
                        val nextButtons = packet.payload[4].toInt() and 0xFF
                        if (relative != null && nextButtons != relativeButtons) {
                            // Never coalesce a button transition away: a quick
                            // A/B/X press and release during a TCP stall must
                            // still arrive as separate events.
                            flushRelative()
                        }
                        accumulateRelative(packet.payload)
                        return
                    }
                }
            }
            flushPending()
            queue.addLast(packet)
            while (queue.size > MAX_OUTBOUND_PACKETS) {
                queue.removeFirst()
            }
        }

        @Synchronized
        fun poll(): Packet? {
            queue.removeFirstOrNull()?.let { return it }
            pointerMove?.let {
                pointerMove = null
                return Packet(TYPE_MOUSE, it)
            }
            relative?.let { return buildRelative() }
            return null
        }

        @Synchronized
        fun clear() {
            queue.clear()
            pointerMove = null
            relative = null
            relativeDx = 0
            relativeDy = 0
            relativeButtons = 0
            relativeScrollX = 0
            relativeScrollY = 0
        }

        private fun flushPointerMove() {
            pointerMove?.let {
                pointerMove = null
                queue.addLast(Packet(TYPE_MOUSE, it))
            }
        }

        private fun flushRelative() {
            if (relative != null) {
                queue.addLast(buildRelative())
            }
        }

        private fun flushPending() {
            flushPointerMove()
            flushRelative()
        }

        private fun accumulateRelative(payload: ByteArray) {
            val buffer = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
            val dx = buffer.getShort(0).toInt()
            val dy = buffer.getShort(2).toInt()
            relativeDx = (relativeDx + dx).coerceIn(-32768, 32767)
            relativeDy = (relativeDy + dy).coerceIn(-32768, 32767)
            relativeButtons = payload[4].toInt() and 0xFF
            relativeScrollX = (relativeScrollX + buffer.getShort(8)).coerceIn(-32768, 32767)
            relativeScrollY = (relativeScrollY + buffer.getShort(10)).coerceIn(-32768, 32767)
            relative = payload
        }

        private fun buildRelative(): Packet {
            val payload = ByteBuffer.allocate(12).order(ByteOrder.BIG_ENDIAN).apply {
                putShort(relativeDx.toShort())
                putShort(relativeDy.toShort())
                put(relativeButtons.toByte())
                put(ACTION_RELATIVE.toByte())
                putShort(0)
                putShort(relativeScrollX.toShort())
                putShort(relativeScrollY.toShort())
            }.array()
            relative = null
            relativeDx = 0
            relativeDy = 0
            relativeScrollX = 0
            relativeScrollY = 0
            return Packet(TYPE_MOUSE, payload)
        }
    }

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
    private val _legacyPairingRequired = MutableStateFlow<LegacyPairingRequiredException?>(null)
    val legacyPairingRequired: StateFlow<LegacyPairingRequiredException?> = _legacyPairingRequired.asStateFlow()
    private val _audioEnabled = MutableStateFlow(true)
    val audioEnabled: StateFlow<Boolean> = _audioEnabled.asStateFlow()

    private val audio = Channel<AudioPacket>(capacity = 32, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    val audioPackets: ReceiveChannel<AudioPacket> = audio

    private val opusDecoder: OpusAudioDecoder? =
        if (OpusAudioDecoder.supported) OpusAudioDecoder { audio.trySend(it) } else null

    @Volatile private var opusFrames = 0L
    @Volatile private var opusRecovered = 0L
    @Volatile private var opusLost = 0L

    private val frames = Channel<Frame>(capacity = FRAME_QUEUE)
    val framesChannel: ReceiveChannel<Frame> = frames

    @Volatile private var udpDatagrams = 0
    @Volatile private var udpNacks = 0
    @Volatile private var udpUplinkNacks = 0
    @Volatile private var udpRepairRttMs = 0
    @Volatile private var udpKeyframeRequests = 0

    /** Set for a short while after a media window shows real repair pressure. */
    @Volatile private var networkConstrainedUntilNs = 0L

    /** True while receiver reports show enough loss/repair pressure to shed load. */
    fun networkConstrained(): Boolean = System.nanoTime() < networkConstrainedUntilNs

    /** Smoothed UDP repair round trip, used by the shared stream policy. */
    fun policyRttMs(): Int = udpRepairRttMs

    /** UDP counters since the previous call, for [StreamTelemetry.setExtra]. */
    fun takeUdpCounters(): String {
        if (udpSocket == null) return ""
        val audio = if (opusFrames > 0) " opus=$opusFrames arec=$opusRecovered alost=$opusLost" else ""
        val line = "udp dgram=$udpDatagrams nack=$udpNacks unack=$udpUplinkNacks " +
            "rrtt=$udpRepairRttMs kreq=$udpKeyframeRequests$audio"
        udpDatagrams = 0
        udpNacks = 0
        udpUplinkNacks = 0
        udpKeyframeRequests = 0
        return line
    }

    private val outgoing = OutboundQueue()
    // Discrete input/control packets must never be dropped (SUSPEND); telemetry,
    // feedback, NACKs, and keepalives may drop the oldest entry (DROP_OLDEST).
    internal val inputPackets = Channel<ByteArray>(
        capacity = OUTBOUND_CHANNEL_CAPACITY,
        onBufferOverflow = BufferOverflow.SUSPEND,
    )
    internal val telemetryPackets = Channel<ByteArray>(
        capacity = OUTBOUND_CHANNEL_CAPACITY,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    private val outgoingSignal = Channel<Unit>(capacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    private val teardownScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    @Volatile
    private var socket: Socket? = null

    @Volatile
    private var writerJob: Job? = null

    @Volatile
    private var keepaliveJob: Job? = null

    @Volatile
    private var connected = false

    @Volatile
    private var helloCodec: VideoCodec? = null

    private var job: Job? = null

    private val initialPairing: PairingKey? =
        PairingKey.parse(pairingCode) ?: pairingStore?.loadPairedHost(host, port)
    @Volatile
    private var pairing: PairingKey? = initialPairing
    private val pairingInvalid = !pairingCode.isNullOrBlank() && PairingKey.parse(pairingCode) == null

    // OPV2 datagrams are encrypted when a pairing token is present.
    private val udpPreferred = udp && Opv2Receiver.available

    @Volatile
    private var wantsUdp = udpPreferred

    /** Consecutive UDP silence recoveries since the last healthy datagram. */
    @Volatile
    private var udpRecoveryAttempts = 0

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
    @Volatile
    private var currentFps = 30

    /** Supplies the actual MediaCodec input backlog for receiver reports. */
    @Volatile
    private var decoderQueueProvider: () -> Int = { 0 }

    fun setDecoderQueueProvider(provider: () -> Int) {
        decoderQueueProvider = provider
    }

    @Volatile
    private var lastUdpTransport = false

    /** The host's per-session key nonce from the last ack, or null for the token-only key. */
    @Volatile
    private var lastSessionNonce: ByteArray? = null

    /** The host accepts sealed NACK datagrams on [udpSourcePort]. */
    @Volatile
    private var udpUplinkNack = false

    @Volatile
    private var lastAckStatus = -1

    @Volatile
    private var handshakeComplete = false

    fun start() {
        Log.i(TAG, "start $host:$port")
        if (job?.isActive == true) {
            return
        }
        job = scope.launch {
            try {
                connectionLoop()
            } finally {
                closeSocket()
            }
        }
    }

    fun stop() {
        job?.cancel()
        job = null
        scope.cancel()
        closeSocket()
        teardownScope.cancel()
        frames.close()
        outgoing.clear()
        inputPackets.close()
        telemetryPackets.close()
        outgoingSignal.close()
        opusDecoder?.close()
        audio.close()
    }

    /**
     * Forces a fresh handshake after Wi-Fi/cellular or access-point changes.
     *
     * Android can keep the same TCP socket across a default-network switch
     * while the host's connected UDP socket still points at the old address.
     * Dropping the TCP session makes the connection loop advertise a new UDP
     * port and session id, and the host rebuilds its sender for the new path.
     */
    fun onNetworkChanged() {
        if (job?.isActive != true) {
            return
        }
        Log.i(TAG, "default network changed; renegotiating transport")
        udpRecoveryAttempts = 0
        wantsUdp = udpPreferred
        _status.value = "network changed; reconnecting"
        closeSocket()
    }

    fun sendPointer(x: Int, y: Int, buttons: Int, action: Int, scrollX: Int = 0, scrollY: Int = 0) {
        if (!connected) {
            return
        }
        val clampedX = x.coerceIn(0, 0xFFFF)
        val clampedY = y.coerceIn(0, 0xFFFF)
        enqueue(Packet(TYPE_MOUSE, mousePayload(clampedX, clampedY, buttons, action, scrollX, scrollY)))
    }

    fun sendRelative(dx: Int, dy: Int, buttons: Int, scrollX: Int = 0, scrollY: Int = 0) {
        if (!connected) {
            return
        }
        val x = dx.coerceIn(-32768, 32767) and 0xFFFF
        val y = dy.coerceIn(-32768, 32767) and 0xFFFF
        enqueue(
            Packet(
                TYPE_MOUSE,
                mousePayload(x, y, buttons, ACTION_RELATIVE, scrollX, scrollY),
            ),
        )
    }

    private fun enqueue(packet: Packet) {
        when {
            packet.kind == TYPE_FEEDBACK || packet.kind == TYPE_NACK || packet.kind == TYPE_PING -> {
                enqueueTelemetry(encodePacket(packet.kind, packet.payload))
            }
            packet.kind == TYPE_MOUSE && packet.payload.size >= 6 &&
                (packet.payload[5].toInt() == ACTION_MOVE || packet.payload[5].toInt() == ACTION_RELATIVE) -> {
                outgoing.add(packet)
                outgoingSignal.trySend(Unit)
            }
            else -> {
                // Flush any coalesced pointer/relative movement before discrete input/control events
                // so ordering is preserved.
                while (true) {
                    val pending = outgoing.poll() ?: break
                    enqueueInput(encodePacket(pending.kind, pending.payload))
                }
                enqueueInput(encodePacket(packet.kind, packet.payload))
            }
        }
    }

    internal fun enqueueTelemetry(encodedPacket: ByteArray) {
        telemetryPackets.trySend(encodedPacket)
        outgoingSignal.trySend(Unit)
    }

    internal fun enqueueInput(encodedPacket: ByteArray) {
        if (inputPackets.trySend(encodedPacket).isSuccess) {
            outgoingSignal.trySend(Unit)
            return
        }
        scope.launch {
            inputPackets.send(encodedPacket)
            outgoingSignal.trySend(Unit)
        }
    }

    internal suspend fun sendInputSuspended(encodedPacket: ByteArray) {
        inputPackets.send(encodedPacket)
        outgoingSignal.trySend(Unit)
    }

    fun sendKey(down: Boolean, keysym: Int) {
        if (!connected) {
            return
        }
        enqueue(Packet(TYPE_KEY, keyPayload(down, keysym)))
    }

    fun requestKeyframe() {
        if (connected) {
            enqueue(Packet(TYPE_CONTROL, byteArrayOf(CONTROL_REQUEST_KEYFRAME.toByte())))
        }
    }

    /**
     * Changes the host capture/encode cadence without reconnecting, when the
     * host advertises control 3. The next handshake also uses the new rate, so
     * a later radio recovery does not undo the change.
     */
    fun setHostFrameRate(fps: Int): Boolean {
        if (!connected || !_features.value.frameRateControl) {
            return false
        }
        val clean = fps.coerceIn(1, 240)
        requestedFps = clean
        currentFps = clean
        sendControl(CONTROL_FRAME_RATE, clean)
        return true
    }

    /**
     * Changes the encoder bitrate ceiling without reconnecting. The host's own
     * ABR remains in control below this ceiling, and the next handshake keeps
     * the new value if the transport has to recover.
     */
    fun setHostBitrate(kbps: Int): Boolean {
        if (!connected) {
            return false
        }
        val clean = kbps.coerceIn(1_000, 100_000)
        requestedBitrateKbps = clean
        sendControl(CONTROL_SET_BITRATE, clean)
        return true
    }

    fun setAudio(enabled: Boolean) {
        _audioEnabled.value = enabled
        if (connected && _features.value.audio) {
            sendControl(CONTROL_AUDIO, audioControlValue(enabled, _features.value))
        }
    }

    /**
     * Control 21 value: 2 asks for Opus (TCP type 13 encoding 2, or OPV2 audio
     * datagrams when UDP is active) and is only sent when the host lists
     * `opus` in capabilities and this device has a decoder. Everything else
     * keeps PCM, so older hosts and clients are unaffected.
     */
    private fun audioControlValue(enabled: Boolean, features: HostFeatures): Int =
        OpusWire.audioControlValue(enabled, opusDecoder != null, features.audioCodecs)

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
        enqueue(Packet(TYPE_CLIPBOARD, payload))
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
        enqueue(Packet(TYPE_CONTROL, controlPayload(command, value)))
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

    private suspend fun writerLoop(stream: OutputStream) {
        while (currentCoroutineContext().isActive) {
            val encoded = pollNextOutboundPacket()
            if (encoded == null) {
                outgoingSignal.receive()
                continue
            }
            if (!handshakeComplete) {
                continue
            }
            try {
                stream.write(encoded)
                stream.flush()
            } catch (error: IOException) {
                if (currentCoroutineContext().isActive) {
                    _status.value = "send failed: ${error.message ?: error.javaClass.simpleName}"
                }
                closeSocket()
                return
            }
        }
    }

    private fun pollNextOutboundPacket(): ByteArray? {
        inputPackets.tryReceive().getOrNull()?.let { return it }
        outgoing.poll()?.let { return encodePacket(it.kind, it.payload) }
        telemetryPackets.tryReceive().getOrNull()?.let { return it }
        return null
    }

    private suspend fun tcpKeepaliveLoop(intervalMs: Long = TCP_KEEPALIVE_INTERVAL_MS) {
        while (currentCoroutineContext().isActive && connected && !lastUdpTransport) {
            enqueue(Packet(TYPE_PING, pingPayload()))
            delay(intervalMs)
        }
    }

    internal fun attachSessionForTest(testSocket: Socket, stream: OutputStream) {
        socket = testSocket
        connected = true
        handshakeComplete = true
        writerJob = scope.launch { writerLoop(stream) }
    }

    private suspend fun connectionLoop() {
        var currentBackoffMs = INITIAL_BACKOFF_MS
        while (currentCoroutineContext().isActive) {
            var completedHandshake = false
            try {
                connectOnce()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (timeout: SocketTimeoutException) {
                Log.e(TAG, "timeout: ${timeout.message}")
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
                Log.w(TAG, "host busy: ${busy.message}")
                if (currentCoroutineContext().isActive) {
                    _status.value = "host already streaming to another client; retrying"
                }
            } catch (legacy: LegacyPairingRequiredException) {
                Log.w(TAG, "host does not support OPA2; explicit user consent required for OPA1")
                if (currentCoroutineContext().isActive) {
                    _legacyPairingRequired.value = legacy
                    _status.value = "legacy host requires confirmation to pair"
                }
                break
            } catch (pinError: PairingV2Exception) {
                if (isPinPairingFailure(pinError)) {
                    Log.w(TAG, "pairing PIN failed terminally: ${pinError.message}")
                    if (currentCoroutineContext().isActive) {
                        _status.value = "wrong or expired PIN"
                    }
                    break
                }
                Log.e(TAG, "pairing error", pinError)
                if (currentCoroutineContext().isActive) {
                    _status.value = "error: ${pinError.message ?: "pairing"}; reconnecting"
                }
            } catch (sslError: SSLException) {
                if (isHostIdentityChanged(sslError)) {
                    Log.w(TAG, "host identity changed; stopping reconnection", sslError)
                    if (currentCoroutineContext().isActive) {
                        _status.value = "host identity changed"
                    }
                    break
                }
                Log.e(TAG, "TLS handshake error", sslError)
                if (currentCoroutineContext().isActive) {
                    _status.value = "error: ${sslError.message ?: "TLS"}; reconnecting"
                }
            } catch (error: IOException) {
                if (isHostIdentityChanged(error)) {
                    Log.w(TAG, "host identity changed; stopping reconnection", error)
                    if (currentCoroutineContext().isActive) {
                        _status.value = "host identity changed"
                    }
                    break
                }
                if (isPinPairingFailure(error)) {
                    Log.w(TAG, "pairing PIN failed terminally: ${error.message}")
                    if (currentCoroutineContext().isActive) {
                        _status.value = "wrong or expired PIN"
                    }
                    break
                }
                Log.e(TAG, "connection failed", error)
                if (currentCoroutineContext().isActive) {
                    _status.value = "error: ${error.message ?: "I/O"}; reconnecting"
                }
            } finally {
                completedHandshake = handshakeComplete
                closeSocket()
            }
            if (!currentCoroutineContext().isActive) {
                break
            }
            if (completedHandshake) {
                currentBackoffMs = INITIAL_BACKOFF_MS
            }
            val backoffToApply = currentBackoffMs
            currentBackoffMs = minOf(currentBackoffMs * 2, MAX_BACKOFF_MS)
            delayFn(backoffToApply)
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
        val stream = candidate.getOutputStream()
        connected = true
        _status.value = if (pairing != null) {
            "connected $host:$port (pinned TLS 1.3)"
        } else {
            "connected $host:$port"
        }
        handshakeComplete = false
        waitingForKeyframe = false
        udpPort = 0
        udpSessionId = 0
        if (wantsUdp) {
            try {
                val datagram = DatagramSocket().apply {
                    soTimeout = 10
                    receiveBufferSize = UDP_RECEIVE_BUFFER
                    // Prefer WMM voice/expedited handling on APs that respect
                    // the DSCP marking. Failure is harmless on older stacks.
                    runCatching { trafficClass = 0xB8 }
                }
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
        stream.write(hello)
        stream.flush()

        val reply = readPacket(input)
        Log.i(TAG, "ack kind=${reply.kind} size=${reply.payload.size}")
        if (reply.kind != TYPE_ACK) {
            throw IOException("host did not acknowledge hello")
        }
        if (!applyAck(reply.payload)) {
            when (lastAckStatus) {
                1 -> throw HostBusyException()
                2 -> {
                    val rejected = helloCodec
                    val next = rejected?.let(::fallbackCodec)
                    if (rejected != null && next != null && next != rejected) {
                        helloCodec = next
                        Log.w(
                            TAG,
                            "${rejected.label} rejected by host; retrying with ${next.label}",
                        )
                    }
                }
            }
            throw IOException("host rejected hello (status $lastAckStatus)")
        }
        handshakeComplete = true
        writerJob?.cancel()
        writerJob = scope.launch { writerLoop(stream) }
        if (lastUdpTransport) {
            keepaliveJob?.cancel()
            keepaliveJob = null
            val datagram = udpSocket
            val receiver = udpReceiver
            val nonce = lastSessionNonce
            val token = pairing?.token
            if (receiver != null && nonce != null && token != null) {
                // The receiver was built before the hello; key it for this session before
                // any datagram arrives.
                if (!receiver.useSessionKeys(token, nonce)) {
                    throw IOException("could not key the media receiver for this session")
                }
                Log.i(TAG, "OPV2 media uses a per-session key")
            }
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
            keepaliveJob?.cancel()
            keepaliveJob = scope.launch { tcpKeepaliveLoop() }
        }
        requestKeyframe()
        sendControl(CONTROL_CAPABILITIES)

        while (currentCoroutineContext().isActive) {
            val packet = readPacket(input)
            when (packet.kind) {
                TYPE_ACK -> {
                    if (applyAck(packet.payload)) {
                        if (!lastUdpTransport && keepaliveJob?.isActive != true) {
                            keepaliveJob = scope.launch { tcpKeepaliveLoop() }
                        } else if (lastUdpTransport) {
                            keepaliveJob?.cancel()
                            keepaliveJob = null
                        }
                        requestKeyframe()
                        sendControl(CONTROL_CAPABILITIES)
                    }
                }
                TYPE_PONG -> Unit
                TYPE_VIDEO -> {
                    if (packet.payload.size >= 12) {
                        val ptsUs = ByteBuffer.wrap(packet.payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                        val keyframe = (packet.payload[8].toInt() and 1) != 0
                        deliverFrame(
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
        if (key.isPin && !allowLegacyPinFallback) {
            authenticateOpa2Pin(secure, input, key)
            return
        }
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

    private fun authenticateOpa2Pin(secure: SSLSocket, input: DataInputStream, key: PairingKey) {
        val peerCert = secure.session.peerCertificates.firstOrNull()
            ?: throw IOException("host sent no certificate")
        val pin = key.pinCode ?: throw IOException("pairing PIN missing")
        val binding = MessageDigest.getInstance("SHA-256").digest(peerCert.encoded)
        val enrolled = PairingV2Protocol.pairClient(
            input = input,
            output = secure.outputStream,
            pin = pin,
            clientId = clientId,
            channelBinding = binding,
        )
        pairing = enrolled
        pairingStore?.savePairedHost(host, port, enrolled)
        onPairedKeyEnrolled?.invoke(enrolled)
        Log.i(TAG, "OPA2 pairing authenticated")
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
        val codec = VideoCodec.fromWire(payload[1].toInt()) ?: VideoCodec.H264
        helloCodec = codec
        val udpTransport = payload.size > 20 && payload[20].toInt() != 0
        lastUdpTransport = udpTransport
        udpSourcePort = if (udpTransport && payload.size >= 24) u16(payload, 22) else 0
        // Byte 24 bit 0: the host reads sealed NACK datagrams. Only paired
        // sessions can seal them; older hosts send a 24-byte ACK.
        udpUplinkNack = udpTransport && pairing != null && udpSourcePort != 0 &&
            payload.size > UPLINK_FLAGS_OFFSET &&
            (payload[UPLINK_FLAGS_OFFSET].toInt() and UPLINK_NACK) != 0
        // Byte 24 bit 1: media is sealed with a per-session key and the 16-byte nonce follows.
        // The flag without the nonce is malformed; guessing would leave the two sides on
        // different keys.
        lastSessionNonce = null
        if (udpTransport && pairing != null && udpSourcePort != 0 &&
            payload.size > UPLINK_FLAGS_OFFSET &&
            (payload[UPLINK_FLAGS_OFFSET].toInt() and SESSION_KEYS) != 0
        ) {
            val start = UPLINK_FLAGS_OFFSET + 1
            if (payload.size < start + SESSION_NONCE_LEN) {
                Log.w(TAG, "ack announces session keys but carries no nonce")
                return false
            }
            lastSessionNonce = payload.copyOfRange(start, start + SESSION_NONCE_LEN)
        }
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
        _status.value = "${codec.label} ${width}x$height@$fps $transport"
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
            heartbeat = json.optBoolean("heartbeat", false),
            audioCodecs = buildList {
                val array = json.optJSONArray("audioCodecs") ?: return@buildList
                for (index in 0 until minOf(8, array.length())) {
                    add(array.optString(index, ""))
                }
            },
        )
        Log.i(
            TAG,
            "capabilities audio=${updated.audio} clipboard=${updated.clipboard} " +
                "displays=${displays.size} heartbeat=${updated.heartbeat} " +
                "audioCodecs=${updated.audioCodecs} opusDecoder=${opusDecoder != null}",
        )
        _features.value = updated
        if (updated.audio) {
            sendControl(CONTROL_AUDIO, audioControlValue(_audioEnabled.value, updated))
        }
    }

    private fun applyAudio(payload: ByteArray) {
        if (payload.size < 17) {
            return
        }
        val rate = ByteBuffer.wrap(payload, 8, 4).order(ByteOrder.BIG_ENDIAN).int
        val channels = payload[12].toInt() and 0xFF
        val format = payload[13].toInt() and 0xFF
        if (format == OpusWire.ENCODING_OPUS) {
            applyOpusAudio(payload)
            return
        }
        if (format != 1 || rate !in intArrayOf(24_000, 44_100, 48_000) || channels !in 1..2) {
            return
        }
        telemetry?.onAudio(payload.size)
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

    /** OPV1 type 13 encoding 2: u16 length-prefixed Opus packets of equal duration. */
    private fun applyOpusAudio(payload: ByteArray) {
        val decoder = opusDecoder ?: return
        val packet = OpusWire.parseTcp(payload) ?: return
        telemetry?.onAudio(payload.size - 16)
        packet.frames.forEachIndexed { index, data ->
            decoder.submit(
                OpusAudioDecoder.Input(
                    ptsUs = packet.ptsUs + index * packet.frameUs,
                    sampleRate = packet.sampleRate,
                    channels = packet.channels,
                    data = data,
                    lostBefore = 0,
                ),
            )
            opusFrames++
        }
    }

    /** Moves Opus frames released by the Rust jitter buffer to the decoder. */
    private fun drainUdpAudio(receiver: Opv2Receiver) {
        val decoder = opusDecoder ?: return
        repeat(64) {
            val raw = receiver.popAudio() ?: return
            val frame = OpusWire.parseOpv2(raw) ?: return@repeat
            telemetry?.onAudio(frame.data.size)
            opusFrames++
            opusLost += frame.lostBefore
            decoder.submit(
                OpusAudioDecoder.Input(frame.ptsUs, frame.sampleRate, frame.channels, frame.data, frame.lostBefore),
            )
        }
    }

    private fun logUdpAudio(receiver: Opv2Receiver) {
        val stats = receiver.audioStats() ?: return
        if (stats.size < 7 || stats[0] == 0L) {
            return
        }
        opusRecovered = stats[3]
        Log.i(
            TAG,
            "opus udp received=${stats[0]} dup=${stats[1]} late=${stats[2]} " +
                "recovered=${stats[3]} lost=${stats[4]} nacks=${stats[5]} malformed=${stats[6]} " +
                "decoded=${opusDecoder?.decoded ?: 0} decodeErrors=${opusDecoder?.errors ?: 0}",
        )
    }

    private suspend fun udpLoop(socket: DatagramSocket, receiver: Opv2Receiver) {
        val buffer = ByteArray(MAX_DATAGRAM_SIZE)
        val datagram = DatagramPacket(buffer, buffer.size)
        var lastPoll = 0L
        var lastReport = 0L
        var lastAudioLog = System.nanoTime()
        var lastDatagramAt = System.nanoTime()
        var firstDatagramAt = 0L
        var sawDatagram = false
        var qualityWindowStart = 0L
        var qualityMediaDatagrams = 0
        var qualityFrames = 0
        var qualityNacks = 0
        var hostAddress: InetAddress? = null
        // Second copies of the previous poll's uplink NACKs. Uplink loss is
        // bursty, so each sealed NACK goes out twice ~5-10 ms apart; the host
        // drops whichever copy arrives second as a replay.
        val uplinkResends = ArrayDeque<ByteArray>()
        if (udpSourcePort != 0) {
            runCatching {
                val address = InetAddress.getByName(host)
                hostAddress = address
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
                    datagram.length = buffer.size
                    socket.receive(datagram)
                    if (datagram.length in 1..buffer.size) {
                        val now = System.nanoTime()
                        sawDatagram = true
                        lastDatagramAt = now
                        if (firstDatagramAt == 0L) {
                            firstDatagramAt = now
                            qualityWindowStart = now
                            qualityMediaDatagrams = 0
                            qualityFrames = 0
                            qualityNacks = 0
                        }
                        if (datagram.length >= MEDIA_DATAGRAM_MIN_BYTES) {
                            qualityMediaDatagrams++
                        }
                        udpDatagrams++
                        val result = receiver.ingest(buffer, datagram.length)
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
                drainUdpAudio(receiver)
                qualityFrames += receivedFrames
                val now = System.nanoTime()
                if (qualityWindowStart != 0L &&
                    now - qualityWindowStart >= UDP_QUALITY_WINDOW_NS
                ) {
                    val seconds = (now - qualityWindowStart) / 1_000_000_000.0
                    val expectedFrames = currentFps * seconds
                    // Only judge a window that carries real media; idle
                    // heartbeats must not make a static screen look lossy.
                    val hasMedia = qualityMediaDatagrams >=
                        maxOf(10, (expectedFrames * 2).toInt())
                    val completed = qualityFrames / expectedFrames.coerceAtLeast(1.0)
                    // A source that simply produces fewer frames than the
                    // negotiated rate is not packet loss. TCP would add
                    // latency without restoring the missing frames, so only
                    // take that path when the receiver asked for enough
                    // repairs to represent real loss, not a couple of startup
                    // NACKs on a source that is running below the target fps.
                    val nackFloor = maxOf(
                        MIN_UDP_NACKS_FOR_FALLBACK,
                        qualityMediaDatagrams / UDP_NACK_FALLBACK_DIVISOR,
                    )
                    if (hasMedia && qualityNacks >= nackFloor && completed < 0.95) {
                        val wasConstrained = networkConstrained()
                        networkConstrainedUntilNs = now + NETWORK_PRESSURE_HOLD_NS
                        if (!wasConstrained) {
                            Log.w(
                                TAG,
                                "network pressure: completed ${"%.0f".format(completed * 100)}% " +
                                    "with $qualityNacks NACKs; adaptive fps may shed load",
                            )
                        }
                    }
                    if (udpLossFallback && hasMedia &&
                        qualityNacks >= nackFloor &&
                        completed < UDP_MIN_FRAME_COMPLETION
                    ) {
                        Log.w(
                            TAG,
                            "UDP video loss: completed ${"%.0f".format(completed * 100)}% " +
                                "of ${expectedFrames.toInt()} frames with $qualityNacks NACKs; " +
                                "switching to TCP",
                        )
                        wantsUdp = false
                        _status.value = "UDP video loss; switching to TCP"
                        closeSocket()
                        return
                    }
                    qualityWindowStart = now
                    qualityMediaDatagrams = 0
                    qualityFrames = 0
                    qualityNacks = 0
                }
                // A datagram every second is expected even when the screen is
                // static. A long silence means the AP roamed, the NAT mapping
                // changed, or the radio path died while TCP stayed healthy.
                if (_features.value.heartbeat) {
                    if (now - lastDatagramAt >= UDP_SILENCE_TIMEOUT_NS) {
                        recoverUdp("no UDP datagrams for ${UDP_SILENCE_TIMEOUT_NS / 1_000_000} ms")
                        return
                    }
                    if (udpRecoveryAttempts > 0 && firstDatagramAt != 0L &&
                        now - firstDatagramAt >= UDP_RECOVERY_STABLE_NS
                    ) {
                        // The path has been healthy long enough to give future
                        // failures their own recovery budget.
                        udpRecoveryAttempts = 0
                    }
                } else if (receivedFrames == 0 && !sawDatagram &&
                    now - lastDatagramAt >= LEGACY_UDP_PROBE_TIMEOUT_NS
                ) {
                    // Older hosts do not send idle heartbeats. Preserve the
                    // original "can we receive UDP at all?" fallback.
                    Log.w(TAG, "no UDP datagrams; reconnecting over TCP")
                    wantsUdp = false
                    closeSocket()
                    return
                }
                if (now - lastPoll >= 5_000_000L) {
                    if (receiver.poll()) {
                        udpKeyframeRequests++
                        requestKeyframe()
                    }
                    drainUdpAudio(receiver)
                    val uplinkAddress = hostAddress
                    while (uplinkResends.isNotEmpty()) {
                        val datagram = uplinkResends.removeFirst()
                        if (uplinkAddress != null) {
                            sendUplink(socket, uplinkAddress, datagram)
                        }
                    }
                    while (true) {
                        val control = receiver.control() ?: break
                        udpNacks++
                        qualityNacks++
                        val sealed = if (udpUplinkNack && uplinkAddress != null) {
                            receiver.sealNack(control)
                        } else {
                            null
                        }
                        if (sealed != null && uplinkAddress != null &&
                            sendUplink(socket, uplinkAddress, sealed)
                        ) {
                            udpUplinkNacks++
                            uplinkResends.addLast(sealed)
                        } else {
                            enqueue(Packet(TYPE_NACK, control))
                        }
                    }
                    lastPoll = now
                }
                if (now - lastAudioLog >= 10_000_000_000L) {
                    logUdpAudio(receiver)
                    lastAudioLog = now
                }
                if (now - lastReport >= 1_000_000_000L) {
                    udpRepairRttMs = receiver.repairRttUs() / 1000
                    val report = receiver.report(0, 1000 / maxOf(1, currentFps))
                    if (report != null) {
                        if (report.size >= FEEDBACK_SIZE) {
                            val depth = decoderQueueProvider().coerceIn(0, 65535)
                            report[24] = (depth ushr 8).toByte()
                            report[25] = depth.toByte()
                        }
                        enqueue(Packet(TYPE_FEEDBACK, report))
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

    /** Sends one sealed NACK to the host's UDP sender port. */
    private fun sendUplink(socket: DatagramSocket, address: InetAddress, datagram: ByteArray): Boolean =
        runCatching {
            socket.send(DatagramPacket(datagram, datagram.size, address, udpSourcePort))
        }.onFailure {
            Log.w(TAG, "OPV2 UDP NACK send failed; using TCP", it)
        }.isSuccess

    /**
     * Re-runs the handshake with a fresh UDP socket.
     *
     * The first two stalls keep UDP; the third falls back to TCP so a network
     * that cannot carry UDP at all does not reconnect forever. A later network
     * change resets the budget and tries UDP again.
     */
    private fun recoverUdp(reason: String) {
        udpRecoveryAttempts += 1
        val fallback = udpRecoveryAttempts >= MAX_UDP_RECOVERIES
        Log.w(TAG, "UDP stalled ($reason); attempt=$udpRecoveryAttempts fallback=$fallback")
        if (fallback) {
            wantsUdp = false
            _status.value = "UDP stalled; reconnecting over TCP"
        } else {
            _status.value = "UDP stalled; renegotiating"
        }
        closeSocket()
    }

    @Volatile
    private var waitingForKeyframe = false

    /**
     * Hands a frame to the decoder.
     *
     * A full queue means the decoder is about [FRAME_QUEUE] frames behind live.
     * Evicting single frames (the old DROP_OLDEST policy) removed reference
     * frames and smeared the picture until the next IDR, while keeping the
     * backlog. Instead the backlog is flushed, everything up to the next
     * keyframe is skipped, and a keyframe is requested.
     */
    private fun deliverFrame(frame: Frame) {
        telemetry?.onFrameArrived(frame.ptsUs, frame.data.size, frame.keyframe)
        if (waitingForKeyframe) {
            if (!frame.keyframe) {
                telemetry?.onDrop(StreamTelemetry.Drop.STALE)
                return
            }
            waitingForKeyframe = false
        }
        if (frames.trySend(frame).isSuccess) {
            return
        }
        var flushed = 1
        while (frames.tryReceive().isSuccess) {
            flushed++
        }
        repeat(flushed) { telemetry?.onDrop(StreamTelemetry.Drop.CHANNEL) }
        Log.w(TAG, "decoder backlog: flushed $flushed frames; waiting for a keyframe")
        if (frame.keyframe && frames.trySend(frame).isSuccess) {
            return
        }
        waitingForKeyframe = true
        requestKeyframe()
    }

    private fun drainUdpFrames(receiver: Opv2Receiver): Int {
        var received = 0
        repeat(32) {
            val raw = receiver.pop() ?: return received
            if (raw.size >= 12) {
                val ptsUs = ByteBuffer.wrap(raw, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                val keyframe = (raw[8].toInt() and 1) != 0
                deliverFrame(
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

    /**
     * The Android policy already chose a codec from measured decoder
     * capability and thermal/presentation feedback. Pin that one codec with a
     * one-bit mask instead of offering the host a set it might replace with
     * the policy's least-preferred option.
     */
    private fun decoderAvailable(codec: VideoCodec): Boolean =
        codec == VideoCodec.H264 ||
            DecoderCapabilities.hasDecoder(codec, requestedWidth, requestedHeight)

    private fun initialCodec(): VideoCodec {
        val preferred = preferredCodec
        if (decoderAvailable(preferred)) return preferred
        Log.w(TAG, "${preferred.label} decoder unavailable; using H.264")
        return VideoCodec.H264
    }

    private fun fallbackCodec(rejected: VideoCodec): VideoCodec? =
        CodecNegotiation.nextAfterReject(rejected, ::decoderAvailable)

    private fun helloPacket(): ByteArray {
        val requestedCodec = helloCodec ?: initialCodec().also { helloCodec = it }
        val hasUdp = udpPort != 0 && udpSessionId != 0
        val width = requestedWidth.coerceIn(2, 7680).and(-2)
        val height = requestedHeight.coerceIn(2, 4320).and(-2)
        val fps = requestedFps.coerceIn(1, 240)
        val bitrateKbps = requestedBitrateKbps.coerceIn(1_000, 100_000)
        val quality = requestedQualityPercent.coerceIn(50, 95)
        Log.i(
            TAG,
            "requesting ${requestedCodec.label} " +
                "${width}x${height}@${fps}, ${bitrateKbps}kbps, CQ${quality}, " +
                "mask=0x${requestedCodec.mask.toString(16)}" +
                if (hasUdp) " + OPV2 UDP" else "",
        )
        val payload = ByteArrayOutputStream(if (hasUdp) 22 else 16).also { bytes ->
            DataOutputStream(bytes).apply {
                writeShort(1)
                writeByte(requestedCodec.wire)
                // Bit 1 requests OPV2 UDP; bit 2 says a paired session can use per-session
                // media keys (docs/design/opv2-session-keys.md).
                writeByte(
                    (if (hasUdp) 2 else 0) or
                        (if (hasUdp && pairing?.token != null) HELLO_SESSION_KEYS else 0),
                )
                writeShort(width)
                writeShort(height)
                writeShort(fps)
                writeInt(bitrateKbps)
                writeByte(quality)
                if (hasUdp) {
                    writeShort(udpPort)
                    writeInt(udpSessionId)
                }
                // Optional final byte understood by AV1-aware hosts. Older
                // hosts ignore it and keep honoring the desired-codec byte.
                writeByte(requestedCodec.mask)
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

    private fun packet(kind: Int, payload: ByteArray): ByteArray = encodePacket(kind, payload)

    private fun readPacket(input: DataInputStream): Packet = decodePacket(input)

    internal fun closeSocket() {
        connected = false
        handshakeComplete = false
        // Close the socket first without holding any lock so a writer blocked in
        // OutputStream.write() or reader blocked in InputStream.read() wakes immediately.
        val current = socket
        socket = null
        runCatching { current?.close() }

        val runningKeepalive = keepaliveJob
        keepaliveJob = null
        runningKeepalive?.cancel()

        val runningWriter = writerJob
        writerJob = null
        if (runningWriter != null) {
            runningWriter.cancel()
            teardownScope.launch {
                runCatching { runningWriter.cancelAndJoin() }
            }
        }

        outgoing.clear()
        while (inputPackets.tryReceive().isSuccess) {
            // Drain stale input from the terminated connection.
        }
        while (telemetryPackets.tryReceive().isSuccess) {
            // Drain stale telemetry from the terminated connection.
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
    }

    private fun u16(bytes: ByteArray, offset: Int): Int =
        ((bytes[offset].toInt() and 0xFF) shl 8) or (bytes[offset + 1].toInt() and 0xFF)

    companion object {
        private const val TAG = "OrchardMobile"
        internal val MAGIC = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'V'.code.toByte(), '1'.code.toByte())
        private val MAGIC_OPA1 =
            byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte())
        internal const val HEADER_SIZE = 16
        internal const val MAX_PACKET_PAYLOAD_BYTES = 16 * 1024 * 1024
        internal const val OUTBOUND_CHANNEL_CAPACITY = 32
        internal const val TCP_KEEPALIVE_INTERVAL_MS = 1_000L
        internal const val TYPE_HELLO = 1
        internal const val TYPE_ACK = 2
        internal const val TYPE_VIDEO = 3
        internal const val TYPE_MOUSE = 4
        internal const val TYPE_KEY = 5
        internal const val TYPE_CONTROL = 6
        internal const val TYPE_PING = 7
        internal const val TYPE_PONG = 8
        internal const val TYPE_NACK = 9
        private const val UPLINK_FLAGS_OFFSET = 24
        private const val UPLINK_NACK = 0x01
        private const val SESSION_KEYS = 0x02
        private const val SESSION_NONCE_LEN = 16

        /** Hello flags bit 2: this client can use per-session media keys. */
        private const val HELLO_SESSION_KEYS = 0x04
        internal const val TYPE_FEEDBACK = 10
        internal const val TYPE_CAPABILITIES = 12
        internal const val TYPE_AUDIO = 13
        internal const val TYPE_CLIPBOARD = 14
        internal const val TYPE_NOTICE = 15
        internal const val CONTROL_REQUEST_KEYFRAME = 1
        internal const val CONTROL_SET_BITRATE = 2
        internal const val CONTROL_FRAME_RATE = 3
        internal const val CONTROL_CAPABILITIES = 20
        internal const val CONTROL_AUDIO = 21
        internal const val CONTROL_SELECT_DISPLAY = 22
        internal const val CONTROL_CLIPBOARD_READ = 23
        private const val CLIPBOARD_LIMIT = 65_536
        private const val MAX_DATAGRAM_SIZE = 2_048
        internal const val ACTION_MOVE = 0
        internal const val ACTION_RELATIVE = 4
        private const val MAX_OUTBOUND_PACKETS = 256
        private const val FEEDBACK_SIZE = 28
        private const val UDP_SILENCE_TIMEOUT_NS = 3_000_000_000L
        private const val UDP_RECOVERY_STABLE_NS = 10_000_000_000L
        private const val LEGACY_UDP_PROBE_TIMEOUT_NS = 3_000_000_000L
        private const val MAX_UDP_RECOVERIES = 3
        private const val UDP_QUALITY_WINDOW_NS = 3_000_000_000L
        private const val MEDIA_DATAGRAM_MIN_BYTES = 500
        private const val UDP_MIN_FRAME_COMPLETION = 0.80
        /** A few NACKs can accompany a source-rate mismatch; require real loss. */
        private const val MIN_UDP_NACKS_FOR_FALLBACK = 10
        /** Fallback needs at least 5% of media datagrams to need repair. */
        private const val UDP_NACK_FALLBACK_DIVISOR = 20
        private const val NETWORK_PRESSURE_HOLD_NS = 10_000_000_000L
        private const val FRAME_QUEUE = 16
        /**
         * A keyframe is ~50-100 datagrams that a 2.4 GHz AP may release in one
         * aggregate after retries; the platform default buffer can overflow.
         */
        private const val UDP_RECEIVE_BUFFER = 1 shl 20

        internal fun encodePacket(kind: Int, payload: ByteArray): ByteArray {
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

        internal fun decodePacket(input: DataInputStream): Packet {
            val header = ByteArray(HEADER_SIZE)
            input.readFully(header)
            if (!header.copyOfRange(0, 4).contentEquals(MAGIC)) {
                throw IOException("bad OPV1 magic")
            }
            val length = ByteBuffer.wrap(header, 12, 4).order(ByteOrder.BIG_ENDIAN).int
            if (length < 0 || length > MAX_PACKET_PAYLOAD_BYTES) {
                throw IOException("bad OPV1 length $length")
            }
            val payload = ByteArray(length)
            input.readFully(payload)
            return Packet(header[4].toInt() and 0xFF, payload)
        }

        internal fun pingPayload(timestampUs: Long = System.nanoTime() / 1_000L): ByteArray =
            ByteBuffer.allocate(8).order(ByteOrder.BIG_ENDIAN).putLong(timestampUs).array()

        internal fun keyPayload(down: Boolean, keysym: Int): ByteArray =
            ByteBuffer.allocate(6).order(ByteOrder.BIG_ENDIAN).apply {
                put(if (down) 1 else 0)
                put(0)
                putInt(keysym)
            }.array()

        internal fun controlPayload(command: Int, value: Int? = null): ByteArray =
            if (value == null) {
                byteArrayOf(command.toByte())
            } else {
                ByteBuffer.allocate(5).order(ByteOrder.BIG_ENDIAN).apply {
                    put(command.toByte())
                    putInt(value)
                }.array()
            }

        internal const val INITIAL_BACKOFF_MS = 1_000L
        internal const val MAX_BACKOFF_MS = 10_000L

        internal fun isHostIdentityChanged(error: Throwable): Boolean {
            var curr: Throwable? = error
            while (curr != null) {
                if (curr is HostIdentityChangedException) return true
                val msg = curr.message.orEmpty()
                if (msg.contains("host identity changed", ignoreCase = true) ||
                    msg.contains("certificate pin mismatch", ignoreCase = true) ||
                    msg.contains("CertificateUnknown", ignoreCase = true) ||
                    msg.contains("certificate_unknown", ignoreCase = true)
                ) {
                    return true
                }
                curr = curr.cause
            }
            return false
        }

        internal fun isPinPairingFailure(error: Throwable): Boolean {
            var curr: Throwable? = error
            while (curr != null) {
                if (curr is PairingConfirmMismatchException ||
                    curr is PairingPinExpiredException ||
                    curr is PairingTooManyAttemptsException
                ) {
                    return true
                }
                val msg = curr.message.orEmpty()
                if (msg.contains("confirmation mismatch", ignoreCase = true) ||
                    msg.contains("PIN expired", ignoreCase = true) ||
                    msg.contains("too many pairing attempts", ignoreCase = true)
                ) {
                    return true
                }
                curr = curr.cause
            }
            return false
        }
    }
}




