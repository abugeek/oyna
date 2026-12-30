package oyna.abugeek.mobile

import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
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
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.getAndUpdate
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
import java.util.concurrent.atomic.AtomicInteger
import java.security.SecureRandom
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.TrustManager
import kotlin.random.Random
import kotlinx.coroutines.withContext
import org.json.JSONObject
import uniffi.oyna_viewer_ffi.LinkSampleFfi
import uniffi.oyna_viewer_ffi.PhoneFileReceiver
import uniffi.oyna_viewer_ffi.PhoneFilesLimits
import uniffi.oyna_viewer_ffi.PhoneReceiveEvent
import uniffi.oyna_viewer_ffi.phoneClipboardPictureOk
import uniffi.oyna_viewer_ffi.phoneClipboardPicturesOffered
import uniffi.oyna_viewer_ffi.phoneClipboardSyncOffered
import uniffi.oyna_viewer_ffi.phoneFilePacketIsIncoming
import uniffi.oyna_viewer_ffi.phoneFilesLimits
import uniffi.oyna_viewer_ffi.phoneSendFilesOffered
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.CoreException
import uniffi.oyna_core_ffi.Permissions
import uniffi.oyna_core_ffi.TlsSession
import uniffi.oyna_viewer_ffi.ModeSourceFfi
import uniffi.oyna_viewer_ffi.SessionModeFfi

/** Keep the original deadline for first video, active media and NACK copies.
 * After a quiet interval the remaining work is feedback and liveness checks. */
internal object UdpPoll {
    const val ACTIVE_MS = 3
    private const val QUIET_MS = 25
    private const val QUIET_AFTER_NS = 150_000_000L

    fun timeoutMs(hasVideo: Boolean, silenceNs: Long, resendPending: Boolean): Int =
        if (hasVideo && !resendPending && silenceNs >= QUIET_AFTER_NS) QUIET_MS else ACTIVE_MS
}

/**
 * OYN1 TCP client for the OynaStream host.
 *
 * Networking and input writes run on [Dispatchers.IO]; the UI observes
 * [status] and [videoSize], while a decoder consumes [framesChannel].
 */
