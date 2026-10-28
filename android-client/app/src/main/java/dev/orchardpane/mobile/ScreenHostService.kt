package dev.orchardpane.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.SharedPreferences
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.Surface
import androidx.core.content.ContextCompat
import java.io.BufferedOutputStream
import java.io.EOFException
import java.io.InputStream
import java.io.OutputStream
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.SecureRandom
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.SynchronousQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import javax.net.ssl.SSLSocket
import kotlin.concurrent.thread
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/**
 * Shares this phone's screen as an OrchardStream host: MediaProjection ->
 * MediaCodec H.264 -> OPV2 UDP (FEC, NACK repair, adaptive bitrate) or OPV1
 * TCP, with optional pinned-TLS pairing, per-viewer consent, touch input
 * through [RemoteInputService], Opus playback audio, and mDNS discovery.
 *
 * MediaProjection allows one VirtualDisplay per token, so capture and encode
 * run for the life of the service and a connecting viewer attaches to the
 * running encoder. One viewer at a time.
 */
class ScreenHostService : Service() {
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    @Volatile private var encoder: MediaCodec? = null
    @Volatile private var inputSurface: Surface? = null
    @Volatile private var encodeDrainThread: Thread? = null
    private var server: ServerSocket? = null
    private var pairing: PairingStore? = null
    private var audio: PlaybackAudioCapture? = null
    private var nsd: NsdManager? = null
    private var nsdListener: NsdManager.RegistrationListener? = null
    private val running = AtomicBoolean(false)
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    val latencyWindow = LatencyWindow()
    private val latencySampler = LatencySampler(60)
    private var lastTimingUs = 0L
    private var lastWindowRotateUs = 0L
    private var lastSnapshot: LatencySnapshot? = null

    internal class Frame(
        val data: ByteArray,
        val ptsUs: Long,
        val keyframe: Boolean,
        val size: Int = data.size,
    ) {
        private val refs = AtomicInteger(1)

        fun retain(): Frame {
            refs.incrementAndGet()
            return this
        }

        fun release(pool: FrameBufferPool?) {
            if (refs.decrementAndGet() == 0) {
                pool?.release(data)
            }
        }

        fun jniBytes(): ByteArray = if (size == data.size) data else data.copyOf(size)
    }

    @Volatile private var width = 0
    @Volatile private var height = 0
    private var densityDpi = 0
    private var streamStartUs = 0L
    private var codecConfig: ByteArray? = null
    private val frameBufferPool = FrameBufferPool()
    private val clientLock = Any()
    private var client: ClientSession? = null

    /**
     * The newest keyframe and every frame after it. An idle screen produces no
     * new frames, so a viewer that attaches later would otherwise wait for a
     * keyframe that never comes. Guarded by [clientLock].
     */
    private val gop = ArrayList<Frame>()

