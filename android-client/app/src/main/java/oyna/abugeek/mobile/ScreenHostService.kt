package oyna.abugeek.mobile

import android.app.AlertDialog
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
import java.io.EOFException
import java.io.InputStream
import java.io.OutputStream
import java.net.ServerSocket
import java.net.Socket
import java.security.SecureRandom
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.SynchronousQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import javax.net.ssl.SSLSocket
import kotlin.concurrent.thread
import uniffi.orchardpane_core_ffi.Core
import uniffi.orchardpane_core_ffi.TlsSession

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
    private var server: ServerSocket? = null
    private var deviceCore: Core? = null
    private var audio: PlaybackAudioCapture? = null
    private var nsd: NsdManager? = null
    private var nsdListener: NsdManager.RegistrationListener? = null
    private val running = AtomicBoolean(false)

    private class Frame(val data: ByteArray, val ptsUs: Long, val keyframe: Boolean)

    @Volatile private var width = 0
    @Volatile private var height = 0
    private var densityDpi = 0
    private var streamStartUs = 0L
    private var codecConfig: ByteArray? = null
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
        val data = intent?.getParcelableExtra<Intent>(EXTRA_RESULT_DATA)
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
        manager.createNotificationChannel(NotificationChannel(CHANNEL, "Screen sharing", NotificationManager.IMPORTANCE_LOW))
        manager.createNotificationChannel(NotificationChannel(CONSENT_CHANNEL, "Viewer requests", NotificationManager.IMPORTANCE_HIGH))
        val notification = Notification.Builder(this, CHANNEL)
            .setContentTitle("OrchardPane is sharing this screen")
            .setContentText("Viewers on your network can ask to watch. Stop sharing to end.")
            .setSmallIcon(R.drawable.ic_stat_oyna)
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
        val option = prefs.getBoolean(HostActivity.KEY_VIEW_ONLY, true)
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
        display = projection.createVirtualDisplay(
            "orchardpane-host", width, height, densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, null,
        )
        getSystemService(DisplayManager::class.java).registerDisplayListener(displayListener, Handler(Looper.getMainLooper()))
        audio = PlaybackAudioCapture(this, projection, streamStartUs) { opus, ptsUs ->
            val session = synchronized(clientLock) { client }
            if (session != null && session.ready && session.audioOn) {
                session.sender?.sendAudio(opus, ptsUs, PlaybackAudioCapture.SAMPLE_RATE, 2, PlaybackAudioCapture.FRAME_US)
            }
        }
        running.set(true)
        isSharing = true
        Log.i(TAG, "capturing ${width}x$height @ $FPS fps, $BITRATE bps")

        val requirePairing = settings().getBoolean(HostActivity.KEY_REQUIRE_PAIRING, true)
        val roomMode = settings().getBoolean(HostActivity.KEY_ROOM_MODE, false)
        deviceCore = if (requirePairing) {
            runCatching {
                if (roomMode) DeviceCore.getRoom(this) else DeviceCore.get(this)
            }.getOrNull()
        } else {
            null
        }
        if (roomMode && deviceCore != null) {
            runCatching { deviceCore?.openPairingOffer() }
                .onSuccess { Log.i(TAG, "room pairing offer open until $it") }
                .onFailure { Log.w(TAG, "could not open a room pairing offer", it) }
        }
        // The consent intents carry an orchardpane:// data URI, so the filter must name its scheme.
        val filter = IntentFilter(ACTION_CONSENT).apply { addDataScheme("orchardpane") }
        androidx.core.content.ContextCompat.registerReceiver(this, consentReceiver, filter, androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)

        thread(name = "orchard-encode-drain") { drainEncoder(codec) }
        val socket = ServerSocket(PORT).apply { reuseAddress = true }
        server = socket
        thread(name = "orchard-accept") { acceptLoop(socket) }
        advertise(deviceCore != null)
        Log.i(TAG, "listening on port $PORT, ${if (deviceCore != null) "trusted-device TLS" else "unpaired LAN mode"}")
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
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
        override fun onDisplayChanged(displayId: Int) {
            if (displayId != Display.DEFAULT_DISPLAY || !running.get()) return
            val (newWidth, newHeight) = captureSize()
            if (newWidth == width && newHeight == height) return
            Log.i(TAG, "display rotated: ${width}x$height -> ${newWidth}x$newHeight")
            val previous = encoder
            val (codec, surface) = try {
                createEncoder(newWidth, newHeight)
            } catch (error: Exception) {
                Log.e(TAG, "could not re-create the encoder for the rotated display", error)
                return
            }
            synchronized(clientLock) {
                width = newWidth
                height = newHeight
                codecConfig = null
                gop.clear()
                encoder = codec
                client?.let { runCatching { it.socket.close() } }
            }
            display?.resize(newWidth, newHeight, densityDpi)
            display?.surface = surface
            thread(name = "orchard-encode-drain") { drainEncoder(codec) }
            runCatching { previous?.stop() }
            runCatching { previous?.release() }
        }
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
            setAttribute("security", if (paired) "device-tls" else "legacy")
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
        socket.tcpNoDelay = true
        val peer = socket.remoteSocketAddress
        Log.i(TAG, "client connected: $peer")
        var trustedName: String? = null
        var tls: TlsSession? = null
        var mediaSecret: ByteArray? = null
        var mediaNonce: ByteArray? = null
        var oneOff = false
        var oneOffControl = false
        var oneOffRemember = false
        var input: InputStream = socket.getInputStream()
        var output: OutputStream = socket.getOutputStream()
        val core = deviceCore
        if (core != null) {
            val secure = try {
                CoreTls.accept(core, socket)
            } catch (error: Exception) {
                Log.w(TAG, "TLS handshake from $peer failed: ${error.message}")
                return
            }
            Log.i(TAG, "TLS handshake done for $peer (pairing=${secure.isPairing()} once=${secure.isOnce()})")
            if (secure.isPairing()) {
                Log.i(TAG, "pairing comparison from $peer")
                val paired = kotlinx.coroutines.runBlocking {
                    CoreTls.pairAccept(
                        core,
                        socket,
                        secure,
                        if (settings().getBoolean(HostActivity.KEY_ROOM_MODE, false)) {
                            uniffi.orchardpane_core_ffi.DeviceKind.ROOM
                        } else {
                            uniffi.orchardpane_core_ffi.DeviceKind.PERSONAL
                        },
                    ) { comparison ->
                        askPairingComparison(comparison)
                    }
                }
                Log.i(TAG, if (paired) "paired with $peer" else "pairing refused")
                return
            }
            oneOff = secure.isOnce()
            val key = secure.peerPublicKey()
            Log.i(TAG, "session peer key ${key?.size ?: 0} bytes")
            if (oneOff) {
                Log.i(TAG, "one-off access request from an unknown device at $peer")
                val answer = askOwner(peer.toString())
                if (answer == "refuse") {
                    Log.w(TAG, "owner refused one-off access from $peer")
                    return
                }
                oneOffControl = answer == "control" || answer == "remember"
                oneOffRemember = answer == "remember"
                if (oneOffRemember) {
                    val requester = secure.peerPublicKey()
                    if (requester != null) {
                        runCatching {
                            core.rememberOneOff(
                                requester,
                                "Guest at $peer",
                                uniffi.orchardpane_core_ffi.Platform.UNKNOWN,
                            )
                        }.onFailure { Log.w(TAG, "could not remember one-off visitor", it) }
                    }
                }
            } else {
                val trusted = key?.let { candidate ->
                    runCatching {
                        core.trustedDevices().firstOrNull {
                            it.publicKey.contentEquals(candidate)
                        }
                    }.getOrNull()
                }
                if (trusted == null) {
                    Log.w(TAG, "refusing unknown device $peer")
                    return
                }
                if (!trusted.permissions.view && !trusted.permissions.cast) {
                    Log.w(TAG, "device ${trusted.name} may not view this screen")
                    return
                }
                trustedName = trusted.name
                if (!trusted.permissions.control && !trusted.permissions.touchBack) {
                    trustedName = "${trusted.name} (view only)"
                }
                Log.i(
                    TAG,
                    "trusted device ${trusted.name} view=${trusted.permissions.view} " +
                        "cast=${trusted.permissions.cast} control=${trusted.permissions.control} " +
                        "touchBack=${trusted.permissions.touchBack}",
                )
            }
            val keys = secure.sessionKeys()
            tls = secure
            mediaSecret = keys.mediaSecret
            mediaNonce = keys.nonce
            input = TlsInput(socket, secure)
            output = TlsOutput(socket, secure)
        }
        val session = ClientSession(socket, output).apply {
            this.tls = tls
            this.mediaSecret = mediaSecret
            this.mediaNonce = mediaNonce
            viewOnly = (oneOff && !oneOffControl) ||
                settings().getBoolean(HostActivity.KEY_VIEW_ONLY, true)
            if (oneOffControl) {
                controlAt = SystemClock.elapsedRealtime() + 10_000
            }
        }
        try {
            val (kind, hello) = readPacket(input)
            Log.i(TAG, "first packet kind=$kind from $peer")
            if (kind != TYPE_HELLO) {
                Log.w(TAG, "expected hello, got $kind")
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
            if (trustedName == null) {
                if (settings().getBoolean(HostActivity.KEY_ASK_CONSENT, true) && !oneOff) {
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
            } else {
                Log.i(TAG, "trusted device $trustedName at $peer connected")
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
                    val token = mediaToken(session)
                    val nonce = if (token != null) {
                        session.mediaNonce
                            ?: if (request.wantsSessionKeys) {
                                ByteArray(SESSION_NONCE_LEN).also { SecureRandom().nextBytes(it) }
                            } else {
                                null
                            }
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
                // Start the viewer from the newest keyframe; live frames follow in order.
                for (frame in gop) sendVideo(session, frame)
                session.ready = true
            }
            requestKeyframe()
            while (true) {
                val (type, payload) = readPacket(input)
                when (type) {
                    TYPE_PING -> {
                        val reply = ByteBuffer.allocate(24)
                        reply.put(payload, 0, minOf(8, payload.size)).position(8)
                        reply.putLong(SystemClock.elapsedRealtimeNanos() / 1000)
                        reply.putLong(SystemClock.elapsedRealtimeNanos() / 1000)
                        session.send(packet(TYPE_PONG, reply.array()))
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
            if (synchronized(clientLock) { client } == null) audio?.stop()
            session.sender?.let { sender ->
                sender.stats()?.let { Log.i(TAG, "OPV2 sender: ${it[0]} frames, ${it[1]} packets, ${it[3]} dropped frames, ${it[5]} retransmits") }
                sender.close()
            }
            runCatching { socket.close() }
        }
    }

    /**
     * Takes the single viewer slot. A live session from another address keeps it.
     * With [takeOver], a stale session from the same address is closed and replaced.
     */
    private fun claimSlot(session: ClientSession, address: String, takeOver: Boolean): Boolean = synchronized(clientLock) {
        session.address = address
        val existing = client
        if (existing == null || existing.socket.isClosed) {
            if (takeOver) client = session
            return true
        }
        if (existing.address != address) return false
        if (takeOver) {
            Log.i(TAG, "$address reconnected; replacing its previous session")
            runCatching { existing.socket.close() }
            client = session
        }
        true
    }

    /** Per-session media key; null means a plaintext LAN session. */
    private fun mediaToken(session: ClientSession): ByteArray? = session.mediaSecret

    /**
     * Asks the person holding the phone, through a heads-up notification with
     * three actions. No answer within 25 seconds refuses. Needs the notification
     * permission; without it the viewer is refused rather than let in unseen.
     */
    private fun askPairingComparison(comparison: PairingComparison): PairingChoice {
        val activity = DeviceCore.activity() ?: return PairingChoice.Reject
        val latch = java.util.concurrent.CountDownLatch(1)
        var choice: PairingChoice = PairingChoice.Reject
        activity.runOnUiThread {
            val digits = if (comparison.digits.length == 6) {
                "${comparison.digits.substring(0, 3)} ${comparison.digits.substring(3)}"
            } else {
                comparison.digits
            }
            val emblem = android.widget.LinearLayout(activity).apply {
                orientation = android.widget.LinearLayout.HORIZONTAL
                gravity = android.view.Gravity.CENTER
                comparison.shapes.take(4).forEachIndexed { index, shape ->
                    val color = comparison.colors.getOrElse(index) { 0 }.toInt() and 7
                    addView(android.widget.TextView(activity).apply {
                        text = EmblemRender.shapes[shape.toInt() and 7]
                        textSize = 34f
                        setTextColor(android.graphics.Color.parseColor(EmblemRender.colors[color]))
                        gravity = android.view.Gravity.CENTER
                        setPadding(16, 4, 16, 4)
                    })
                }
            }
            val body = android.widget.LinearLayout(activity).apply {
                orientation = android.widget.LinearLayout.VERTICAL
                gravity = android.view.Gravity.CENTER
                setPadding(24, 12, 24, 12)
                addView(android.widget.TextView(activity).apply {
                    text = digits
                    textSize = 34f
                    typeface = android.graphics.Typeface.MONOSPACE
                    setTextColor(android.graphics.Color.parseColor("#a855f7"))
                    gravity = android.view.Gravity.CENTER
                })
                addView(emblem)
            }
            AlertDialog.Builder(activity)
                .setTitle("Compare the codes")
                .setMessage("Check that this code and emblem match the other device. Only pair if they are identical.")
                .setView(body)
                .setPositiveButton("They match") { _, _ ->
                    choice = PairingChoice.Accept
                    latch.countDown()
                }
                .setNegativeButton("They do not match") { _, _ ->
                    choice = PairingChoice.Reject
                    latch.countDown()
                }
                .setOnCancelListener {
                    choice = PairingChoice.Reject
                    latch.countDown()
                }
                .show()
        }
        if (!latch.await(120, TimeUnit.SECONDS)) {
            return PairingChoice.Reject
        }
        return choice
    }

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
                this, id * 4 + listOf("control", "remember", "watch", "refuse").indexOf(answer), intent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            return Notification.Action.Builder(Icon.createWithResource(this, android.R.drawable.ic_menu_view), label, pending).build()
        }
        val notification = Notification.Builder(this, CONSENT_CHANNEL)
            .setContentTitle("$peer wants to view this screen")
            .setContentText("Allow control (from 10 seconds), watch only, remember, or refuse. Refuses in 25 seconds.")
            .setSmallIcon(R.drawable.ic_stat_oyna)
            .setTimeoutAfter(26_000)
            .setCategory(Notification.CATEGORY_CALL)
            .addAction(action("Allow control", "control"))
            .addAction(action("Remember", "remember"))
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
        if (payload.isEmpty()) return
        val value = if (payload.size >= 5) ByteBuffer.wrap(payload).getInt(1) else 0
        when (payload[0].toInt()) {
            CONTROL_KEYFRAME -> requestKeyframe()
            CONTROL_CAPABILITIES -> session.send(capabilitiesPacket())
            CONTROL_AUDIO -> {
                // 2 = Opus, only offered over OPV2 UDP; anything else turns audio off.
                val wantOpus = value == 2 && session.sender != null && audio?.available == true
                session.audioOn = wantOpus
                if (wantOpus) audio?.start() else audio?.stop()
                Log.i(TAG, "viewer audio: ${if (wantOpus) "Opus over UDP" else "off"}")
            }
        }
    }

    private fun handleMouse(session: ClientSession, payload: ByteArray) {
        if (!session.canControl() || payload.size < 12) return
        val service = RemoteInputService.instance ?: return
        val b = ByteBuffer.wrap(payload)
        service.pointer(
            b.getShort(0).toInt() and 0xFFFF, b.getShort(2).toInt() and 0xFFFF,
            payload[4].toInt() and 0xFF, payload[5].toInt() and 0xFF, b.getShort(10).toInt(), width, height,
        )
    }

    private fun handleKey(session: ClientSession, payload: ByteArray) {
        if (!session.canControl() || payload.size < 6) return
        val service = RemoteInputService.instance ?: return
        service.key(payload[0].toInt() != 0, ByteBuffer.wrap(payload).getInt(2).toLong() and 0xFFFFFFFFL)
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
        if (payload.size < 7) return
        val buffer = ByteBuffer.wrap(payload)
        val frameId = buffer.getInt(0)
        val groupId = buffer.getShort(4).toInt() and 0xFFFF
        val count = payload[6].toInt() and 0xFF
        if (count == 0 || payload.size != 7 + count) return
        sender.nack(frameId, groupId, payload.copyOfRange(7, 7 + count))
    }

    private fun handleFeedback(session: ClientSession, payload: ByteArray) {
        val sender = session.sender ?: return
        if (payload.size < 28) return
        val b = ByteBuffer.wrap(payload)
        val decision = sender.feedback(
            b.getInt(0), b.getInt(4), b.getInt(8), b.getInt(12), b.getInt(16), b.getInt(20),
            b.getShort(24).toInt() and 0xFFFF, b.getShort(26).toInt() and 0xFFFF,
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
        while (running.get()) {
            if (SystemClock.elapsedRealtime() - lastLog >= 10_000) {
                Log.i(TAG, "encoder output: $outputs frames, $keyframes keyframes, viewer=${client != null}")
                lastLog = SystemClock.elapsedRealtime()
            }
            val index = try {
                codec.dequeueOutputBuffer(info, 100_000)
            } catch (error: Exception) {
                if (running.get() && codec === encoder) Log.w(TAG, "encoder stopped", error)
                return
            }
            if (index < 0) continue
            val buffer = codec.getOutputBuffer(index)
            if (buffer != null && info.size > 0) {
                buffer.position(info.offset)
                buffer.limit(info.offset + info.size)
                val bytes = ByteArray(info.size)
                buffer.get(bytes)
                if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                    codecConfig = bytes
                } else {
                    val keyframe = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                    outputs++
                    if (keyframe) keyframes++
                    val ptsUs = (SystemClock.elapsedRealtimeNanos() / 1000 - streamStartUs).coerceAtLeast(0)
                    deliver(bytes, keyframe, ptsUs)
                }
            }
            codec.releaseOutputBuffer(index, false)
        }
    }

    private fun deliver(frame: ByteArray, keyframe: Boolean, ptsUs: Long) {
        synchronized(clientLock) {
            val withConfig = if (keyframe && !startsWithParameterSets(frame)) (codecConfig ?: ByteArray(0)) + frame else frame
            if (keyframe) gop.clear()
            // A frame that arrives before any keyframe cannot start a decoder.
            if (gop.isEmpty() && !keyframe) return
            val entry = Frame(withConfig, ptsUs, keyframe)
            if (gop.size < MAX_GOP_FRAMES) gop.add(entry)
            val session = client ?: return
            if (!session.ready) return
            sendVideo(session, entry)
        }
    }

    private fun sendVideo(session: ClientSession, frame: Frame) {
        val sender = session.sender
        if (sender != null) {
            // The sender's queue is short on purpose. A replayed group of pictures
            // can overflow it, so wait briefly instead of dropping a reference frame.
            var attempts = 0
            while (true) {
                val result = sender.sendFrame(frame.data, frame.ptsUs, frame.keyframe)
                if (result != 1 || attempts++ >= 40) break
                Thread.sleep(5)
            }
            return
        }
        val payload = ByteBuffer.allocate(12 + frame.data.size)
        payload.putLong(frame.ptsUs)
        payload.put(if (frame.keyframe) 1 else 0)
        payload.put(byteArrayOf(0, 0, 0))
        payload.put(frame.data)
        try {
            session.send(packet(TYPE_VIDEO, payload.array()))
        } catch (error: Exception) {
            Log.i(TAG, "dropping viewer: ${error.message}")
            runCatching { session.socket.close() }
        }
    }

    private fun requestKeyframe() {
        encoder?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
    }

    private fun helloAck(status: Int, session: ClientSession): ByteArray {
        val sender = session.sender
        val nonce = if (sender != null) session.sessionNonce else null
        val ack = ByteBuffer.allocate(25 + (nonce?.size ?: 0))
        ack.put(status.toByte())
        ack.put(1) // H.264
        ack.putShort(width.toShort()).putShort(height.toShort()).putShort(FPS.toShort())
        ack.putInt(0) // display id
        ack.putFloat(width.toFloat()).putFloat(height.toFloat())
        ack.put(if (sender != null) 1 else 0) // transport: 1 = OPV2 UDP
        ack.put(0) // pointer coordinates are video pixels
        ack.putShort((sender?.localPort ?: 0).toShort())
        var flags = if (sender != null && mediaToken(session) != null) UPLINK_NACK else 0
        if (nonce != null) flags = flags or SESSION_KEYS
        ack.put(flags.toByte())
        if (nonce != null) ack.put(nonce)
        return ack.array()
    }

    override fun onDestroy() {
        isSharing = false
        running.set(false)
        settings().unregisterOnSharedPreferenceChangeListener(viewOnlyListener)
        runCatching { getSystemService(DisplayManager::class.java).unregisterDisplayListener(displayListener) }
        runCatching { unregisterReceiver(consentReceiver) }
        runCatching { nsdListener?.let { nsd?.unregisterService(it) } }
        runCatching { server?.close() }
        synchronized(clientLock) { client?.let { runCatching { it.socket.close() } } }
        audio?.stop()
        runCatching { display?.release() }
        runCatching { encoder?.stop() }
        runCatching { encoder?.release() }
        runCatching { projection?.stop() }
        Log.i(TAG, "screen host stopped")
        super.onDestroy()
    }

    private class ClientSession(
        val socket: Socket,
        private val out: OutputStream,
    ) {
        @Volatile var ready = false
        @Volatile var viewOnly = false
        /** One-off control becomes available after this uptime; 0 means now. */
        @Volatile var controlAt = 0L

        fun canControl(): Boolean =
            !viewOnly && (controlAt == 0L || SystemClock.elapsedRealtime() >= controlAt)
        @Volatile var audioOn = false
        @Volatile var address = ""
        var sender: Opv2Sender? = null
        /** The core TLS session for a trusted or one-off connection. */
        var tls: TlsSession? = null
        /** Exporters for the media key of a core TLS session. */
        var mediaSecret: ByteArray? = null
        var mediaNonce: ByteArray? = null

        /** Per-session key nonce sent in the ack, or null when media uses the token-only key. */
        var sessionNonce: ByteArray? = null
        var bitrateCap = BITRATE
        var currentBitrate = BITRATE
        private val writeLock = Any()

        fun send(bytes: ByteArray) = synchronized(writeLock) {
            out.write(bytes)
            out.flush()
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
                if (payload.size < 14) return null
                val b = ByteBuffer.wrap(payload)
                val flags = payload[3].toInt() and 0xFF
                var port: Int? = null
                var session: Int? = null
                if (flags and 0x02 != 0) {
                    if (payload.size < 21) return null
                    port = b.getShort(15).toInt() and 0xFFFF
                    session = b.getInt(17)
                    if (port == 0 || session == 0) { port = null; session = null }
                }
                return HelloRequest(
                    b.getShort(0).toInt() and 0xFFFF, b.getShort(4).toInt() and 0xFFFF,
                    b.getShort(6).toInt() and 0xFFFF, b.getInt(10), port, session,
                    flags and 0x04 != 0,
                )
            }
        }
    }

    private fun startsWithParameterSets(frame: ByteArray): Boolean {
        // Annex-B start code (3 or 4 bytes) followed by an SPS NAL unit (type 7).
        val offset = if (frame.size > 4 && frame[2] == 1.toByte()) 3 else 4
        return frame.size > offset && (frame[offset].toInt() and 0x1F) == 7
    }

    private fun packet(type: Int, payload: ByteArray): ByteArray {
        val out = ByteBuffer.allocate(16 + payload.size)
        out.put(MAGIC).put(type.toByte()).put(0).putShort(0).putInt(0).putInt(payload.size).put(payload)
        return out.array()
    }

    private fun readPacket(input: InputStream): Pair<Int, ByteArray> {
        val header = readFully(input, 16)
        require(header.copyOfRange(0, 4).contentEquals(MAGIC)) { "bad magic" }
        val length = ByteBuffer.wrap(header, 12, 4).int
        require(length in 0..MAX_PAYLOAD) { "bad length $length" }
        return header[4].toInt() to readFully(input, length)
    }

    private fun readFully(input: InputStream, count: Int): ByteArray {
        val bytes = ByteArray(count)
        var offset = 0
        while (offset < count) {
            val read = input.read(bytes, offset, count - offset)
            if (read < 0) throw EOFException("connection closed")
            offset += read
        }
        return bytes
    }

    companion object {
        @Volatile var isSharing = false
            private set
        const val ACTION_STOP = "oyna.abugeek.mobile.STOP_HOST"
        const val EXTRA_RESULT_CODE = "resultCode"
        const val EXTRA_RESULT_DATA = "resultData"
        private const val ACTION_CONSENT = "oyna.abugeek.mobile.CONSENT"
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
        private const val MAX_PAYLOAD = 1 shl 20
        private const val MAX_GOP_FRAMES = 150
        private val MAGIC = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'V'.code.toByte(), '1'.code.toByte())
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
    }
}