class StreamClient(
    private val host: String,
    private val port: Int,
    udp: Boolean = true,
    private val preferredCodec: VideoCodec = VideoCodec.H264,
    private val pairingCode: String? = null,
    @Volatile private var requestedFps: Int = 60,
    private val telemetry: StreamTelemetry? = null,
    /** Diagnostic switch: false keeps UDP even when frame completion is poor. */
    private val udpLossFallback: Boolean = true,
    private val requestedWidth: Int = 1280,
    private val requestedHeight: Int = 720,
    @Volatile private var requestedBitrateKbps: Int = 6_000,
    private val requestedQualityPercent: Int = 72,
    /** The shared device identity and trust store; null means no trusted-device session and no downgrade. */
    private val deviceCore: Core? = null,
    /** Request one-off access to an untrusted host; nothing is stored. */
    private val oneOff: Boolean = false,
    /**
     * What this phone calls itself, sent in a one-off `hello` so the host's
     * prompt can name the visitor. Never sent to a paired host, which already
     * knows the name.
     */
    private val visitorName: String? = null,
    /** Initial audio output routing (client, host, or both). */
    initialAudioRoute: AudioOutputRoute = AudioOutputRoute.THIS_DEVICE,
    private val startup: FirstFrameTrace? = null,
) {
    data class Frame(
        val data: ByteArray,
        val ptsUs: Long,
        val keyframe: Boolean,
        val arrivedNs: Long = System.nanoTime(),
        /** Starting offset of the Annex-B / OBU access unit inside [data]. */
        val offset: Int = 0,
        /** Length of the access unit in bytes (`<= data.size - offset`). */
        val length: Int = data.size - offset,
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
        /**
         * Whether the host offers Desk/Game mode (Phase 3 plan 02).
         *
         * Without it the switch is hidden and no `SET_MODE` is sent: a command
         * nothing would answer is worse than no command.
         */
        val game: Boolean = false,
        /** The host lets this device watch but ignores its input. */
        val viewOnly: Boolean = false,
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

    private data class Packet(
        val kind: Int,
        val payload: ByteArray,
        val raw: ByteArray? = null,
        val flags: Int = 0,
    )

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

    /**
     * The host speaks device TLS but will not serve this device. Retrying is
     * pointless until the person pairs, so the connection loop stops instead of
     * reconnecting forever against a host that will keep refusing.
     */
    private class PairingRequiredException(message: String, cause: Throwable? = null) :
        IOException(message, cause)

    /**
     * The host offers no device session and this viewer has no long code, so
     * the only remaining path would be the removed plaintext protocol.
     * Terminal: no reconnect and no downgrade (plan 13 SEC1).
     */
    private class HostTooOldException(cause: Throwable? = null) :
        IOException(StreamFailure.HostTooOld.message, cause)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _status = MutableStateFlow("connecting to $host:$port")
    val status: StateFlow<String> = _status.asStateFlow()

    /** Where the connection is, in terms a person sees (native-experience.md §3). */
    enum class Phase { CONNECTING, LIVE, RECONNECTING, SHARING_OFF, UNREACHABLE, NEEDS_ADD, ENDED }

    private val _phase = MutableStateFlow(Phase.CONNECTING)
    val phase: StateFlow<Phase> = _phase.asStateFlow()
    private val _failure = MutableStateFlow<StreamFailure?>(null)

    /** Set once for a policy refusal; the UI maps it to a translated string. */
    val failure: StateFlow<StreamFailure?> = _failure.asStateFlow()
    private val _videoSize = MutableStateFlow<VideoSize?>(null)
    val videoSize: StateFlow<VideoSize?> = _videoSize.asStateFlow()
    private val _features = MutableStateFlow(HostFeatures())
    val features: StateFlow<HostFeatures> = _features.asStateFlow()
    private val _clipboardText = MutableStateFlow<String?>(null)

    /** The host's file limits; `null` when it takes no files from this device. */
    private val _filesLimits = MutableStateFlow<PhoneFilesLimits?>(null)
    val filesLimits: StateFlow<PhoneFilesLimits?> = _filesLimits.asStateFlow()

    /** Answers to a file transfer this phone started (types 21, 23, 24, 25). */
    @Volatile
    var onFilePacket: ((Int, ByteArray) -> Unit)? = null
    val clipboardText: StateFlow<String?> = _clipboardText.asStateFlow()

    /**
     * Text the host copied while clipboard sync is on (OYN1 type 14 with the
     * sync flag). Unlike [clipboardText] it is never an answer to Fetch, so the
     * screen writes it to this phone's clipboard without asking.
     */
    private val _syncedClipboard = MutableSharedFlow<String>(
        extraBufferCapacity = 4,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    val syncedClipboard: SharedFlow<String> = _syncedClipboard.asSharedFlow()

    /** A picture from the host's clipboard: one PNG or JPEG file, checked. */
    class HostPicture(val file: ByteArray, val synced: Boolean)

    private val _clipboardPictures = MutableSharedFlow<HostPicture>(
        extraBufferCapacity = 1,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    val clipboardPictures: SharedFlow<HostPicture> = _clipboardPictures.asSharedFlow()

    /** Pictures travel on the clipboard with this host, not only text. */
    @Volatile
    var clipboardPicturesOffered = false
        private set

    /** The host offers clipboard sync (a paired device that may use the clipboard). */
    private val _clipboardSyncOffered = MutableStateFlow(false)
    val clipboardSyncOffered: StateFlow<Boolean> = _clipboardSyncOffered.asStateFlow()

    /** Whether this phone wants clipboard sync; the screen sets it from Settings. */
    @Volatile
    private var clipboardSyncWanted = true

    /** Whether the host has been told about sync and file receiving on this connection. */
    @Volatile
    private var clipboardSyncSent: Boolean? = null

    @Volatile
    private var receiveFilesSent = false

    /**
     * Set before [start]. Only the capability reader opens the receiver,
     * and the host cannot send files until we acknowledge support.
     */
    internal var createFileReceiver: (() -> PhoneFileReceiver)? = null

    @Volatile
    private var fileReceiver: PhoneFileReceiver? = null

    /** What happened to files the computer is sending to this phone. */
    private val _incomingFiles = MutableSharedFlow<PhoneReceiveEvent>(
        extraBufferCapacity = 64,
        // Progress may be dropped under load; the last event (Finished) never is.
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    val incomingFiles: SharedFlow<PhoneReceiveEvent> = _incomingFiles.asSharedFlow()
    private val _notice = MutableStateFlow("")
    val notice: StateFlow<String> = _notice.asStateFlow()
    private val _approvalAsk = MutableStateFlow<ApprovalAsk?>(null)

    /**
     * Another device asks to use one of this person's devices. The screen
     * names both and answers with [answerApproval]; nothing is signed before.
     */
    val approvalAsk: StateFlow<ApprovalAsk?> = _approvalAsk.asStateFlow()
    private val _audioEnabled = MutableStateFlow(initialAudioRoute.playsOnClient)
    val audioEnabled: StateFlow<Boolean> = _audioEnabled.asStateFlow()
    @Volatile
    private var hostSpeakerMuted = initialAudioRoute.mutesHost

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

    /** Fresh for each connection, so an old one's late ping says nothing about it. */
    @Volatile private var linkPing = LinkPing()
    private val lostFrames = AtomicInteger()

    /** The last second for the shared link grader; also sends the next ping. */
    fun takeLinkSample(presented: Int, dropped: Int): LinkSampleFfi {
        val ping = linkPing
        val nowUs = System.nanoTime() / 1_000L
        val sample = ping.sample(presented, dropped + lostFrames.getAndSet(0), nowUs)
        val stamp = ByteBuffer.allocate(8).putLong(ping.send(nowUs)).array()
        enqueue(Packet(TYPE_PING, stamp))
        return sample
    }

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
    private val outgoingSignal = Channel<Unit>(capacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    private val lock = Any()

    @Volatile
    private var socket: Socket? = null

    @Volatile
    private var output: OutputStream? = null

    /** The core TLS session for a trusted-device connection, or null for a long code. */
    @Volatile
    private var tlsSession: TlsSession? = null

    /** Exporter media secret for the current device session. */
    @Volatile
    private var coreMediaSecret: ByteArray? = null

    /** Exporter media nonce for the current device session. */
    @Volatile
    private var coreMediaNonce: ByteArray? = null

    /** The host's identity key for the current device session. */
    @Volatile
    private var hostIdentityKey: ByteArray? = null

    @Volatile
    private var connected = false

    @Volatile
    private var helloCodec: VideoCodec? = null

    private var job: Job? = null

    private val pairing: PairingKey? = PairingKey.parse(pairingCode)
    private val pairingInvalid = !pairingCode.isNullOrBlank() && pairing == null

    // OYN2 datagrams are encrypted when a pairing token is present. A one-off
    // session stays on TCP so a blocked UDP path cannot end the visit.
    private val udpPreferred = udp && Oyn2Receiver.available && !oneOff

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
    private var udpReceiver: Oyn2Receiver? = null

    @Volatile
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

    /**
     * This client already carried a session on this host. A reconnect hello then
     * carries HELLO_TAKEOVER: the stream may come back without waiting for the
     * host to notice the dead socket.
     */
    @Volatile
    private var hadSession = false

    /**
     * Set when this client itself closed the socket to reconnect (a UDP stall),
     * so the next connection attempt skips the idle retry delay.
     */
    @Volatile
    private var reconnectImmediately = false

    @Volatile
    private var handshakeComplete = false

    @Volatile
    private var trustJob: Job? = null

    // A confirmed launch may send HELLO while Android builds the view.
    // No stream callbacks, trust sync, input or media until onResume.
    private val resumed = CompletableDeferred<Unit>()

    internal fun negotiate(dial: ViewerDial) {
        check(!oneOff && dial.matches(host, port, deviceCore, pairingCode))
        check(job == null)
        begin(dial)
    }

    fun start() {
        resumed.complete(Unit)
        if (job == null) begin(null)
    }

    private fun begin(dial: ViewerDial?) {
        Log.i(TAG, "start $host:$port")
        val startNs = System.nanoTime()
        _failure.value = null
        job = scope.launch {
            val writer = launch { writerLoop() }
            try {
                connectionLoop(dial, startNs)
            } finally {
                writer.cancel()
                closeSocket()
            }
        }
        // A stop can cancel the launch before its first coroutine poll.
        if (dial != null) job?.invokeOnCompletion { dial.discard() }
    }

    fun stop() {
        job?.cancel()
        job = null
        scope.cancel()
        closeSocket()
        frames.close()
        outgoing.clear()
        outgoingSignal.close()
        opusDecoder?.close()
        audio.close()
    }

    /**
     * Pairs this device with the host by comparing a code. The host must have an
     * offer open (its person pressed "Add a device"). Says whether the person
     * declined, trusted the host, or let it in just this once.
     */
    suspend fun pairDevice(
        scanned: String? = null,
        confirm: suspend (PairingComparison) -> PairingChoice,
    ): PairOutcome =
        withContext(Dispatchers.IO) {
            val core = deviceCore ?: throw IOException("device identity is unavailable")
            val target = InetSocketAddress(host, port)
            val raw = Socket().apply {
                tcpNoDelay = true
                connect(target, 4_000)
                soTimeout = 20_000
            }
            try {
                val pairedNow = // No name here: the address is not a name. The sheet falls back to the
                // card the person tapped ("Mac · F7WE") when the host sends none.
                if (scanned != null) CoreTls.pairScan(core, raw, scanned) else CoreTls.pair(core, raw, "", confirm)
                if (pairedNow.result != PairResult.DECLINED) {
                    _status.value = "paired with $host"
                    Log.i(TAG, "device paired with $host (${pairedNow.result.name.lowercase()})")
                }
                pairedNow
            } finally {
                runCatching { raw.close() }
            }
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
        _phase.value = Phase.RECONNECTING
        _status.value = "network changed; reconnecting"
        reconnectImmediately = true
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

    /**
     * Writes one framed file packet now, on the caller's thread (never the
     * main thread). File data does not go through [outgoing], which drops
     * its oldest entries when full; the socket's own backpressure paces it,
     * and input still interleaves between chunks.
     */
    fun writeFileFrame(frame: ByteArray): Boolean {
        if (!connected || !handshakeComplete) return false
        val stream = synchronized(lock) { output } ?: return false
        return try {
            synchronized(lock) {
                stream.write(frame)
                stream.flush()
            }
            true
        } catch (error: IOException) {
            Log.w(TAG, "file write failed", error)
            closeSocket()
            false
        }
    }

    /** The person's answer to [approvalAsk]. Only a yes signs anything. */
    fun answerApproval(allow: Boolean) {
        val ask = _approvalAsk.getAndUpdate { null } ?: return
        if (!allow) return
        val core = deviceCore ?: return
        // The unlock prompt can wait on the person, so it stays off the main thread.
        scope.launch {
            runCatching {
                core.approve(
                    ask.request,
                    Permissions(view = true, control = true, clipboard = true, files = true),
                )
            }
                .onSuccess { approval ->
                    Log.i(TAG, "approved a one-off access request")
                    enqueue(Packet(TYPE_APPROVAL, approval))
                }
                .onFailure {
                    Log.w(TAG, "could not approve the request", it)
                    _notice.value = "Could not approve one-off access."
                }
        }
    }

    private fun enqueue(packet: Packet) {
        outgoing.add(packet)
        outgoingSignal.trySend(Unit)
    }

    /**
     * Writes one complete OYN1 frame the shared Rust viewer built.
     *
     * Pad attach, detach and snapshot frames are assembled in Rust so the
     * mapping and the keep-alive live in one place; this only puts the bytes on
     * the wire, which is why the frame is not re-framed here.
     */
    fun sendFrame(frame: ByteArray) {
        if (!connected || frame.isEmpty()) {
            return
        }
        enqueue(Packet(0, EMPTY_PAYLOAD, raw = frame))
    }

    /**
     * Where the host's rumble commands go, if a pad layer is listening.
     *
     * Called on the reader coroutine; the pad layer marshals to the main
     * thread itself.
     */
    @Volatile
    var onRumble: ((pad: Int, low: Int, high: Int, ttlMs: Int) -> Unit)? = null

    /** Where the host's player-slot assignments go, if a pad layer is listening. */
    @Volatile
    var onPadAssign: ((pad: Int, slot: Int, reason: Int) -> Unit)? = null

    /**
     * Where the host's `SET_MODE` confirmations go.
     *
     * Called on the reader coroutine; the session marshals to the main thread.
     */
    @Volatile
    var onMode: ((mode: SessionModeFfi, source: ModeSourceFfi) -> Unit)? = null

    fun sendKey(down: Boolean, keysym: Int) {
        if (!connected) {
            return
        }
        val payload = ByteBuffer.allocate(6).order(ByteOrder.BIG_ENDIAN).apply {
            put(if (down) 1 else 0)
            put(0)
            putInt(keysym)
        }.array()
        enqueue(Packet(TYPE_KEY, payload))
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
        udpReceiver?.setFrameIntervalUs(1_000_000 / clean)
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
     * Routes audio to this device, host speakers, or both (parity with iOS).
     *
     * Sends `CONTROL_SPEAKER_MUTE` before `CONTROL_AUDIO` so `BOTH` never
     * momentarily mutes the host speakers when enabling stream audio.
     */
    fun setAudioRoute(route: AudioOutputRoute) {
        _audioEnabled.value = route.playsOnClient
        hostSpeakerMuted = route.mutesHost
        if (connected && _features.value.audio) {
            sendControl(CONTROL_SPEAKER_MUTE, if (route.mutesHost) 1 else 0)
            sendControl(CONTROL_AUDIO, audioControlValue(route.playsOnClient, _features.value))
        }
    }

    /**
     * Control 21 value: 2 asks for Opus (TCP type 13 encoding 2, or OYN2 audio
     * datagrams when UDP is active) and is only sent when the host lists
     * `opus` in capabilities and this device has a decoder. Everything else
     * keeps PCM, so older hosts and clients are unaffected.
     */
    private fun audioControlValue(enabled: Boolean, features: HostFeatures): Int =
        OpusWire.audioControlValue(enabled, opusDecoder != null, features.audioCodecs)

    fun requestClipboard() {
        if (connected && _features.value.clipboard) {
            sendControl(CONTROL_CLIPBOARD_READ, CLIPBOARD_TAKES_PICTURES)
        }
    }

    /**
     * Turns automatic clipboard sync on or off. With it on, the host sends its
     * text now and after every copy (see [syncedClipboard]); this phone sends
     * its own copies with [sendClipboard].
     */
    fun setClipboardSync(on: Boolean) {
        clipboardSyncWanted = on
        applyClipboardSync()
    }

    private fun applyClipboardSync() {
        if (!connected || !_clipboardSyncOffered.value) return
        val on = clipboardSyncWanted
        if (clipboardSyncSent == on) return
        clipboardSyncSent = on
        Log.i(TAG, "clipboard sync on=$on")
        sendControl(CONTROL_CLIPBOARD_SYNC, if (on) 1 or CLIPBOARD_TAKES_PICTURES else 0)
    }

    /** Stops files the computer is sending, from this side. */
    fun cancelIncomingFiles() {
        val frame = fileReceiver?.cancel() ?: return
        sendFrame(frame)
        _incomingFiles.tryEmit(PhoneReceiveEvent.Cancelled)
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

    /**
     * Plan 17: a trusted host's wake details belong with its device record, so
     * the app can wake it later while it sleeps. A one-off or long-code session
     * has no trusted host key and stores nothing.
     */
    private fun storeWakeDetails(wake: JSONObject?) {
        val core = deviceCore ?: return
        val peer = hostIdentityKey ?: return
        if (wake == null || wake.optInt("version", 0) != 1) {
            return
        }
        val array = wake.optJSONArray("interfaces") ?: return
        val interfaces = buildList {
            for (index in 0 until minOf(16, array.length())) {
                val item = array.optJSONObject(index) ?: continue
                val mac = item.optString("mac", "")
                val broadcast = item.optString("broadcast", "")
                if (mac.isNotEmpty() && broadcast.isNotEmpty()) {
                    add(uniffi.oyna_core_ffi.WakeInterface(mac = mac, broadcast = broadcast))
                }
            }
        }
        if (interfaces.isEmpty()) {
            return
        }
        runCatching { core.storeWake(peer, interfaces) }
            .onSuccess { stored -> if (stored) Log.i(TAG, "stored wake details for a trusted host") }
            .onFailure { Log.w(TAG, "could not store wake details", it) }
    }

    /** Sends this device's signed introductions and revocations to the host. */
    private fun sendTrustRecords() {
        val core = deviceCore ?: return
        val peer = hostIdentityKey
        if (peer == null) {
            Log.w(TAG, "no host identity for trust sync")
            return
        }
        val records = runCatching { core.recordsFor(peer) }
            .onFailure { Log.w(TAG, "could not build trust records", it) }
            .getOrNull() ?: return
        if (records.isEmpty()) {
            Log.i(TAG, "no trust records to send")
            return
        }
        Log.i(TAG, "sending ${records.size} signed trust record(s)")
        records.forEach { record ->
            outgoing.add(Packet(TYPE_TRUST, record))
        }
        outgoingSignal.trySend(Unit)
    }

    /**
     * Sends one `SET_MODE` (control 28).
     *
     * The mode and the source ride the ordinary control payload packed into its
     * value, so no new control shape was needed. Only sent when the host
     * advertised the capability.
     */
    fun sendMode(mode: SessionModeFfi, source: ModeSourceFfi) {
        if (!connected || !_features.value.game) {
            return
        }
        sendControl(CONTROL_SET_MODE, SessionModeWire.value(mode, source))
        Log.i(TAG, "session mode ${mode.name.lowercase()} from ${source.name.lowercase()}")
    }

    fun drawMark(kind: Int, point: Int) {
        if (kind in 33..35) sendControl(kind, point)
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
        enqueue(Packet(TYPE_CONTROL, payload))
    }

    /** Sends one PNG or JPEG file; the host needs [clipboardPicturesOffered]. */
    fun sendClipboardPicture(file: ByteArray) {
        if (!connected || !clipboardPicturesOffered || !phoneClipboardPictureOk(file)) return
        Log.i(TAG, "sending clipboard picture bytes=${file.size}")
        enqueue(Packet(TYPE_CLIPBOARD_PICTURE, file))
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
        while (currentCoroutineContext().isActive) {
            // The hello is sent directly. Leave queued packets intact until
            // the handshake has finished and the connection wakes this writer.
            val packet = if (handshakeComplete) outgoing.poll() else null
            if (packet == null) {
                // stop() can close the channel before coroutine cancellation
                // reaches a suspended receive. That is a normal disconnect.
                if (outgoingSignal.receiveCatching().isClosed) return
                continue
            }
            val stream = synchronized(lock) { output } ?: continue
            try {
                val bytes = packet.raw ?: packet(packet.kind, packet.payload)
                synchronized(lock) {
                    stream.write(bytes)
                    stream.flush()
                }
            } catch (error: IOException) {
                Log.w(TAG, "writerLoop send failed", error)
                _status.value = "send failed: ${error.message ?: error.javaClass.simpleName}"
                closeSocket()
            }
        }
    }

    private suspend fun connectionLoop(launch: ViewerDial?, startNs: Long) {
        var pending = launch
        while (currentCoroutineContext().isActive) {
            // The radio is gone (ENETUNREACH while Wi-Fi reassociates): retrying
            // sooner costs nothing and rejoins the moment the route returns.
            var unreachable = false
            try {
                val first = pending
                pending = null
                if (first == null) resumed.await()
                connectOnce(first, startNs)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (timeout: SocketTimeoutException) {
                Log.e(TAG, "timeout")
                if (currentCoroutineContext().isActive) {
                    _phase.value = if (!connected) Phase.UNREACHABLE else Phase.RECONNECTING
                    _status.value = if (!connected) "$host timed out (check firewall or Wi-Fi)" else "stream timeout; reconnecting"
                }
            } catch (closed: EOFException) {
                Log.e(TAG, "EOF: ${closed.message}")
                if (currentCoroutineContext().isActive) {
                    _phase.value = Phase.RECONNECTING
                    _status.value = "disconnected; reconnecting"
                }
            } catch (refused: java.net.ConnectException) {
                // Only a refusal comes from the other device. Anything else here,
                // such as ENETUNREACH, means this phone has no route to it.
                unreachable = refused.message?.contains("ECONNREFUSED") != true
                Log.i(TAG, "connect failed (${if (unreachable) "no route" else "sharing off"}): ${refused.message}")
                if (unreachable && currentCoroutineContext().isActive) {
                    _phase.value = if (!connected) Phase.UNREACHABLE else Phase.RECONNECTING
                    _status.value = "no route to $host; reconnecting"
                } else if (currentCoroutineContext().isActive) {
                    _phase.value = Phase.SHARING_OFF
                    _status.value = "sharing is off on $host; waiting"
                }
            } catch (closed: SocketException) {
                Log.e(TAG, "socket error: ${closed.message}")
                unreachable = closed.message?.contains("ENETUNREACH") == true
                if (currentCoroutineContext().isActive) {
                    _phase.value = Phase.RECONNECTING
                    _status.value = "disconnected; reconnecting"
                }
            } catch (notPaired: PairingRequiredException) {
                Log.w(TAG, "pairing required", notPaired)
                if (currentCoroutineContext().isActive) {
                    _phase.value = Phase.NEEDS_ADD
                    _status.value = notPaired.message ?: "pair this device with the host"
                }
                break
            } catch (tooOld: HostTooOldException) {
                Log.w(TAG, "host offers no authenticated transport", tooOld)
                if (currentCoroutineContext().isActive) {
                    _failure.value = StreamFailure.HostTooOld
                    _phase.value = Phase.ENDED
                    _status.value = StreamFailure.HostTooOld.message
                }
                break
            } catch (busy: HostBusyException) {
                Log.w(TAG, "host declined or busy")
                if (currentCoroutineContext().isActive) {
                    _phase.value = Phase.ENDED
                    _status.value = "the host declined or is busy"
                }
                break
            } catch (error: IOException) {
                Log.e(TAG, "connection failed", error)
                // With TLS 1.3 a host that refuses this device's certificate says
                // so after the handshake, on the first read, as an alert such as
                // `AccessDenied`. Reconnecting would meet the same refusal forever;
                // the only way forward is to add the device (rig, 2026-11-09).
                val refused = generateSequence<Throwable>(error) { it.cause }.any { cause ->
                    REFUSED_ALERTS.any { alert -> cause.message?.contains(alert) == true }
                }
                if (refused) {
                    if (currentCoroutineContext().isActive) {
                        _phase.value = Phase.NEEDS_ADD
                        _status.value = "the host does not know this device yet"
                    }
                    break
                }
                unreachable = error.message?.contains("ENETUNREACH") == true
                if (currentCoroutineContext().isActive) {
                    _phase.value = Phase.RECONNECTING
                    _status.value = "error: ${error.message ?: "I/O"}; reconnecting"
                }
            } catch (error: Exception) {
                // A core TLS alert (revoked device, bad certificate, closed
                // session) is a normal reconnect reason, not an app crash.
                Log.e(TAG, "connection failed", error)
                if (currentCoroutineContext().isActive) {
                    _phase.value = Phase.RECONNECTING
                    _status.value =
                        "error: ${error.message ?: error.javaClass.simpleName}; reconnecting"
                }
            } finally {
                closeSocket()
            }
            if (!currentCoroutineContext().isActive) {
                break
            }
            if (oneOff) {
                // A one-off request is approved once; asking again would prompt
                // the host's person on every retry.
                _phase.value = Phase.ENDED
                _status.value = "one-off session ended"
                break
            }
            val immediate = reconnectImmediately
            reconnectImmediately = false
            delay(if (immediate) 50L else if (unreachable) 250L else 1_000L)
        }
    }

    // Local setup only. The connection loop closes both resources on
    // cancellation or failed login. Nothing reads the socket before ACK.
    private fun prepareUdp() {
        udpPort = 0
        udpSessionId = 0
        if (!wantsUdp) return
        try {
            val datagram = DatagramSocket()
            udpSocket = datagram
            datagram.soTimeout = UdpPoll.ACTIVE_MS
            datagram.receiveBufferSize = UDP_RECEIVE_BUFFER
            runCatching { datagram.trafficClass = 0xB8 }
            val session = Random.nextInt(1, Int.MAX_VALUE)
            udpReceiver = Oyn2Receiver(session, pairing?.token)
            udpPort = datagram.localPort
            udpSessionId = session
            Log.i(TAG, "OYN2 UDP listening")
        } catch (error: Exception) {
            Log.w(TAG, "OYN2 UDP setup failed; using TCP", error)
            runCatching { udpSocket?.close() }
            udpSocket = null
            udpReceiver?.close()
            udpReceiver = null
        }
    }

    private suspend fun connectOnce(dial: ViewerDial?, startNs: Long) {
        if (pairingInvalid) {
            throw IOException("invalid pairing code")
        }
        if (selectViewerTransport(oneOff, pairing != null, deviceCore != null) ==
            ViewerTransport.REFUSED_HOST_TOO_OLD
        ) {
            // Neither a trusted-device session nor a long code. The removed
            // plaintext protocol is the only thing left, so refuse (SEC1).
            throw HostTooOldException()
        }
        val openedNs = dial?.openedNs ?: startNs
        startup?.opening(openedNs)
        val claimedNs = System.nanoTime()
        // A claimed dial is already connecting and authenticating on its own
        // worker. Use that wait to bind the port we will advertise in HELLO.
        if (dial != null) prepareUdp()
        suspend fun openRaw(warm: ViewerDial?): Socket {
            val raw = warm?.connected?.await() ?: Socket()
            socket = raw
            if (warm == null) ViewerDial.connect(raw, host, port)
            return raw
        }
        val candidate: Socket
        val input: DataInputStream
        var deviceTls: TlsSession? = null
        if (oneOff) {
            val core = deviceCore ?: throw IOException("device identity is unavailable")
            val raw = Socket().apply {
                tcpNoDelay = true
                connect(InetSocketAddress(host, port), 4_000)
                // The host may be waiting for another trusted device to
                // approve the one-off request; that can take up to two minutes.
                soTimeout = 150_000
            }
            socket = raw
            val secure = CoreTls.connectOnce(core, raw)
            val keys = secure.sessionKeys()
            deviceTls = secure
            coreMediaSecret = keys.mediaSecret
            coreMediaNonce = keys.nonce
            hostIdentityKey = secure.peerPublicKey()
            candidate = raw
            input = DataInputStream(BufferedInputStream(TlsInput(candidate, secure)))
        } else if (pairing != null) {
            val key = pairing
            var pinned: TlsSession? = null
            val core = deviceCore
            if (core != null) {
                val raw = openRaw(dial)
                val code = pairingCode ?: ""
                pinned = try {
                    val login = dial?.handshake?.await() ?: run {
                        val session = CoreTls.connectLegacy(core, raw, code)
                        val direct = session.pinnedOnly() || ViewerDial.pinnedLogin.matches(host, port, key.fingerprint)
                        val proof = if (direct) PinnedProof.PINNED else PinnedProof.UPGRADE
                        provePinned(raw, session, key, proof)
                    }
                    socket = login.socket
                    when (checkNotNull(login.proof)) {
                        PinnedProof.UPGRADE -> CoreTls.completeLegacyUpgrade(login, core, code)
                        PinnedProof.PINNED -> {
                            if (login.socket !== raw) ViewerDial.pinnedLogin.record(host, port, key.fingerprint)
                            login.session
                        }
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    val retried = dial?.replaced(raw) == true
                    dial?.discard()
                    runCatching { raw.close() }
                    socket = null
                    // Never make a third attempt after a failed fresh OPA1 login.
                    if (retried) throw error
                    Log.i(TAG, "core login unavailable; using platform pinned TLS", error)
                    null
                }
            }
            if (pinned != null) {
                deviceTls = pinned
                candidate = socket ?: throw IOException("stream closed during TLS setup")
                input = DataInputStream(BufferedInputStream(TlsInput(candidate, pinned)))
            } else {
                val raw = openRaw(null)
                val secure = createPinnedSocket(raw)
                secure.startHandshake()
                socket = secure
                input = DataInputStream(BufferedInputStream(secure.inputStream))
                authenticatePinned(secure.outputStream, input, key.token)
                if (core != null) ViewerDial.pinnedLogin.record(host, port, key.fingerprint)
                candidate = secure
            }
        } else {
            // selectViewerTransport above guarantees an identity here.
            val core = deviceCore ?: throw HostTooOldException()
            val raw = openRaw(dial)
            val secure = try {
                dial?.handshake?.await()?.session ?: CoreTls.connect(core, raw, pairing = false)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                runCatching { raw.close() }
                socket = null
                // An unpaired phone does not get a trust error: it fails
                // certificate verification, because the host's certificate
                // is only accepted once this device is in its trusted
                // group. `CoreTls` wraps that in an IOException, so the
                // text is what distinguishes it from a host that cannot do
                // device TLS at all. Both are terminal; only the first is
                // actionable, and retrying it would put the useless
                // plaintext handshake on the wire.
                val unpaired = when (error) {
                    is CoreException.Trust,
                    is CoreException.Pairing,
                    is CoreException.Offer -> true
                    // Our own check of the host's certificate failed, or the host
                    // refused this device with a TLS alert. A Windows host answers
                    // an unknown phone with `AccessDenied` (found on the rig,
                    // 2026-11-09); without this the phone retried forever and never
                    // offered to add the device.
                    else -> error.message?.let { text ->
                        text.contains("invalid peer certificate") ||
                            REFUSED_ALERTS.any { alert -> text.contains(alert) }
                    } == true
                }
                if (unpaired) {
                    throw PairingRequiredException(
                        "pair this device with the host first",
                        error,
                    )
                }
                Log.i(TAG, "host did not complete device TLS; refusing to downgrade", error)
                throw HostTooOldException(error)
            }
            val keys = secure.sessionKeys()
            deviceTls = secure
            coreMediaSecret = keys.mediaSecret
            coreMediaNonce = keys.nonce
            hostIdentityKey = secure.peerPublicKey()
            candidate = socket ?: throw IOException("stream closed during TLS setup")
            input = DataInputStream(BufferedInputStream(TlsInput(candidate, secure)))
        }
        val authenticatedNs = System.nanoTime()
        val activeTls = deviceTls
        tlsSession = activeTls
        synchronized(lock) {
            output = if (activeTls != null) {
                TlsOutput(candidate, activeTls)
            } else {
                candidate.getOutputStream()
            }
            connected = true
        }
        _phase.value = Phase.LIVE
        _status.value = when {
            oneOff -> "connected $host:$port (one-off, view only)"
            pairing != null -> "connected $host:$port (pinned TLS 1.3)"
            activeTls != null -> "connected $host:$port (trusted device)"
            else -> "connected $host:$port (TLS)"
        }
        handshakeComplete = false
        waitingForKeyframe = false
        if (dial == null) prepareUdp()
        val hello = helloPacket()
        synchronized(lock) {
            val stream = output ?: throw IOException("stream closed before hello")
            stream.write(hello)
            stream.flush()
        }

        val helloNs = System.nanoTime()
        // Wait patiently while the host's person answers the consent prompt
        // (Windows waits 25s, macOS waits 60s, one-off waits 120s).
        candidate.soTimeout = 150_000
        val reply = readPacket(input)
        val ackNs = System.nanoTime()
        if (dial != null && activeTls != null) runCatching { candidate.trafficClass = 0 }
        resumed.await()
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
        if (activeTls != null) dial?.accepted()
        if (startup?.pending == true) {
            dial?.timings(authenticatedNs)?.let { Log.i(TAG, it) }
            Log.i(TAG, "oyna_negotiation platform=android claim_us=${(claimedNs - openedNs) / 1000} " +
                "auth_us=${(authenticatedNs - openedNs) / 1000} hello_us=${(helloNs - openedNs) / 1000} " +
                "ack_us=${(ackNs - openedNs) / 1000}")
        }
        candidate.soTimeout = 15_000
        if (lastUdpTransport) {
            val datagram = udpSocket
            val receiver = udpReceiver
            // A device session uses the TLS exporter values; a long-code session
            // uses the token and the nonce the host chose in the ack. The
            // device values win: a stale pairing record must never shadow the
            // keys this connection actually negotiated (the host rejected every
            // sealed NACK when it did, which collapsed the bitrate and forced
            // TCP — rig, 2026-11-01).
            val token = coreMediaSecret ?: pairing?.token
            val nonce = coreMediaNonce ?: lastSessionNonce
            if (receiver != null && nonce != null && token != null) {
                // The receiver was built before the hello; key it for this session before
                // any datagram arrives.
                if (!receiver.useSessionKeys(token, nonce)) {
                    throw IOException("could not key the media receiver for this session")
                }
                Log.i(
                    TAG,
                    "OYN2 media uses a per-session key (device=${coreMediaSecret != null} " +
                        "pairingToken=${pairing?.token != null} nonce=${coreMediaNonce != null || lastSessionNonce != null} " +
                        "uplinkNack=$udpUplinkNack)",
                )
            }
            if (datagram != null && receiver != null) {
                receiver.setFrameIntervalUs(1_000_000 / maxOf(1, currentFps))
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
        linkPing = LinkPing()
        handshakeComplete = true
        hadSession = true
        outgoingSignal.trySend(Unit)
        if (!oneOff) {
            // Off the session's path: KeyStore unlock can wait on a person
            // (biometric / device credential prompt) and must never stall
            // control packets, keyframe requests, or the TCP read loop.
            trustJob?.cancel()
            trustJob = scope.launch { sendTrustRecords() }
        }
        if (lastUdpTransport) {
            // Media and heartbeats flow over UDP; an idle TCP control socket
            // must not fire the handshake's 15 s read timeout and tear down a
            // healthy stream. UDP_SILENCE_TIMEOUT_NS detects dead hosts instead.
            runCatching { candidate.soTimeout = 0 }
        }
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
                        val ptsUs = readBeLong(packet.payload, 0)
                        val keyframe = (packet.payload[8].toInt() and 1) != 0
                        deliverFrame(
                            Frame(
                                data = packet.payload,
                                ptsUs = ptsUs,
                                keyframe = keyframe,
                                offset = 12,
                                length = packet.payload.size - 12,
                            ),
                        )
                    }
                }
                TYPE_PONG -> if (packet.payload.size >= 8) {
                    linkPing.onReply(readBeLong(packet.payload, 0), System.nanoTime() / 1_000L)
                }
                TYPE_CAPABILITIES -> applyCapabilities(packet.payload)
                TYPE_FILE_OFFER, TYPE_FILE_DATA -> receiveFilePacket(packet)
                TYPE_FILE_REPLY, TYPE_FILE_CREDIT, TYPE_FILE_CANCEL, TYPE_FILE_DONE -> {
                    // A cancel for a transfer the computer started (its id has
                    // the host bit) belongs to the receiver, not the sender.
                    if (packet.kind == TYPE_FILE_CANCEL &&
                        phoneFilePacketIsIncoming(packet.kind.toUByte(), packet.payload)
                    ) {
                        receiveFilePacket(packet)
                        continue
                    }
                    // Bounded like any small control payload; the shared
                    // sender checks the rest.
                    if (packet.payload.size <= 64) onFilePacket?.invoke(packet.kind, packet.payload)
                }
                TYPE_AUDIO -> applyAudio(packet.payload)
                TYPE_CLIPBOARD -> {
                    if (packet.payload.size <= CLIPBOARD_LIMIT) {
                        val text = String(packet.payload, Charsets.UTF_8)
                        Log.i(TAG, "host clipboard bytes=${packet.payload.size}")
                        if (packet.flags and CLIPBOARD_FLAG_SYNC != 0) {
                            _syncedClipboard.tryEmit(text)
                        } else {
                            _clipboardText.value = text
                        }
                    }
                }
                TYPE_CLIPBOARD_PICTURE -> {
                    // Checked before anything decodes it: format, bytes and pixels.
                    if (phoneClipboardPictureOk(packet.payload)) {
                        Log.i(TAG, "host clipboard picture bytes=${packet.payload.size}")
                        _clipboardPictures.tryEmit(
                            HostPicture(packet.payload, synced = packet.flags and CLIPBOARD_FLAG_SYNC != 0),
                        )
                    }
                }
                TYPE_TRUST -> {
                    val core = deviceCore
                    if (core != null && !oneOff) {
                        runCatching { core.applyRecord(packet.payload) }
                            .onSuccess { event ->
                                if (event != null) Log.i(TAG, "applied trust record: $event")
                            }
                            .onFailure { Log.w(TAG, "refused trust record", it) }
                    }
                }
                TYPE_APPROVAL_REQUEST -> {
                    // Never approve unseen: name who asks and for which device,
                    // and wait for the person's answer.
                    val core = deviceCore
                    if (core != null && !oneOff) {
                        runCatching { core.describeApprovalRequest(packet.payload) }
                            .onSuccess { info ->
                                _approvalAsk.value = ApprovalAsk(
                                    requester = info.requesterName,
                                    host = info.hostName,
                                    request = packet.payload,
                                )
                            }
                            .onFailure { Log.w(TAG, "could not read an access request", it) }
                    }
                }
                TYPE_NOTICE -> {
                    _notice.value = String(
                        packet.payload.copyOfRange(0, minOf(2048, packet.payload.size)),
                        Charsets.UTF_8,
                    )
                }
                TYPE_RUMBLE -> {
                    if (packet.payload.size >= 7) {
                        val bytes = ByteBuffer.wrap(packet.payload).order(ByteOrder.BIG_ENDIAN)
                        onRumble?.invoke(
                            bytes.get(0).toInt() and 0xFF,
                            bytes.getShort(1).toInt() and 0xFFFF,
                            bytes.getShort(3).toInt() and 0xFFFF,
                            bytes.getShort(5).toInt() and 0xFFFF,
                        )
                    }
                }
                TYPE_CONTROL -> {
                    if (packet.payload.size >= 5 && (packet.payload[0].toInt() and 0xFF) == CONTROL_SET_MODE) {
                        val value = ByteBuffer.wrap(packet.payload, 1, 4).order(ByteOrder.BIG_ENDIAN).int
                        val mode = SessionModeWire.mode(value)
                        val source = SessionModeWire.source(value)
                        if (mode != null && source != null) {
                            onMode?.invoke(mode, source)
                        }
                    }
                }
                TYPE_PAD_ASSIGN -> {
                    if (packet.payload.size >= 3) {
                        onPadAssign?.invoke(
                            packet.payload[0].toInt() and 0xFF,
                            packet.payload[1].toInt() and 0xFF,
                            packet.payload[2].toInt() and 0xFF,
                        )
                    }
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
        // Sealed NACKs are possible on a device-TLS session as well: its keys
        // come from the exporter, not from a pairing token.
        udpUplinkNack = udpTransport && (coreMediaSecret != null || pairing != null) &&
            udpSourcePort != 0 &&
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
        udpReceiver?.setFrameIntervalUs(1_000_000 / maxOf(1, fps))
        val transport = when {
            pairing != null && udpTransport -> "TLS + AES-GCM UDP"
            udpTransport -> "UDP media"
            pairing != null -> "TLS/TCP media"
            else -> "TCP media"
        }
        startup?.negotiated(System.nanoTime())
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
        _filesLimits.value = runCatching { phoneFilesLimits(payload) }.getOrNull()
        _clipboardSyncOffered.value = runCatching { phoneClipboardSyncOffered(payload) }.getOrDefault(false)
        clipboardPicturesOffered = runCatching { phoneClipboardPicturesOffered(payload) }.getOrDefault(false)
        applyClipboardSync()
        val canReceive = runCatching { phoneSendFilesOffered(payload) }.getOrDefault(false)
        if (canReceive && !receiveFilesSent && fileReceiver == null) {
            fileReceiver = runCatching { createFileReceiver?.invoke() }
                .onFailure { Log.w(TAG, "folder for received files unavailable", it) }.getOrNull()
        }
        if (canReceive && fileReceiver != null && !receiveFilesSent) {
            // The computer may now offer files; they land in this phone's
            // Downloads. Only a paired device is offered this.
            receiveFilesSent = true
            sendControl(CONTROL_RECEIVE_FILES, 1)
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
            game = json.optJSONObject("game")?.optInt("version", 0) == 1,
            viewOnly = json.optBoolean("viewOnly", false),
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
                "displays=${displays.size} heartbeat=${updated.heartbeat} game=${updated.game} viewOnly=${updated.viewOnly} " +
                "audioCodecs=${updated.audioCodecs} opusDecoder=${opusDecoder != null}",
        )
        _features.value = updated
        storeWakeDetails(json.optJSONObject("wake"))
        if (updated.audio) {
            // Send speaker-mute preference before enabling audio so "Both" mode
            // never momentarily mutes the host speakers on connect or reconnect.
            sendControl(CONTROL_SPEAKER_MUTE, if (hostSpeakerMuted) 1 else 0)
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

    /** OYN1 type 13 encoding 2: u16 length-prefixed Opus packets of equal duration. */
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
    private fun drainUdpAudio(receiver: Oyn2Receiver) {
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

    private fun logUdpAudio(receiver: Oyn2Receiver) {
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

    private suspend fun udpLoop(socket: DatagramSocket, receiver: Oyn2Receiver) {
        val buffer = ByteArray(MAX_DATAGRAM_SIZE)
        val datagram = DatagramPacket(buffer, buffer.size)
        var lastPoll = 0L
        var lastReport = 0L
        var lastKeepalive = 0L
        var lastAudioLog = System.nanoTime()
        var lastDatagramAt = System.nanoTime()
        var timeoutMs = UdpPoll.ACTIVE_MS
        var hasVideo = false
        var adaptiveTimeout = true
        var firstDatagramAt = 0L
        var sawDatagram = false
        var qualityWindowStart = 0L
        var qualityMediaDatagrams = 0
        var qualityFrames = 0
        var qualityNacks = 0
        var consecutivePoorUdpWindows = 0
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
                Log.i(TAG, "OYN2 UDP punch sent to $host:$udpSourcePort from ${socket.localPort}")
            }.onFailure {
                Log.w(TAG, "OYN2 UDP punch failed", it)
            }
        }
        try {
            var ingestErrors = 0
            while (currentCoroutineContext().isActive) {
                var receivedFrames = 0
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
                        val readyFlags = receiver.ingest(buffer, datagram.length)
                        if (readyFlags < 0) {
                            if (ingestErrors++ < 5) {
                                Log.w(TAG, "OYN2 UDP ingest error code=$readyFlags")
                            }
                        } else {
                            if ((readyFlags and 1) != 0) {
                                receivedFrames = drainUdpFrames(receiver)
                                if (receivedFrames > 0) hasVideo = true
                                qualityFrames += receivedFrames
                            }
                            if ((readyFlags and 2) != 0) {
                                drainUdpAudio(receiver)
                            }
                        }
                    }
                } catch (_: SocketTimeoutException) {
                    // The poll below releases expired reorder entries and drains
                    // both queues. Don't cross JNI twice on every quiet tick.
                } catch (error: IOException) {
                    if (!currentCoroutineContext().isActive) {
                        break
                    }
                    Log.w(TAG, "UDP receive failed", error)
                    break
                }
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
                        consecutivePoorUdpWindows++
                        if (consecutivePoorUdpWindows >= 3) {
                            Log.w(
                                TAG,
                                "UDP video loss: completed ${"%.0f".format(completed * 100)}% " +
                                    "of ${expectedFrames.toInt()} frames with $qualityNacks NACKs " +
                                    "for $consecutivePoorUdpWindows windows; switching to TCP",
                            )
                            wantsUdp = false
                            _status.value = "UDP video loss; switching to TCP"
                            closeSocket()
                            return
                        }
                        Log.w(
                            TAG,
                            "UDP quality dip ($consecutivePoorUdpWindows/3): completed " +
                                "${"%.0f".format(completed * 100)}% with $qualityNacks NACKs; keeping UDP",
                        )
                    } else {
                        consecutivePoorUdpWindows = 0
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
                    // A path that has never delivered a datagram is blocked,
                    // not lossy: the host answers the punch within a frame or
                    // two and then sends a heartbeat every second. Probe that
                    // case for 1 s and give up after two attempts, so a
                    // UDP-blocked network reaches TCP in about two seconds
                    // instead of the eleven the mid-session rule needs. A
                    // path that has carried datagrams keeps the 3 s rule, so
                    // a real radio hiccup does not cost the viewer UDP.
                    val startup = firstDatagramAt == 0L
                    val silenceTimeout = if (startup) {
                        UDP_STARTUP_SILENCE_TIMEOUT_NS
                    } else {
                        UDP_SILENCE_TIMEOUT_NS
                    }
                    if (now - lastDatagramAt >= silenceTimeout) {
                        recoverUdp(
                            "no UDP datagrams for ${silenceTimeout / 1_000_000} ms",
                            if (startup) MAX_UDP_STARTUP_RECOVERIES else MAX_UDP_RECOVERIES,
                        )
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
                if (now - lastPoll >= UdpPoll.ACTIVE_MS * 1_000_000L) {
                    if (receiver.poll()) {
                        udpKeyframeRequests++
                        lostFrames.incrementAndGet()
                        requestKeyframe()
                    }
                    val released = drainUdpFrames(receiver)
                    if (released > 0) hasVideo = true
                    qualityFrames += released
                    drainUdpAudio(receiver)
                    val uplinkAddress = hostAddress
                    if (uplinkAddress != null && udpSourcePort != 0 && now - lastKeepalive >= 500_000_000L) {
                        lastKeepalive = now
                        runCatching {
                            socket.send(DatagramPacket(ByteArray(1), 1, uplinkAddress, udpSourcePort))
                        }
                    }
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
                // A datagram wakes receive() immediately regardless of SO_TIMEOUT.
                // Restore the repair cadence before waiting for its next fragment.
                val nextTimeout = UdpPoll.timeoutMs(hasVideo, now - lastDatagramAt, uplinkResends.isNotEmpty())
                if (adaptiveTimeout && nextTimeout != timeoutMs) {
                    try {
                        socket.soTimeout = nextTimeout
                        timeoutMs = nextTimeout
                    } catch (error: java.net.SocketException) {
                        if (socket.isClosed) break
                        adaptiveTimeout = false
                        Log.w(TAG, "could not change UDP poll interval", error)
                    }
                }
                if (now - lastAudioLog >= 10_000_000_000L) {
                    logUdpAudio(receiver)
                    lastAudioLog = now
                }
                if (now - lastReport >= 200_000_000L) {
                    udpRepairRttMs = receiver.repairRttUs() / 1000
                    val report = receiver.report(udpRepairRttMs, 1000 / maxOf(1, currentFps))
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
        }
    }

    /** Sends one sealed NACK to the host's UDP sender port. */
    private fun sendUplink(socket: DatagramSocket, address: InetAddress, datagram: ByteArray): Boolean =
        runCatching {
            socket.send(DatagramPacket(datagram, datagram.size, address, udpSourcePort))
        }.onFailure {
            Log.w(TAG, "OYN2 UDP NACK send failed; using TCP", it)
        }.isSuccess

    /**
     * Re-runs the handshake with a fresh UDP socket.
     *
     * The first two stalls keep UDP; the third falls back to TCP so a network
     * that cannot carry UDP at all does not reconnect forever. A later network
     * change resets the budget and tries UDP again.
     */
    private fun recoverUdp(reason: String, maxRecoveries: Int = MAX_UDP_RECOVERIES) {
        udpRecoveryAttempts += 1
        val fallback = udpRecoveryAttempts >= maxRecoveries
        Log.w(TAG, "UDP stalled ($reason); attempt=$udpRecoveryAttempts fallback=$fallback")
        if (fallback) {
            wantsUdp = false
            _status.value = "UDP stalled; reconnecting over TCP"
        } else {
            _status.value = "UDP stalled; renegotiating"
        }
        // The stall was already three seconds (or a full startup probe) of
        // silence: waiting another second before the fresh handshake only adds
        // to the outage, so this reconnect skips connectionLoop's idle delay.
        reconnectImmediately = true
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
        if (startup?.pending == true) startup.received(frame.arrivedNs)
        telemetry?.onFrameArrived(frame.ptsUs, frame.length, frame.keyframe)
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
        if (!frame.keyframe && startup?.pending == true) {
            // The hardware component may still be opening. Keep its decodable
            // prefix, including the only IDR of a motionless desktop. Resume
            // after the lost delta only when a new reference arrives.
            telemetry?.onDrop(StreamTelemetry.Drop.CHANNEL)
            waitingForKeyframe = true
            requestKeyframe()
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

    private fun drainUdpFrames(receiver: Oyn2Receiver): Int {
        var received = 0
        repeat(32) {
            val raw = receiver.pop() ?: return received
            if (raw.size >= 12) {
                val ptsUs = readBeLong(raw, 0)
                val keyframe = (raw[8].toInt() and 1) != 0
                deliverFrame(
                    Frame(
                        data = raw,
                        ptsUs = ptsUs,
                        keyframe = keyframe,
                        offset = 12,
                        length = raw.size - 12,
                    ),
                )
                received++
            }
        }
        return received
    }

    private fun readBeLong(bytes: ByteArray, offset: Int): Long =
        ((bytes[offset].toLong() and 0xFFL) shl 56) or
            ((bytes[offset + 1].toLong() and 0xFFL) shl 48) or
            ((bytes[offset + 2].toLong() and 0xFFL) shl 40) or
            ((bytes[offset + 3].toLong() and 0xFFL) shl 32) or
            ((bytes[offset + 4].toLong() and 0xFFL) shl 24) or
            ((bytes[offset + 5].toLong() and 0xFFL) shl 16) or
            ((bytes[offset + 6].toLong() and 0xFFL) shl 8) or
            (bytes[offset + 7].toLong() and 0xFFL)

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
                if (hasUdp) " + OYN2 UDP" else "",
        )
        val payload = ByteArrayOutputStream(if (hasUdp) 22 else 16).also { bytes ->
            DataOutputStream(bytes).apply {
                writeShort(1)
                writeByte(requestedCodec.wire)
                // Bit 1 requests OYN2 UDP; bit 2 says a paired session can use per-session
                // media keys (docs/design/oyn2-session-keys.md). Bit 4 is only set when
                // this client is reconnecting over a session it already had: it asks the
                // host to hand the stream straight back instead of replying IN_USE while
                // the dead session is still being torn down.
                writeByte(
                    (if (hasUdp) 2 else 0) or
                        (if (hasUdp && (pairing?.token != null || coreMediaSecret != null)) {
                            HELLO_SESSION_KEYS
                        } else {
                            0
                        }) or
                        (if (hasUdp) HELLO_DELAY_GRADIENT else 0) or
                        (if (hadSession) HELLO_TAKEOVER else 0),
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
                // A one-off visitor says who it is, right after the mask.
                if (oneOff) HelloName.trailer(visitorName)?.let { write(it) }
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
            throw IOException("bad OYN1 magic")
        }
        val length = ByteBuffer.wrap(header, 12, 4).order(ByteOrder.BIG_ENDIAN).int
        if (length < 0 || length > 16 * 1024 * 1024) {
            throw IOException("bad OYN1 length $length")
        }
        val payload = ByteArray(length)
        input.readFully(payload)
        return Packet(header[4].toInt() and 0xFF, payload, flags = header[5].toInt() and 0xFF)
    }

    /** A file packet of a transfer the computer started; answered in order. */
    private fun receiveFilePacket(packet: Packet) {
        val receiver = fileReceiver ?: return
        val step = runCatching { receiver.onPacket(packet.kind.toUByte(), packet.payload) }
            .onFailure { Log.w(TAG, "incoming file packet failed", it) }
            .getOrNull() ?: return
        for (frame in step.frames) {
            enqueue(Packet(0, EMPTY_PAYLOAD, raw = frame))
        }
        if (step.event !is PhoneReceiveEvent.Ignored) {
            _incomingFiles.tryEmit(step.event)
        }
    }

    private fun closeSocket() {
        connected = false
        _filesLimits.value = null
        _clipboardSyncOffered.value = false
        clipboardPicturesOffered = false
        clipboardSyncSent = null
        receiveFilesSent = false
        // A transfer cannot survive the connection: drop the partial file.
        if (fileReceiver?.isReceiving() == true) {
            fileReceiver?.cancel()
            _incomingFiles.tryEmit(PhoneReceiveEvent.Cancelled)
        }
        handshakeComplete = false
        outgoing.clear()
        synchronized(lock) {
            output = null
        }
        tlsSession = null
        coreMediaSecret = null
        coreMediaNonce = null
        hostIdentityKey = null
        // The reader coroutine may still be inside receive(); dropping the
        // last reference lets UniFFI's cleaner free the session after it
        // returns, instead of destroying it under the reader.
        val runningTrust = trustJob
        trustJob = null
        runningTrust?.cancel()
        val runningUdp = udpJob
        udpJob = null
        runningUdp?.cancel()
        runCatching { udpSocket?.close() }
        udpSocket = null
        // Cancellation can happen before the worker enters its finally
        // block. The receiver serializes close with in-flight JNI calls.
        val receiver = udpReceiver
        udpReceiver = null
        receiver?.close()
        val current = socket
        socket = null
        runCatching { current?.close() }
    }

    private fun u16(bytes: ByteArray, offset: Int): Int =
        ((bytes[offset].toInt() and 0xFF) shl 8) or (bytes[offset + 1].toInt() and 0xFF)

    companion object {
        /** The generated bindings perform their library and ABI checks on first use. */
        internal fun prepareRuntime() {
            uniffi.oyna_viewer_ffi.uniffiEnsureInitialized()
            Oyn2Receiver.available
        }

        private const val TAG = "Oyna"
        /** TLS alerts a host sends to a device it does not trust yet. */
        private val REFUSED_ALERTS = listOf("AccessDenied", "BadCertificate", "CertificateUnknown", "UnknownCA")
        private val MAGIC = byteArrayOf('O'.code.toByte(), 'Y'.code.toByte(), 'N'.code.toByte(), '1'.code.toByte())
        private const val HEADER_SIZE = 16
        private const val TYPE_HELLO = 1
        private const val TYPE_ACK = 2
        private const val TYPE_VIDEO = 3
        private const val TYPE_MOUSE = 4
        private const val TYPE_KEY = 5
        private const val TYPE_CONTROL = 6
        private const val TYPE_PING = 7
        private const val TYPE_PONG = 8
        private const val TYPE_NACK = 9
        private const val UPLINK_FLAGS_OFFSET = 24
        private const val UPLINK_NACK = 0x01
        private const val SESSION_KEYS = 0x02
        private const val SESSION_NONCE_LEN = 16

        /** Hello flags bit 2: this client can use per-session media keys. */
        private const val HELLO_SESSION_KEYS = 0x04

        /**
         * Hello flags bit 4 (Phase 2 D9 / SC3): reclaim a session the host still
         * lists as active. Sent only on reconnects, so a viewer that just lost
         * its radio is served by the next handshake instead of being rejected
         * with ACK_STATUS_IN_USE while the host tears the stale session down.
         */
        private const val HELLO_TAKEOVER = 0x10
        /** Hello flags bit 5 (Phase 2 D7): delay-gradient congestion control supported. */
        private const val HELLO_DELAY_GRADIENT = 0x20
        private const val TYPE_FEEDBACK = 10
        private const val TYPE_CAPABILITIES = 12
        private const val TYPE_AUDIO = 13
        private const val TYPE_CLIPBOARD = 14
        private const val TYPE_CLIPBOARD_PICTURE = 55
        private const val TYPE_FILE_OFFER = 20
        private const val TYPE_FILE_DATA = 22
        private const val TYPE_FILE_REPLY = 21
        private const val TYPE_FILE_CREDIT = 23
        private const val TYPE_FILE_CANCEL = 24
        private const val TYPE_FILE_DONE = 25
        private const val TYPE_NOTICE = 15
        private const val TYPE_TRUST = 17
        private const val TYPE_APPROVAL_REQUEST = 18
        private const val TYPE_APPROVAL = 19
        private const val TYPE_PAD_ATTACH = 38
        private const val TYPE_PAD_DETACH = 39
        private const val TYPE_PAD_ASSIGN = 40
        private const val TYPE_RUMBLE = 41
        private const val CONTROL_REQUEST_KEYFRAME = 1
        private const val CONTROL_SET_BITRATE = 2
        private const val CONTROL_FRAME_RATE = 3
        private const val CONTROL_CAPABILITIES = 20
        private const val CONTROL_AUDIO = 21
        private const val CONTROL_SELECT_DISPLAY = 22
        private const val CONTROL_CLIPBOARD_READ = 23
        private const val CONTROL_SPEAKER_MUTE = 26
        private const val CONTROL_SET_MODE = 28
        /** On (1) or off (0): the host pushes every copy (paired devices only). */
        private const val CONTROL_CLIPBOARD_SYNC = 31
        /** This phone can save files the computer sends. */
        private const val CONTROL_RECEIVE_FILES = 32
        /** OYN1 header flag on a type 14 the host pushed for sync. */
        private const val CLIPBOARD_FLAG_SYNC = 0x01

        /** In the value of controls 23 and 31: this phone takes pictures too. */
        private const val CLIPBOARD_TAKES_PICTURES = 0x02
        private const val CLIPBOARD_LIMIT = 65_536
        private const val MAX_DATAGRAM_SIZE = 2_048
        private const val ACTION_MOVE = 0
        private const val ACTION_RELATIVE = 4
        private const val MAX_OUTBOUND_PACKETS = 256
        private val EMPTY_PAYLOAD = ByteArray(0)
        private const val FEEDBACK_SIZE = 28
        private const val UDP_SILENCE_TIMEOUT_NS = 3_000_000_000L
        /** Startup probe: a path that never delivered a datagram is blocked. */
        private const val UDP_STARTUP_SILENCE_TIMEOUT_NS = 1_000_000_000L
        private const val MAX_UDP_STARTUP_RECOVERIES = 2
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
    }
}

/** A one-off access request waiting on the person. */
class ApprovalAsk(val requester: String, val host: String, internal val request: ByteArray)