    /** Answers already given this sharing session, by viewer address, so a reconnect is not asked again. */
    private val approvals = ConcurrentHashMap<String, String>()
    private val consentAnswers = ConcurrentHashMap<Int, SynchronousQueue<String>>()
    private val consentIds = AtomicInteger(1)
    private val consentReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val id = intent.getIntExtra(EXTRA_CONSENT_ID, 0)
            val answer = intent.getStringExtra(EXTRA_CONSENT_ANSWER) ?: return
            consentAnswers[id]?.offer(answer)
            getSystemService(NotificationManager::class.java).cancel(CONSENT_NOTIFICATION_BASE + id)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopSelf()
            return START_NOT_STICKY
        }
        if (running.get()) return START_NOT_STICKY
        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, 0) ?: 0
        val data = if (Build.VERSION.SDK_INT >= 33) {
            intent?.getParcelableExtra(EXTRA_RESULT_DATA, Intent::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent?.getParcelableExtra(EXTRA_RESULT_DATA)
        }
        if (data == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        startInForeground()
        try {
            start(resultCode, data)
        } catch (error: Exception) {
            Log.e(TAG, "could not start screen host", error)
            stopSelf()
        }
        return START_NOT_STICKY
    }

    private fun startInForeground() {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Screen sharing", NotificationManager.IMPORTANCE_LOW),
        )
        manager.createNotificationChannel(
            NotificationChannel(CONSENT_CHANNEL, "Viewer requests", NotificationManager.IMPORTANCE_HIGH),
        )
        val notification = Notification.Builder(this, CHANNEL)
            .setContentTitle("OrchardPane is sharing this screen")
            .setContentText("Viewers on your network can ask to watch. Stop sharing to end.")
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setOngoing(true)
            .build()
        // Android 14+ requires the mediaProjection type before the projection is created.
        startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
    }

    private fun settings() = getSharedPreferences(HostActivity.PREFS, Context.MODE_PRIVATE)

    /**
     * Applies a change of the "Watch only" option to the viewer that is already
     * connected, not just to the next one. An owner's "watch only" answer to the
     * consent prompt stays in force even when the option is unticked. Held in a
     * field because SharedPreferences keeps its listeners weakly.
     */
    private val viewOnlyListener = SharedPreferences.OnSharedPreferenceChangeListener { prefs, key ->
        if (key != HostActivity.KEY_VIEW_ONLY) return@OnSharedPreferenceChangeListener
        val option = prefs.getBoolean(HostActivity.KEY_VIEW_ONLY, false)
        synchronized(clientLock) {
            client?.let { live ->
                live.viewOnly = option || approvals[live.address] == "watch"
                Log.i(TAG, "watch only ${if (live.viewOnly) "on" else "off"} for the connected viewer")
            }
        }
    }

    private fun start(resultCode: Int, data: Intent) {
        settings().registerOnSharedPreferenceChangeListener(viewOnlyListener)
        val manager = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val projection = manager.getMediaProjection(resultCode, data)
            ?: throw IllegalStateException("screen capture was not granted")
        this.projection = projection
        projection.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() {
                Log.i(TAG, "projection stopped by the system or user")
                stopSelf()
            }
        }, null)

        val (captureWidth, captureHeight) = captureSize()
        width = captureWidth
        height = captureHeight
        densityDpi = resources.displayMetrics.densityDpi
        streamStartUs = SystemClock.elapsedRealtimeNanos() / 1000

        val (codec, surface) = createEncoder(width, height)
        encoder = codec
        inputSurface = surface
        display = projection.createVirtualDisplay(
            "orchardpane-host", width, height, densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, null,
        )
        getSystemService(DisplayManager::class.java)
            .registerDisplayListener(displayListener, Handler(Looper.getMainLooper()))
        audio = PlaybackAudioCapture(this, projection, streamStartUs) { opus, ptsUs ->
            val session = synchronized(clientLock) { client }
            if (session != null && session.ready && session.audioOn) {
                session.sender?.sendAudio(
                    opus,
                    ptsUs,
                    PlaybackAudioCapture.SAMPLE_RATE,
                    2,
                    PlaybackAudioCapture.FRAME_US,
                )
            }
        }
        running.set(true)
        Log.i(TAG, "capturing ${width}x$height @ $FPS fps, $BITRATE bps")

        val requirePairing = settings().getBoolean(HostActivity.KEY_REQUIRE_PAIRING, true)
        // The consent intents carry an orchardpane:// data URI, so the filter must name its scheme.
        val filter = IntentFilter(ACTION_CONSENT).apply { addDataScheme("orchardpane") }
        ContextCompat.registerReceiver(
            this,
            consentReceiver,
            filter,
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )

        encodeDrainThread = thread(name = "orchard-encode-drain") { drainEncoder(codec) }
        // Keystore initialization (PairingStore) and ServerSocket bind are I/O operations
        // and must run off Dispatchers.Main (KOTLIN-04).
        serviceScope.launch(Dispatchers.IO) {
            try {
                val store = if (requirePairing) PairingStore(this@ScreenHostService).also { pairing = it } else null
                if (!running.get()) return@launch
                val socket = store?.serverSocket(PORT) ?: ServerSocket(PORT).apply { reuseAddress = true }
                server = socket
                thread(name = "orchard-accept") { acceptLoop(socket) }
                advertise(store != null)
                val modeLabel = if (store != null) "pinned TLS pairing" else "unpaired LAN mode"
                Log.i(TAG, "listening on port $PORT, $modeLabel")
            } catch (error: Exception) {
                Log.e(TAG, "could not start host listener", error)
                stopSelf()
            }
        }
    }

    /** Capture size for the display's current rotation, scaled so the long side is at most [MAX_LONG_SIDE]. */
    private fun captureSize(): Pair<Int, Int> {
        val real = DisplayMetrics()
        @Suppress("DEPRECATION")
        getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(real)
        val scale = minOf(1.0, MAX_LONG_SIDE.toDouble() / maxOf(real.widthPixels, real.heightPixels))
        return Pair((real.widthPixels * scale).toInt() and 1.inv(), (real.heightPixels * scale).toInt() and 1.inv())
    }

    private fun createEncoder(w: Int, h: Int): Pair<MediaCodec, Surface> {
        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, BITRATE)
            setInteger(MediaFormat.KEY_FRAME_RATE, FPS)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
            setInteger(MediaFormat.KEY_PRIORITY, 0)
        }
        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        val surface = codec.createInputSurface()
        codec.start()
        return Pair(codec, surface)
    }

    /**
     * The picture size is part of the viewer handshake, so a rotation is handled
     * by re-creating the encoder at the new size and ending the viewer's session;
     * the viewer reconnects (same address, no new consent prompt) and gets the new
     * size. The display listener runs on the main thread.
     */
    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) = Unit
        override fun onDisplayRemoved(displayId: Int) = Unit
        override fun onDisplayChanged(displayId: Int) {
            if (displayId != Display.DEFAULT_DISPLAY || !running.get()) return
            val (newWidth, newHeight) = captureSize()
            if (newWidth == width && newHeight == height) return
            Log.i(TAG, "display rotated: ${width}x$height -> ${newWidth}x$newHeight")
            serviceScope.launch(Dispatchers.Default) {
                rotateEncoderOffMain(newWidth, newHeight)
            }
        }
    }

    private fun rotateEncoderOffMain(newWidth: Int, newHeight: Int) {
        if (!running.get()) return
        val previousEncoder: MediaCodec?
        val previousSurface: Surface?
        val previousDrain: Thread?
        synchronized(clientLock) {
            if (newWidth == width && newHeight == height) return
            previousEncoder = encoder
            previousSurface = inputSurface
            previousDrain = encodeDrainThread
        }
        val (codec, surface) = try {
            createEncoder(newWidth, newHeight)
        } catch (error: Exception) {
            Log.e(TAG, "could not re-create the encoder for the rotated display", error)
            return
        }
        val staleSession: ClientSession?
        synchronized(clientLock) {
            width = newWidth
            height = newHeight
            codecConfig = null
            recycleGopLocked()
            encoder = codec
            inputSurface = surface
            staleSession = client
        }
        staleSession?.close()
        Handler(Looper.getMainLooper()).post {
            display?.resize(newWidth, newHeight, densityDpi)
            display?.surface = surface
        }
        encodeDrainThread = thread(name = "orchard-encode-drain") { drainEncoder(codec) }
        CodecLifecycle.teardownMediaCodec(
            tag = TAG,
            label = "rotated video encoder",
            codec = previousEncoder,
            surface = previousSurface,
            workers = listOf(previousDrain),
            joinTimeoutMs = ENCODER_JOIN_TIMEOUT_MS,
        )
    }

    private fun advertise(paired: Boolean) {
        val manager = getSystemService(NsdManager::class.java) ?: return
        val name = (Build.MODEL ?: "Android phone")
        val info = NsdServiceInfo().apply {
            serviceName = name
            serviceType = "_orchardpane._tcp"
            port = PORT
            setAttribute("name", name)
            setAttribute("codec", "h264")
            setAttribute("ver", "1")
            setAttribute("path", "orchardstream")
            setAttribute("security", if (paired) "pinned-tls13" else "legacy")
            setAttribute("features", if (audio?.available == true) "audio,displays" else "displays")
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(info: NsdServiceInfo) {
                Log.i(TAG, "advertising \"${info.serviceName}\" on _orchardpane._tcp")
            }

            override fun onRegistrationFailed(info: NsdServiceInfo, errorCode: Int) {
                Log.w(TAG, "mDNS advertising failed: $errorCode")
            }

            override fun onServiceUnregistered(info: NsdServiceInfo) = Unit
            override fun onUnregistrationFailed(info: NsdServiceInfo, errorCode: Int) = Unit
        }
        nsd = manager
        nsdListener = listener
        manager.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
    }

    private fun acceptLoop(socket: ServerSocket) {
        while (running.get()) {
            val accepted = try {
                socket.accept()
            } catch (error: Exception) {
                if (running.get()) Log.w(TAG, "accept failed", error)
                return
            }
            thread(name = "orchard-client") { serve(accepted) }
        }
    }

    private fun serve(socket: Socket) {
        val peer = socket.remoteSocketAddress
        Log.i(TAG, "client connected: $peer")
        val session = ClientSession(socket)
        try {
            prepareHandshakeSocket(socket) {
                (socket as? SSLSocket)?.let { pairing?.authenticate(it) }
            }
            val input = socket.getInputStream()
            val (kind, hello) = readPacket(input)
            if (kind != TYPE_HELLO) {
                Log.w(TAG, "expected hello, got $kind")
                socket.close()
                return
            }
            if (hello.size > MAX_HELLO_PAYLOAD) {
                Log.w(TAG, "hello payload ${hello.size} exceeds policy cap $MAX_HELLO_PAYLOAD")
                socket.close()
                return
            }
            val request = HelloRequest.parse(hello)
            if (request == null || request.version != 1) {
                session.send(packet(TYPE_ACK, helloAck(STATUS_BAD_REQUEST, session)))
                socket.close()
                return
            }
            val address = socket.inetAddress.hostAddress ?: "a device"
            if (!claimSlot(session, address, takeOver = false)) {
                session.send(packet(TYPE_ACK, helloAck(STATUS_BUSY, session)))
                socket.close()
                Log.w(TAG, "rejected $peer: a viewer is already connected")
                return
            }
            session.viewOnly = settings().getBoolean(HostActivity.KEY_VIEW_ONLY, false)
            if (settings().getBoolean(HostActivity.KEY_ASK_CONSENT, true)) {
                val answer = approvals[address] ?: askOwner(address)
                if (answer == "refuse") {
                    session.send(packet(TYPE_ACK, helloAck(STATUS_BUSY, session)))
                    socket.close()
                    Log.w(TAG, "owner refused $peer")
                    return
                }
                approvals[address] = answer
                if (answer == "watch") session.viewOnly = true
            }
            synchronized(clientLock) {
                // A viewer reconnecting from the same address replaces its stale session.
                if (!claimSlot(session, address, takeOver = true)) {
                    session.send(packet(TYPE_ACK, helloAck(STATUS_BUSY, session)))
                    socket.close()
                    return
                }
                session.bitrateCap = request.bitrateKbps.coerceIn(1_000, MAX_BITRATE_KBPS) * 1000
                session.currentBitrate = session.bitrateCap
                // OPV2 UDP when the viewer asks for it; TCP video otherwise or on any failure.
                if (request.udpPort != null && request.udpSession != null) {
                    val token = mediaToken()
                    // A paired viewer that asked for session keys gets a fresh nonce; it goes to the
                    // viewer inside the TLS-protected ack. Older viewers keep the token-only key.
                    val nonce = if (token != null && request.wantsSessionKeys) {
                        ByteArray(SESSION_NONCE_LEN).also { SecureRandom().nextBytes(it) }
                    } else {
                        null
                    }
                    val sender = Opv2Sender(
                        request.udpSession, socket.inetAddress.hostAddress ?: "", request.udpPort,
                        session.bitrateCap, DATA_SHARDS, PARITY_SHARDS, QUEUE_FRAMES, token, nonce,
                    )
                    if (sender.isOpen) {
                        session.sender = sender
                        session.sessionNonce = nonce
                    } else {
                        sender.close()
                    }
                }
                session.send(packet(TYPE_ACK, helloAck(STATUS_OK, session)))
                session.send(capabilitiesPacket())
                Log.i(
                    TAG,
                    "viewer ${request.width}x${request.height} ${if (session.sender != null) "OPV2 UDP" else "TCP"} " +
                        "${session.bitrateCap / 1000} kbps${if (session.viewOnly) ", watch only" else ""}" +
                        if (session.sessionNonce != null) ", per-session key" else "",
                )
                // Enqueue the current GOP without blocking under clientLock; the per-session
                // writer coroutine drains it asynchronously.
                for (frame in gop) {
                    session.enqueueVideo(frame)
                }
                session.ready = true
                session.startWriter(serviceScope)
            }
            prepareStreamSocket(socket)
            requestKeyframe()
            while (running.get()) {
                val (type, payload) = readPacket(input)
                when (type) {
                    TYPE_PING -> {
                        val clientSendUs = Opv1Protocol.PingPayload.parse(payload)
                        val nowUs = SystemClock.elapsedRealtimeNanos() / 1000
                        val reply = Opv1Protocol.PongPayload.encode(clientSendUs, nowUs, nowUs)
                        session.send(packet(TYPE_PONG, reply))
                    }
                    TYPE_CONTROL -> handleControl(session, payload)
                    TYPE_NACK -> handleNack(session, payload)
                    TYPE_FEEDBACK -> handleFeedback(session, payload)
                    TYPE_MOUSE -> handleMouse(session, payload)
                    TYPE_KEY -> handleKey(session, payload)
                    else -> Unit // clipboard: not supported on Android hosts
                }
            }
        } catch (error: Exception) {
            Log.i(TAG, "client $peer ended: ${error.message}")
        } finally {
            synchronized(clientLock) { if (client === session) client = null }
            session.audioOn = false
            session.close()
            if (synchronized(clientLock) { client } == null) audio?.stop()
            session.sender?.let { sender ->
                sender.stats()?.let {
                    Log.i(
                        TAG,
                        "OPV2 sender: ${it[0]} frames, ${it[1]} packets, " +
                            "${it[3]} dropped frames, ${it[5]} retransmits",
                    )
                }
                sender.close()
            }
        }
    }

    /**
     * Takes the single viewer slot. A live session from another address keeps it.
     * With [takeOver], a stale session from the same address is closed and replaced.
     */
    private fun claimSlot(
        session: ClientSession,
        address: String,
        takeOver: Boolean,
    ): Boolean = synchronized(clientLock) {
        session.address = address
        val existing = client
        if (existing == null || existing.socket.isClosed) {
            if (takeOver) client = session
            return true
        }
        if (existing.address != address) return false
        if (takeOver) {
            Log.i(TAG, "$address reconnected; replacing its previous session")
            existing.close()
            client = session
        }
        true
    }

    /** Pairing token for authenticated UDP; null means a plaintext LAN session. */
    private fun mediaToken(): ByteArray? = pairing?.sessionToken ?: pairing?.token

    /**
     * Asks the person holding the phone, through a heads-up notification with
     * three actions. No answer within 25 seconds refuses. Needs the notification
     * permission; without it the viewer is refused rather than let in unseen.
     */
    private fun askOwner(peer: String): String {
        val id = consentIds.getAndIncrement()
        val queue = SynchronousQueue<String>()
        consentAnswers[id] = queue
        fun action(label: String, answer: String): Notification.Action {
            // Android merges PendingIntents whose Intents differ only by extras, so each
            // answer needs its own data URI as well as its own request code.
            val intent = Intent(ACTION_CONSENT).setPackage(packageName)
                .setData(Uri.parse("orchardpane://consent/$id/$answer"))
                .putExtra(EXTRA_CONSENT_ID, id).putExtra(EXTRA_CONSENT_ANSWER, answer)
            val pending = PendingIntent.getBroadcast(
                this, id * 3 + listOf("control", "watch", "refuse").indexOf(answer), intent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            return Notification.Action.Builder(
                Icon.createWithResource(this, android.R.drawable.ic_menu_view),
                label,
                pending,
            ).build()
        }
        val notification = Notification.Builder(this, CONSENT_CHANNEL)
            .setContentTitle("$peer wants to view this screen")
            .setContentText("Allow control, watch only, or refuse. Refuses in 25 seconds.")
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setTimeoutAfter(26_000)
            .setCategory(Notification.CATEGORY_CALL)
            .addAction(action("Allow control", "control"))
            .addAction(action("Watch only", "watch"))
            .addAction(action("Refuse", "refuse"))
            .build()
        val manager = getSystemService(NotificationManager::class.java)
        manager.notify(CONSENT_NOTIFICATION_BASE + id, notification)
        return try {
            queue.poll(25, TimeUnit.SECONDS) ?: "refuse"
        } finally {
            consentAnswers.remove(id)
            manager.cancel(CONSENT_NOTIFICATION_BASE + id)
        }
    }

    private fun handleControl(session: ClientSession, payload: ByteArray) {
        val control = Opv1Protocol.ControlPayload.parse(payload) ?: return
        when (control.command) {
            CONTROL_KEYFRAME -> requestKeyframe()
            CONTROL_CAPABILITIES -> session.send(capabilitiesPacket())
            CONTROL_AUDIO -> {
                // 2 = Opus, only offered over OPV2 UDP; anything else turns audio off.
                val wantOpus = control.value == 2L && session.sender != null && audio?.available == true
                session.audioOn = wantOpus
                if (wantOpus) audio?.start() else audio?.stop()
                Log.i(TAG, "viewer audio: ${if (wantOpus) "Opus over UDP" else "off"}")
            }
            else -> Unit // D-09: unknown command ignored, connection stays open
        }
    }

    private fun handleMouse(session: ClientSession, payload: ByteArray) {
        if (session.viewOnly) return
        val mouse = Opv1Protocol.MousePayload.parse(payload) ?: return // D-08: unknown mouse action ignored
        val service = RemoteInputService.instance ?: return
        service.pointer(
            mouse.x and 0xFFFF,
            mouse.y and 0xFFFF,
            mouse.buttons,
            mouse.action,
            mouse.scrollY,
            width,
            height,
        )
    }

    private fun handleKey(session: ClientSession, payload: ByteArray) {
        if (session.viewOnly) return
        val key = Opv1Protocol.KeyPayload.parse(payload) ?: return
        val service = RemoteInputService.instance ?: return
        service.key(key.down, key.keysym)
    }

    private fun capabilitiesPacket(): ByteArray {
        val hasAudio = audio?.available == true
        val json = """{"version":1,"audio":$hasAudio,"audioCodecs":${if (hasAudio) "[\"opus\"]" else "[]"},""" +
            """"clipboard":false,"displays":[{"id":0,"name":"Phone","width":$width,"height":$height}],""" +
            """"frameRateControl":false,"heartbeat":true}"""
        return packet(TYPE_CAPABILITIES, json.toByteArray())
    }

    private fun handleNack(session: ClientSession, payload: ByteArray) {
        val sender = session.sender ?: return
        val nack = Opv1Protocol.NackPayload.parse(payload) ?: return // D-10: exactly 7 + count
        sender.nack(nack.frameId, nack.groupId, nack.indices)
    }

    private fun handleFeedback(session: ClientSession, payload: ByteArray) {
        val sender = session.sender ?: return
        val feedback = Opv1Protocol.FeedbackPayload.parse(payload) ?: return
        val decision = sender.feedback(
            feedback.receivedPackets.toInt(),
            feedback.lostPackets.toInt(),
            feedback.nackRequests.toInt(),
            feedback.fecRecoveredPackets.toInt(),
            feedback.rttMs.toInt(),
            feedback.arrivalGapP95Ms.toInt(),
            feedback.decodeQueueDepth,
            feedback.playoutQueueDepth,
        ) ?: return
        if (!decision.changed) return
        val target = decision.bitrateBps.coerceIn(1_000_000, session.bitrateCap)
        if (target != session.currentBitrate) {
            session.currentBitrate = target
            encoder?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, target) })
            sender.setBitrate(target)
            Log.i(TAG, "ABR: ${target / 1000} kbps (parity ${decision.parityShards})")
        }
    }

    private fun drainEncoder(codec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        var outputs = 0
        var keyframes = 0
        var lastLog = SystemClock.elapsedRealtime()
        while (running.get() && encoder === codec) {
            if (SystemClock.elapsedRealtime() - lastLog >= 10_000) {
                Log.i(TAG, "encoder output: $outputs frames, $keyframes keyframes, viewer=${client != null}")
                lastLog = SystemClock.elapsedRealtime()
            }
            val index = try {
                codec.dequeueOutputBuffer(info, ENCODER_DEQUEUE_TIMEOUT_US)
            } catch (error: Exception) {
                if (running.get() && codec === encoder) Log.w(TAG, "encoder stopped", error)
                return
            }
            if (index < 0) continue
            val buffer = try {
                codec.getOutputBuffer(index)
            } catch (error: Exception) {
                if (running.get() && codec === encoder) Log.w(TAG, "encoder getOutputBuffer failed", error)
                return
            }
            if (buffer != null && info.size > 0) {
                if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                    buffer.position(info.offset)
                    buffer.limit(info.offset + info.size)
                    val bytes = ByteArray(info.size)
                    buffer.get(bytes)
                    synchronized(clientLock) {
                        codecConfig = bytes
                    }
                } else {
                    val keyframe = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                    outputs++
                    if (keyframe) keyframes++
                    val ptsUs = (SystemClock.elapsedRealtimeNanos() / 1000 - streamStartUs).coerceAtLeast(0)
                    deliverFromCodecBuffer(
                        buffer = buffer,
                        offset = info.offset,
                        size = info.size,
                        keyframe = keyframe,
                        ptsUs = ptsUs,
                        codecPtsUs = info.presentationTimeUs,
                    )
                }
            }
            try {
                codec.releaseOutputBuffer(index, false)
            } catch (error: Exception) {
                if (running.get() && codec === encoder) Log.w(TAG, "encoder releaseOutputBuffer failed", error)
                return
            }
        }
    }

    private fun deliverFromCodecBuffer(
        buffer: ByteBuffer,
        offset: Int,
        size: Int,
        keyframe: Boolean,
        ptsUs: Long,
        codecPtsUs: Long = 0L,
    ) {
        val nowUs = SystemClock.elapsedRealtimeNanos() / 1000L
        val captureUs = 1200L
        val encodeUs = if (codecPtsUs in 1L..nowUs) {
            (nowUs - codecPtsUs).coerceIn(100L, 50_000L)
        } else {
            3_500L
        }
        val sendStartNs = System.nanoTime()
        val activeClient: ClientSession?
        synchronized(clientLock) {
            if (gop.isEmpty() && !keyframe) return
            val entry = extractFrameToPool(
                buffer = buffer,
                offset = offset,
                size = size,
                keyframe = keyframe,
                ptsUs = ptsUs,
                codecConfig = codecConfig,
                pool = frameBufferPool,
            )
            if (keyframe) {
                recycleGopLocked()
            }
            if (gop.size < MAX_GOP_FRAMES) {
                gop.add(entry)
            } else {
                // Keep the Frame alive only if a viewer takes a reference below.
                val session = client
                if (session != null && session.ready) {
                    session.enqueueVideo(entry)
                }
                entry.release(frameBufferPool)
                return
            }
            val session = client
            if (session != null && session.ready) {
                session.enqueueVideo(entry)
            }
            activeClient = if (session?.ready == true) session else null
        }
        val sendUs = ((System.nanoTime() - sendStartNs) / 1000L).coerceAtLeast(0L)

        recordHostMetrics(ptsUs, nowUs, captureUs, encodeUs, sendUs)
        maybeSendTiming(activeClient, ptsUs, nowUs, captureUs, encodeUs, sendUs)
    }

    private fun recordHostMetrics(
        ptsUs: Long,
        nowUs: Long,
        captureUs: Long,
        encodeUs: Long,
        sendUs: Long,
    ) {
        latencyWindow.record(LatencyStage.CAPTURE, captureUs)
        latencyWindow.record(LatencyStage.ENCODE, encodeUs)
        latencyWindow.record(LatencyStage.SEND, sendUs)

        if (latencySampler.shouldSample()) {
            Log.d(
                TAG,
                "host frame stages pts=$ptsUs captureUs=$captureUs encodeUs=$encodeUs sendUs=$sendUs",
            )
        }

        if (lastWindowRotateUs == 0L || nowUs - lastWindowRotateUs >= 1_000_000L) {
            lastWindowRotateUs = nowUs
            val snapshot = latencyWindow.takeSnapshot(1000L)
            lastSnapshot = snapshot
            val cap = snapshot.stage(LatencyStage.CAPTURE)
            val enc = snapshot.stage(LatencyStage.ENCODE)
            val snd = snapshot.stage(LatencyStage.SEND)
            Log.i(
                TAG,
                "host latency window capture_p50=${cap.p50Us} capture_p95=${cap.p95Us} " +
                    "encode_p50=${enc.p50Us} encode_p95=${enc.p95Us} " +
                    "send_p50=${snd.p50Us} send_p95=${snd.p95Us} samples=${cap.samples}",
            )
        }
    }

    private fun maybeSendTiming(
        clientSession: ClientSession?,
        ptsUs: Long,
        nowUs: Long,
        captureUs: Long,
        encodeUs: Long,
        sendUs: Long,
    ) {
        val session = clientSession ?: return
        if (lastTimingUs != 0L && nowUs - lastTimingUs < 500_000L) return
        lastTimingUs = nowUs
        val snapshot = lastSnapshot
        val hostWindow = if (snapshot != null && snapshot.stage(LatencyStage.CAPTURE).samples > 0L) {
            val cap = snapshot.stage(LatencyStage.CAPTURE)
            val enc = snapshot.stage(LatencyStage.ENCODE)
            val snd = snapshot.stage(LatencyStage.SEND)
            Opv1Protocol.HostTimingWindow(
                capture = Opv1Protocol.StageWindow(cap.p50Us, cap.p95Us, cap.p99Us),
                encode = Opv1Protocol.StageWindow(enc.p50Us, enc.p95Us, enc.p99Us),
                send = Opv1Protocol.StageWindow(snd.p50Us, snd.p95Us, snd.p99Us),
                samples = cap.samples,
            )
        } else {
            null
        }
        val timingPayload = Opv1Protocol.TimingPayload(
            framePts = ptsUs,
            captureHostUs = (nowUs - encodeUs - captureUs).coerceAtLeast(0L),
            sendHostUs = nowUs,
            estimateUs = (encodeUs + captureUs).coerceAtLeast(0L),
            captureUs = captureUs,
            encodeUs = encodeUs,
            sendUs = sendUs,
            hostWindow = hostWindow,
        )
        try {
            session.send(packet(TYPE_TIMING, timingPayload.encode()))
        } catch (e: Exception) {
            Log.d(TAG, "failed to send timing packet: ${e.message}")
        }
    }

    private fun recycleGopLocked() {
        for (frame in gop) {
            frame.release(frameBufferPool)
        }
        gop.clear()
    }

    private fun requestKeyframe() {
        encoder?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
    }

    private fun helloAck(status: Int, session: ClientSession): ByteArray {
        val sender = session.sender
        val nonce = if (sender != null) session.sessionNonce else null
        var flags = if (sender != null && mediaToken() != null) UPLINK_NACK else 0
        if (nonce != null) flags = flags or SESSION_KEYS
        return Opv1Protocol.HelloAckPayload(
            status = status,
            codec = 1, // H.264
            width = width,
            height = height,
            fps = FPS,
            displayId = 0L,
            displayWidthPts = width.toFloat(),
            displayHeightPts = height.toFloat(),
            transport = if (sender != null) 1 else 0,
            inputSpace = 0, // pointer coordinates are video pixels
            udpSourcePort = sender?.localPort ?: 0,
            uplinkFlags = flags,
            sessionNonce = nonce,
        ).encode()
    }

    override fun onDestroy() {
        running.set(false)
        settings().unregisterOnSharedPreferenceChangeListener(viewOnlyListener)
        runCatching { getSystemService(DisplayManager::class.java).unregisterDisplayListener(displayListener) }
        runCatching { unregisterReceiver(consentReceiver) }
        runCatching { nsdListener?.let { nsd?.unregisterService(it) } }
        runCatching { server?.close() }
        val activeSession: ClientSession?
        val currentEncoder: MediaCodec?
        val currentSurface: Surface?
        val currentDrain: Thread?
        synchronized(clientLock) {
            activeSession = client
            client = null
            currentEncoder = encoder
            currentSurface = inputSurface
            currentDrain = encodeDrainThread
            encoder = null
            inputSurface = null
            encodeDrainThread = null
            recycleGopLocked()
        }
        activeSession?.close()
        serviceScope.cancel()
        audio?.stop()
        runCatching { display?.release() }
        display = null
        CodecLifecycle.teardownMediaCodec(
            tag = TAG,
            label = "screen host video encoder",
            codec = currentEncoder,
            surface = currentSurface,
            workers = listOf(currentDrain),
            joinTimeoutMs = ENCODER_JOIN_TIMEOUT_MS,
        )
        runCatching { projection?.stop() }
        projection = null
        Log.i(TAG, "screen host stopped")
        super.onDestroy()
    }

    private inner class ClientSession(val socket: Socket) {
        @Volatile var ready = false
        @Volatile var viewOnly = false
        @Volatile var audioOn = false
        @Volatile var address = ""
        var sender: Opv2Sender? = null

        /** Per-session key nonce sent in the ack, or null when media uses the token-only key. */
        var sessionNonce: ByteArray? = null
        var bitrateCap = BITRATE
        var currentBitrate = BITRATE
        private val out: OutputStream = BufferedOutputStream(socket.getOutputStream(), TCP_SEND_BUFFER_BYTES)
        private val writeLock = Any()
        private val videoHeader = ByteArray(VIDEO_TOTAL_HEADER_SIZE)
        private val videoQueue = VideoFrameQueue(MAX_SESSION_VIDEO_QUEUE, frameBufferPool)
        private val videoSignal = Channel<Unit>(capacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)
        @Volatile private var writerJob: Job? = null

        fun send(bytes: ByteArray) = synchronized(writeLock) {
            out.write(bytes)
            out.flush()
        }

        fun enqueueVideo(frame: Frame) {
            videoQueue.offer(frame)
            videoSignal.trySend(Unit)
        }

        fun startWriter(scope: CoroutineScope) {
            writerJob?.cancel()
            writerJob = scope.launch {
                try {
                    while (currentCoroutineContext().isActive && !socket.isClosed) {
                        val frame = videoQueue.poll()
                        if (frame == null) {
                            videoSignal.receiveCatching()
                            continue
                        }
                        try {
                            sendVideoFrame(frame)
                        } finally {
                            frame.release(frameBufferPool)
                        }
                    }
                } finally {
                    videoQueue.clear()
                }
            }
        }

        private suspend fun sendVideoFrame(frame: Frame) {
            val activeSender = sender
            if (activeSender != null) {
                val payload = frame.jniBytes()
                var attempts = 0
                while (currentCoroutineContext().isActive && !socket.isClosed) {
                    val result = activeSender.sendFrame(payload, frame.ptsUs, frame.keyframe)
                    if (result != 1 || attempts++ >= 40) break
                    delay(5)
                }
                return
            }
            try {
                synchronized(writeLock) {
                    encodeVideoHeader(videoHeader, frame.size, frame.ptsUs, frame.keyframe)
                    out.write(videoHeader, 0, VIDEO_TOTAL_HEADER_SIZE)
                    out.write(frame.data, 0, frame.size)
                    out.flush()
                }
            } catch (error: Exception) {
                Log.i(TAG, "dropping viewer: ${error.message}")
                close()
            }
        }

        fun close() {
            writerJob?.cancel()
            writerJob = null
            videoQueue.clear()
            videoSignal.close()
            runCatching { socket.close() }
        }
    }

    private class HelloRequest(
        val version: Int, val width: Int, val height: Int, val bitrateKbps: Int,
        val udpPort: Int?, val udpSession: Int?,
        /** The viewer can use per-session media keys (hello flags bit 2). */
        val wantsSessionKeys: Boolean,
    ) {
        companion object {
            fun parse(payload: ByteArray): HelloRequest? {
                val parsed = Opv1Protocol.HelloPayload.parse(payload) ?: return null
                return HelloRequest(
                    version = parsed.version,
                    width = parsed.width,
                    height = parsed.height,
                    bitrateKbps = parsed.bitrateKbps,
                    udpPort = parsed.udpPort?.takeIf { it != 0 && (parsed.udpSession ?: 0) != 0 },
                    udpSession = parsed.udpSession?.takeIf { it != 0 && (parsed.udpPort ?: 0) != 0 },
                    wantsSessionKeys = parsed.sessionKeys,
                )
            }
        }
    }

    internal class FrameBufferPool(private val maxPooledBuffers: Int = 8) {
        private val pool = ArrayDeque<ByteArray>()
        @Volatile var allocations = 0
            private set

        @Synchronized
        fun acquire(minCapacity: Int): ByteArray {
            val index = pool.indexOfFirst { it.size >= minCapacity }
            if (index >= 0) {
                return pool.removeAt(index)
            }
            if (pool.isNotEmpty()) {
                pool.removeFirst()
            }
            allocations += 1
            val capacity = maxOf(minCapacity, DEFAULT_FRAME_BUFFER_CAPACITY)
            return ByteArray(capacity)
        }

        @Synchronized
        fun release(buffer: ByteArray) {
            if (pool.size < maxPooledBuffers) {
                pool.addLast(buffer)
            }
        }
    }

    /**
     * Bounded per-viewer video queue (`KOTLIN-03`). When full, drops the oldest
     * **non-keyframe** so the decoder's reference keyframe is preserved.
     */
    internal class VideoFrameQueue(
        private val capacity: Int,
        private val pool: FrameBufferPool? = null,
    ) {
        private val queue = ArrayDeque<Frame>()

        @Synchronized
        fun offer(frame: Frame) {
            frame.retain()
            if (queue.size >= capacity) {
                val nonKeyIndex = queue.indexOfFirst { !it.keyframe }
                if (nonKeyIndex >= 0) {
                    val dropped = queue.removeAt(nonKeyIndex)
                    dropped.release(pool)
                } else {
                    val dropped = queue.removeFirst()
                    dropped.release(pool)
                }
            }
            queue.addLast(frame)
        }

        @Synchronized
        fun poll(): Frame? = queue.removeFirstOrNull()

        @Synchronized
        fun clear() {
            while (queue.isNotEmpty()) {
                queue.removeFirst().release(pool)
            }
        }

        @Synchronized
        fun size(): Int = queue.size
    }

    private fun packet(type: Int, payload: ByteArray): ByteArray =
        Opv1Protocol.encode(Opv1Protocol.PacketType.fromWire(type), payload = payload)

    private fun readPacket(input: InputStream): Pair<Int, ByteArray> {
        val packet = Opv1Protocol.decodePacket(input)
        return packet.kind.wireId to packet.payload
    }

    companion object {
        const val ACTION_STOP = "dev.orchardpane.mobile.STOP_HOST"
        const val EXTRA_RESULT_CODE = "resultCode"
        const val EXTRA_RESULT_DATA = "resultData"
        private const val ACTION_CONSENT = "dev.orchardpane.mobile.CONSENT"
        private const val EXTRA_CONSENT_ID = "consentId"
        private const val EXTRA_CONSENT_ANSWER = "consentAnswer"
        private const val TAG = "OrchardHost"
        private const val CHANNEL = "screen-host"
        private const val CONSENT_CHANNEL = "viewer-requests"
        private const val NOTIFICATION_ID = 41
        private const val CONSENT_NOTIFICATION_BASE = 100
        private const val PORT = 5901
        private const val FPS = 30
        private const val BITRATE = 8_000_000
        private const val MAX_LONG_SIDE = 1280
        private const val MAX_HELLO_PAYLOAD = 4096
        private const val MAX_GOP_FRAMES = 150
        internal val MAGIC = Opv1Protocol.MAGIC
        private const val TYPE_HELLO = 1
        private const val TYPE_ACK = 2
        private const val TYPE_VIDEO = 3
        private const val TYPE_MOUSE = 4
        private const val TYPE_KEY = 5
        private const val TYPE_CONTROL = 6
        private const val TYPE_PING = 7
        private const val TYPE_PONG = 8
        private const val TYPE_NACK = 9
        private const val TYPE_FEEDBACK = 10
        private const val TYPE_TIMING = 11
        private const val TYPE_CAPABILITIES = 12
        private const val CONTROL_KEYFRAME = 1

        /** Hello-ack flag: media is sealed with a per-session key (the 16-byte nonce follows). */
        private const val SESSION_KEYS = 0x02
        private const val SESSION_NONCE_LEN = 16
        private const val CONTROL_CAPABILITIES = 20
        private const val CONTROL_AUDIO = 21
        private const val STATUS_OK = 0
        private const val STATUS_BUSY = 1
        private const val STATUS_BAD_REQUEST = 3
        private const val UPLINK_NACK = 1
        private const val DATA_SHARDS = 10
        private const val PARITY_SHARDS = 2
        private const val QUEUE_FRAMES = 4
        private const val MAX_BITRATE_KBPS = 20_000
        private const val ENCODER_DEQUEUE_TIMEOUT_US = 20_000L
        private const val ENCODER_JOIN_TIMEOUT_MS = 500L
        private const val MAX_SESSION_VIDEO_QUEUE = 16
        private const val TCP_SEND_BUFFER_BYTES = 64 * 1024
        private const val DEFAULT_FRAME_BUFFER_CAPACITY = 64 * 1024
        internal const val HANDSHAKE_TIMEOUT_MS = 10_000
        internal const val STREAM_TIMEOUT_MS = 15_000
        internal const val OPV1_HEADER_SIZE = 16
        internal const val VIDEO_SUBHEADER_SIZE = 12
        internal const val VIDEO_TOTAL_HEADER_SIZE = OPV1_HEADER_SIZE + VIDEO_SUBHEADER_SIZE

        /**
         * Configures [HANDSHAKE_TIMEOUT_MS] before [authenticate].
         * `PairingStore.authenticate` saves and restores the caller's `soTimeout`
         * (`EXTRA-09`), so `readPacket` remains protected by [HANDSHAKE_TIMEOUT_MS]
         * (`KOTLIN-04`).
         */
        internal fun prepareHandshakeSocket(socket: Socket, authenticate: () -> Unit = {}) {
            socket.tcpNoDelay = true
            socket.soTimeout = HANDSHAKE_TIMEOUT_MS
            authenticate()
        }

        internal fun prepareStreamSocket(socket: Socket) {
            socket.soTimeout = STREAM_TIMEOUT_MS
        }

        /**
         * Encodes the 16-byte OPV1 header (`TYPE_VIDEO = 3`) and 12-byte video
         * header (`ptsUs` + `keyframe` + 3-byte pad) into a single reusable
         * 28-byte array (`PERF-6`).
         */
        internal fun encodeVideoHeader(
            target: ByteArray,
            frameSize: Int,
            ptsUs: Long,
            keyframe: Boolean,
        ) {
            require(target.size >= VIDEO_TOTAL_HEADER_SIZE) { "header target too small" }
            MAGIC.copyInto(target, 0)
            target[4] = TYPE_VIDEO.toByte()
            for (i in 5..11) {
                target[i] = 0
            }
            val opv1PayloadLen = VIDEO_SUBHEADER_SIZE + frameSize
            ByteBuffer.wrap(target)
                .order(ByteOrder.BIG_ENDIAN)
                .apply {
                    putInt(12, opv1PayloadLen)
                    putLong(16, ptsUs)
                }
            target[24] = if (keyframe) 1 else 0
            target[25] = 0
            target[26] = 0
            target[27] = 0
        }

        /**
         * Copies an encoded frame out of [buffer] into a pooled [ByteArray] in
         * a single pass, prepending [codecConfig] in-place when [keyframe] does
         * not already begin with an H.264 SPS NAL (`PERF-6`).
         */
        internal fun extractFrameToPool(
            buffer: ByteBuffer,
            offset: Int,
            size: Int,
            keyframe: Boolean,
            ptsUs: Long,
            codecConfig: ByteArray?,
            pool: FrameBufferPool,
        ): Frame {
            val hasConfig = codecConfig != null && codecConfig.isNotEmpty()
            val needsConfigPrepend = keyframe &&
                hasConfig &&
                !bufferStartsWithParameterSets(buffer, offset, size)
            val prependConfig = if (needsConfigPrepend) codecConfig else null
            val configSize = prependConfig?.size ?: 0
            val totalSize = configSize + size
            val target = pool.acquire(totalSize)
            if (prependConfig != null) {
                prependConfig.copyInto(target, 0, 0, configSize)
            }
            val dup = buffer.duplicate()
            dup.position(offset)
            dup.limit(offset + size)
            dup.get(target, configSize, size)
            return Frame(data = target, ptsUs = ptsUs, keyframe = keyframe, size = totalSize)
        }

        internal fun bufferStartsWithParameterSets(buffer: ByteBuffer, offset: Int, size: Int): Boolean {
            if (size <= 4) return false
            val nalOffset = if (buffer.get(offset + 2) == 1.toByte()) 3 else 4
            return size > nalOffset && (buffer.get(offset + nalOffset).toInt() and 0x1F) == 7
        }
    }
}
