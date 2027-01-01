package oyna.abugeek.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.content.IntentFilter
import android.content.SharedPreferences
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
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
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.security.SecureRandom
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import javax.net.ssl.SSLSocket
import kotlin.concurrent.thread
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.DeviceKind
import uniffi.oyna_core_ffi.TlsSession

/**
 * Shares this phone's screen as an OynaStream host: MediaProjection ->
 * MediaCodec H.264 -> OYN2 UDP (FEC, NACK repair, adaptive bitrate) or OYN1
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
    @Volatile private var drainThread: Thread? = null
    private val reconfiguring = AtomicBoolean(false)
    private val encoderExecutor = java.util.concurrent.Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "oyna-enc-reconf").apply { isDaemon = true }
    }
    private val audioExecutor = java.util.concurrent.Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "oyna-audio-ctrl").apply { isDaemon = true }
    }
    private var server: ServerSocket? = null
    @Volatile private var broadcastSocket: DatagramSocket? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var deviceCore: Core? = null
    private var audio: PlaybackAudioCapture? = null
    private var nsd: NsdManager? = null
    private var nsdListener: NsdManager.RegistrationListener? = null
    private val running = AtomicBoolean(false)

    private class Frame(val data: ByteArray, val ptsUs: Long, val keyframe: Boolean)

    @Volatile private var baseWidth = 0
    @Volatile private var baseHeight = 0
    @Volatile private var width = 0
    @Volatile private var height = 0
    @Volatile private var activeCodecMime = MediaFormat.MIMETYPE_VIDEO_AVC
    @Volatile private var activeCodecWire: Byte = 1
    @Volatile private var activeFps = FPS
    private val hevcSupported by lazy { hasHardwareHevcEncoder() }
    private var densityDpi = 0
    private var streamStartUs = 0L
    private var codecConfig: ByteArray? = null
    private val clientLock = Any()
    /**
     * Held while the encoder is replaced, and while a viewer claims the slot and
     * settles its codec: two at once left one viewer told HEVC and sent H.264.
     * Always taken before [clientLock].
     */
    private val encoderLock = Any()
    private var client: ClientSession? = null

    private val startupFrame = StartupFrame<Frame>()

    /** Answers already given, by key or by address, so a reconnect is not asked again. */
    private val approvals = GuestAnswers(VISIT_GRACE_MS) { SystemClock.elapsedRealtime() }
    private val consentIds = AtomicInteger(1)
    /** The pairing sheet a device adding this phone is answering, ended after the exchange. */
    @Volatile private var hostPairingSheet: PairingSheet? = null
    private val consentReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val id = intent.getIntExtra(EXTRA_CONSENT_ID, 0)
            val answer = intent.getStringExtra(EXTRA_CONSENT_ANSWER) ?: return
            answerConsent(context, id, answer)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private var systemSelection = false

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_PAUSE, ACTION_RESUME -> {
                setPaused(intent.action == ACTION_PAUSE)
                return START_NOT_STICKY
            }
        }
        if (running.get()) return START_NOT_STICKY
        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, 0) ?: 0
        val data = intent?.getParcelableExtra<Intent>(EXTRA_RESULT_DATA)
        if (data == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        systemSelection = intent?.getBooleanExtra("systemSelection", false) == true
        UniversalClipboard.sharing(true)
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
        manager.createNotificationChannel(NotificationChannel(CHANNEL, getString(R.string.host_channel_sharing), NotificationManager.IMPORTANCE_LOW))
        manager.createNotificationChannel(NotificationChannel(CONSENT_CHANNEL, getString(R.string.host_channel_requests), NotificationManager.IMPORTANCE_HIGH))
        // Android 14+ requires the mediaProjection type before the projection is created.
        startForeground(NOTIFICATION_ID, sharingNotification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
    }

    private fun refreshNotification() {
        if (!running.get()) return
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, sharingNotification())
    }

    /** The sharing banner (F10): always shows Pause or Resume, and Stop with no confirmation. */
    private fun sharingNotification(): Notification {
        fun action(label: Int, action: String, code: Int) = Notification.Action.Builder(
            Icon.createWithResource(this, R.drawable.ic_stat_oyna),
            getString(label),
            PendingIntent.getService(this, code, Intent(this, ScreenHostService::class.java).setAction(action), PendingIntent.FLAG_IMMUTABLE),
        ).build()
        val open = PendingIntent.getActivity(
            this, 0,
            Intent(this, ConnectActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val watching = viewerName
        val title = when {
            isPaused -> getString(R.string.host_notification_paused_title)
            watching != null -> getString(R.string.host_notification_viewing_title, watching)
            else -> getString(R.string.host_notification_title)
        }
        val text = when {
            isPaused -> getString(R.string.host_notification_paused_text)
            watching != null && viewerControls && RemoteInputService.instance != null -> getString(R.string.host_notification_viewing_control)
            watching != null -> getString(R.string.host_notification_viewing_watch)
            else -> getString(R.string.host_notification_text)
        }
        return Notification.Builder(this, CHANNEL)
            .setContentTitle(title)
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_stat_oyna)
            .setColor(getColor(R.color.console_accent))
            .setOngoing(true)
            .setContentIntent(open)
            .addAction(
                if (isPaused) action(R.string.sharing_resume, ACTION_RESUME, 2) else action(R.string.sharing_pause, ACTION_PAUSE, 1),
            )
            .addAction(action(R.string.sharing_stop, ACTION_STOP, 3))
            .build()
    }

    /**
     * Pause freezes what viewers see on the last frame and ignores their input;
     * nothing is disconnected. Resume sends a fresh keyframe.
     */
    private fun setPaused(paused: Boolean) {
        if (!running.get() || isPaused == paused) return
        if (paused) {
            // A slow TCP write must not delay the pause flag on the UI thread.
            isPaused = true
        } else {
            synchronized(clientLock) {
                startupFrame.clear()
                isPaused = false
            }
            requestKeyframe()
        }
        Log.i(TAG, if (paused) "sharing paused" else "sharing resumed")
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, sharingNotification())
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
                live.viewOnly = option || live.mayOnlyWatch
                if (live.listenQueue != null && live.viewOnly) {
                    live.audioOn = false
                    runCatching { live.socket.close() }
                }
                Log.i(TAG, "watch only ${if (live.viewOnly) "on" else "off"} for the connected viewer")
                if (viewerName != null) viewerControls = !live.viewOnly
            }
        }
        refreshNotification()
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
        baseWidth = captureWidth
        baseHeight = captureHeight
        width = captureWidth
        height = captureHeight
        densityDpi = resources.displayMetrics.densityDpi
        streamStartUs = SystemClock.elapsedRealtimeNanos() / 1000
        activeFps = runCatching {
            @Suppress("DEPRECATION")
            getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).refreshRate.toInt()
        }.getOrDefault(FPS).coerceIn(30, FPS)
        activeCodecMime = if (hevcSupported) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        activeCodecWire = if (hevcSupported) 2 else 1

        acquireWifiLock()
        val (codec, surface) = createEncoder(width, height, activeCodecMime, BITRATE)
        encoder = codec
        display = projection.createVirtualDisplay(
            "oyna-host", width, height, densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, null,
        )
        getSystemService(DisplayManager::class.java).registerDisplayListener(displayListener, Handler(Looper.getMainLooper()))
        if (!systemSelection) audio = PlaybackAudioCapture(this, projection, streamStartUs) { opus, ptsUs ->
            val session = synchronized(clientLock) { client }
            if (session?.listenQueue != null && session.audioOn && !isPaused) {
                if (opus.size in 1..OpusWire.MAX_PACKET_BYTES) {
                    session.listenQueue?.offer(packet(13, ListenWire.audio(opus, ptsUs)))
                }
            } else if (session != null && session.ready && !session.preconnectPaused && session.audioOn && !isPaused) {
                session.sender?.sendAudio(opus, ptsUs, PlaybackAudioCapture.SAMPLE_RATE, 2, PlaybackAudioCapture.FRAME_US)
            }
        }
        running.set(true)
        isSharing = true
        Log.i(TAG, "capturing ${width}x$height @ $activeFps fps, $BITRATE bps ($activeCodecMime)")

        val requirePairing = settings().getBoolean(HostActivity.KEY_REQUIRE_PAIRING, true)
        deviceCore = if (requirePairing) {
            runCatching { DeviceCore.get(this) }.getOrNull()
        } else {
            null
        }
        // The consent intents carry an oyna:// data URI, so the filter must name its scheme.
        val filter = IntentFilter(ACTION_CONSENT).apply { addDataScheme("oyna") }
        androidx.core.content.ContextCompat.registerReceiver(this, consentReceiver, filter, androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)

        drainThread = thread(name = "oyna-encode-drain") { drainEncoder(codec) }
        val socket = ServerSocket(PORT).apply { reuseAddress = true }
        server = socket
        thread(name = "oyna-accept") { acceptLoop(socket) }
        advertise(deviceCore != null)
        startBroadcastResponder()
        Log.i(TAG, "listening on port $PORT, ${if (deviceCore != null) "trusted-device TLS" else "unpaired LAN mode"} (hevc=$hevcSupported)")
    }

    /** Capture size for the display's current rotation, scaled so the long side is at most [MAX_LONG_SIDE]. */
    private fun captureSize(): Pair<Int, Int> {
        val real = DisplayMetrics()
        @Suppress("DEPRECATION")
        getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(real)
        val scale = minOf(1.0, MAX_LONG_SIDE.toDouble() / maxOf(real.widthPixels, real.heightPixels))
        val alignedW = ((real.widthPixels * scale).toInt() and 15.inv()).coerceAtLeast(16)
        val alignedH = ((real.heightPixels * scale).toInt() and 15.inv()).coerceAtLeast(16)
        return Pair(alignedW, alignedH)
    }

    private fun createEncoder(
        w: Int,
        h: Int,
        mime: String = MediaFormat.MIMETYPE_VIDEO_AVC,
        bitrateBps: Int = BITRATE,
    ): Pair<MediaCodec, Surface> {
        fun buildFormat(lowLatency: Boolean, cbr: Boolean, maxOperatingRate: Boolean) = MediaFormat.createVideoFormat(mime, w, h).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrateBps)
            setInteger(MediaFormat.KEY_FRAME_RATE, activeFps)
            setInteger(
                MediaFormat.KEY_OPERATING_RATE,
                if (maxOperatingRate) Short.MAX_VALUE.toInt() else activeFps,
            )
            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            if (cbr) {
                setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
            }
            // Long GOP eliminates periodic 1-second IDR bursts on 2.4 GHz Wi-Fi;
            // viewers get an immediate IDR on attach and on NACK/loss via CONTROL_KEYFRAME.
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 15)
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 50_000L)
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            if (lowLatency) setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        }
        val codec = MediaCodec.createEncoderByType(mime)
        val supportsLowLatency = runCatching {
            codec.codecInfo.getCapabilitiesForType(mime)
                .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
        }.getOrDefault(false)
        val attempts = listOf(
            Triple(supportsLowLatency, true, true),
            Triple(supportsLowLatency, true, false),
            Triple(supportsLowLatency, false, false),
            Triple(false, false, false),
        ).distinct()
        var configured = false
        var lastError: IllegalArgumentException? = null
        for ((ll, cbr, maxRate) in attempts) {
            try {
                codec.configure(buildFormat(ll, cbr, maxRate), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                configured = true
                break
            } catch (error: IllegalArgumentException) {
                lastError = error
                codec.reset()
            }
        }
        if (!configured) {
            codec.release()
            throw lastError ?: IllegalStateException("encoder configuration failed")
        }
        val surface = codec.createInputSurface()
        codec.start()
        return Pair(codec, surface)
    }

    private fun hasHardwareHevcEncoder(): Boolean = runCatching {
        MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
            info.isEncoder &&
                !info.isSoftwareOnly &&
                info.supportedTypes.any { it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, ignoreCase = true) }
        }
    }.getOrDefault(false)

    private fun reconfigureEncoder(
        newWidth: Int,
        newHeight: Int,
        mime: String?,
        newBitrate: Int,
        closeViewer: Boolean,
    ): Boolean = synchronized(encoderLock) {
        // Null keeps the codec, whichever it is by the time it is this call's turn.
        val newMime = mime ?: activeCodecMime
        val alignedW = (newWidth and 15.inv()).coerceAtLeast(320)
        val alignedH = (newHeight and 15.inv()).coerceAtLeast(240)
        val previousDrain = drainThread
        // Stop and release the active encoder on its own drain thread before
        // creating the replacement so mobile OMX encoders never deadlock with
        // concurrent stop()/dequeueOutputBuffer() or two live HW instances.
        synchronized(clientLock) {
            encoder = null
            codecConfig = null
            startupFrame.clear()
            if (closeViewer) {
                client?.let { runCatching { it.socket.close() } }
            }
        }
        display?.surface = null
        runCatching { previousDrain?.join(350) }
        val (codec, surface) = try {
            createEncoder(alignedW, alignedH, newMime, newBitrate)
        } catch (error: Exception) {
            Log.e(TAG, "could not re-create encoder (${alignedW}x$alignedH $newMime)", error)
            return@synchronized false
        }
        synchronized(clientLock) {
            width = alignedW
            height = alignedH
            activeCodecMime = newMime
            activeCodecWire = if (newMime == MediaFormat.MIMETYPE_VIDEO_HEVC) 2 else 1
            encoder = codec
        }
        display?.resize(alignedW, alignedH, densityDpi)
        display?.surface = surface
        drainThread = thread(name = "oyna-encode-drain") { drainEncoder(codec) }
        true
    }

    private fun acquireWifiLock() {
        if (wifiLock != null) return
        val wifi = applicationContext.getSystemService(WifiManager::class.java) ?: return
        runCatching {
            val lock = wifi.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "oyna:host")
            lock.setReferenceCounted(false)
            lock.acquire()
            wifiLock = lock
            Log.i(TAG, "acquired WIFI_MODE_FULL_LOW_LATENCY")
        }.onFailure {
            Log.w(TAG, "could not acquire low-latency wifi lock", it)
        }
    }

    private fun releaseWifiLock() {
        wifiLock?.let { lock ->
            runCatching { if (lock.isHeld) lock.release() }
            wifiLock = null
        }
    }

    private fun startBroadcastResponder() {
        val socket = runCatching {
            DatagramSocket(DISCOVERY_PORT).apply {
                reuseAddress = true
                broadcast = true
            }
        }.getOrElse { error ->
            Log.w(TAG, "broadcast responder unavailable on port $DISCOVERY_PORT: ${error.message}")
            return
        }
        broadcastSocket = socket
        thread(name = "oyna-bcast-resp", isDaemon = true) {
            val buf = ByteArray(256)
            val packet = DatagramPacket(buf, buf.size)
            while (running.get() && !socket.isClosed) {
                try {
                    packet.length = buf.size
                    socket.receive(packet)
                    val msg = String(packet.data, packet.offset, packet.length, Charsets.UTF_8)
                    if (msg == PROBE_MAGIC) {
                        val busy = synchronized(clientLock) { client != null }
                        val state = if (busy) "busy" else "ready"
                        val resp = """$PROBE_RESPONSE_PREFIX{"role":"host","state":"$state","port":$PORT,"ver":"1"}"""
                            .toByteArray(Charsets.UTF_8)
                        socket.send(DatagramPacket(resp, resp.size, packet.address, packet.port))
                    }
                } catch (_: Exception) {
                    if (!running.get() || socket.isClosed) break
                }
            }
        }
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
            if (displayId == Display.DEFAULT_DISPLAY) followTurn()
        }
    }

    /**
     * Android can report the display before this app's own measurements have
     * turned; then nothing looks different yet, and this is the call that sees it.
     */
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        followTurn()
    }

    private fun followTurn() {
        if (!running.get()) return
        val (newWidth, newHeight) = captureSize()
        if (newWidth == baseWidth && newHeight == baseHeight) return
        Log.i(TAG, "display rotated: ${baseWidth}x$baseHeight -> ${newWidth}x$newHeight")
        baseWidth = newWidth
        baseHeight = newHeight
        encoderExecutor.execute {
            if (running.get()) {
                reconfigureEncoder(newWidth, newHeight, null, BITRATE, closeViewer = true)
            }
        }
    }

    private fun advertise(paired: Boolean) {
        val manager = getSystemService(NsdManager::class.java) ?: return
        val name = deviceCore?.deviceName()?.takeIf { it.isNotBlank() } ?: DeviceCore.guessDeviceName(this)
        val info = NsdServiceInfo().apply {
            serviceName = name
            serviceType = "_oyna._tcp"
            port = PORT
            setAttribute("name", name)
            setAttribute("codec", if (hevcSupported) "hevc,h264" else "h264")
            setAttribute("ver", "1")
            setAttribute("path", "oynastream")
            setAttribute("security", if (paired) "device-tls" else "legacy")
            setAttribute("features", if (audio?.available == true) "audio,displays" else "displays")
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(info: NsdServiceInfo) {
                Log.i(TAG, "advertising \"${info.serviceName}\" on _oyna._tcp")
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
            thread(name = "oyna-client") { serve(accepted) }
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
        // Set for a device paired "Just this once": held while this session runs.
        var onceKey: ByteArray? = null
        var onceHeld = false
        var onceTimer: java.util.Timer? = null
        // Whose answer in [approvals] this session is using.
        var visitor: String? = null
        var input: InputStream = socket.getInputStream()
        var output: OutputStream = socket.getOutputStream()
        var trustedViewOnly = false
        // One of the person's own devices (My Devices), the only kind that may
        // fetch a device-card picture without opening a session.
        var ownDevice = false
        // The name and kind the history and the notification show.
        var historyName: String? = null
        var historyKind = uniffi.oyna_core_ffi.SessionKindFfi.GUEST
        var historyId: ULong? = null
        val core = deviceCore
        if (core != null) {
            val startedNs = SystemClock.elapsedRealtimeNanos()
            val secure = try {
                CoreTls.accept(core, socket)
            } catch (error: Exception) {
                Log.w(TAG, "TLS handshake from $peer failed: ${error.message}")
                return
            }
            val tlsUs = (SystemClock.elapsedRealtimeNanos() - startedNs) / 1_000
            Log.i(TAG, "oyna_host_tls tls_us=$tlsUs pairing=${secure.isPairing()} once=${secure.isOnce()}")
            if (secure.isPairing()) {
                Log.i(TAG, "pairing comparison from $peer")
                val outcome: PairOutcome = try {
                    kotlinx.coroutines.runBlocking {
                        CoreTls.pairAccept(core, socket, secure) { comparison ->
                            askPairingComparison(comparison)
                        }
                    }
                } catch (error: Exception) {
                    Log.w(TAG, "pairing failed for $peer: ${error.message}")
                    PairOutcome(PairResult.DECLINED)
                }
                hostPairingSheet?.finish(
                    added = outcome.result.isStored,
                    once = outcome.result == PairResult.ONCE,
                    downgradedFromMine = outcome.downgradedFromMine,
                )
                hostPairingSheet = null
                if (outcome.downgradedFromMine) {
                    Handler(Looper.getMainLooper()).post {
                        android.widget.Toast.makeText(
                            this,
                            R.string.pair_downgraded_from_mine,
                            android.widget.Toast.LENGTH_LONG,
                        ).show()
                    }
                }
                Log.i(TAG, "pairing with $peer: ${outcome.result.name.lowercase()}")
                return
            }
            oneOff = secure.isOnce()
            val key = secure.peerPublicKey()
            Log.i(TAG, "session peer key ${key?.size ?: 0} bytes")
            if (oneOff) {
                Log.i(TAG, "one-off access request from an unknown device at $peer")
                val consent = settings().getBoolean(HostActivity.KEY_ASK_CONSENT, true)
                val globalViewOnly = systemSelection || settings().getBoolean(HostActivity.KEY_VIEW_ONLY, false)
                // A viewer reconnects when its quality settles; one answer covers
                // the visit, so the person is asked once.
                val approvalKey = key?.joinToString("") { "%02x".format(it) }?.let { "once:$it" }
                val answer = if (consent) {
                    approvalKey?.let { approvals[it] } ?: askOwner(null, isOneOff = true).also { given ->
                        if (given != ANSWER_REFUSE && approvalKey != null) approvals.allow(approvalKey, given)
                    }
                } else {
                    if (globalViewOnly) ANSWER_WATCH else ANSWER_CONTROL
                }
                if (answer == ANSWER_REFUSE) {
                    Log.w(TAG, "owner refused one-off access from $peer")
                    return
                }
                visitor = approvalKey
                oneOffControl = answer == ANSWER_CONTROL || answer == ANSWER_REMEMBER
                oneOffRemember = answer == ANSWER_REMEMBER
                if (oneOffRemember) {
                    val requester = secure.peerPublicKey()
                    if (requester != null) {
                        runCatching {
                            core.rememberOneOff(
                                requester,
                                "Guest at $peer",
                                uniffi.oyna_core_ffi.Platform.UNKNOWN,
                            )
                        }.onFailure { Log.w(TAG, "could not remember one-off visitor", it) }
                    }
                }
            } else {
                val trusted = key?.let { candidate ->
                    runCatching {
                        core.trustedDevices().firstOrNull {
                            it.publicKey.contentEquals(candidate)
                        } ?: core.onceDevices().firstOrNull {
                            it.publicKey.contentEquals(candidate)
                        }?.also { onceKey = candidate }
                    }.getOrNull()
                }
                if (trusted == null) {
                    Log.w(TAG, "refusing unknown device $peer")
                    return
                }
                if (!trusted.permissions.view) {
                    Log.w(TAG, "device ${trusted.name} may not view this screen")
                    return
                }
                val displayName = trusted.nickname?.takeIf { it.isNotBlank() } ?: trusted.name
                trustedName = displayName
                historyName = displayName
                if (!trusted.permissions.control) {
                    trustedViewOnly = true
                    trustedName = "$displayName (view only)"
                }
                if (onceKey == null && trusted.kind == DeviceKind.SAVED && trusted.askEachTime) {
                    val approvalKey = key.joinToString("") { "%02x".format(it) }.let { "saved:$it" }
                    val known = approvals[approvalKey]
                    val answer = known ?: askOwner(displayName, isOneOff = false)
                    if (answer == ANSWER_REFUSE) {
                        Log.w(TAG, "owner refused saved device $displayName at $peer")
                        return
                    }
                    if (known == null) approvals.allow(approvalKey, answer)
                    visitor = approvalKey
                    if (answer == ANSWER_WATCH) trustedViewOnly = true
                }
                ownDevice = onceKey == null && trusted.kind == DeviceKind.PERSONAL
                historyKind = when {
                    onceKey != null -> uniffi.oyna_core_ffi.SessionKindFfi.ONCE
                    ownDevice -> uniffi.oyna_core_ffi.SessionKindFfi.MINE
                    else -> uniffi.oyna_core_ffi.SessionKindFfi.SAVED
                }
                Log.i(
                    TAG,
                    "trusted device ${trusted.name} kind=${trusted.kind} view=${trusted.permissions.view} " +
                        "control=${trusted.permissions.control} clipboard=${trusted.permissions.clipboard} " +
                        "files=${trusted.permissions.files}",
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
            val globalViewOnly = settings().getBoolean(HostActivity.KEY_VIEW_ONLY, false)
            mayOnlyWatch = systemSelection || trustedViewOnly || (oneOff && !oneOffControl)
            viewOnly = globalViewOnly || mayOnlyWatch
            mayFetchThumbnail = ownDevice && !oneOff
            if (oneOffControl) {
                controlAt = 0L
            }
        }
        try {
            visitor?.let(approvals::began)
            onceKey?.let { key ->
                val left = deviceCore?.let { runCatching { it.beginOnce(key) }.getOrNull() }
                if (left == null) {
                    Log.w(TAG, "the one-time pairing with $peer has ended")
                    return
                }
                onceHeld = true
                trustedName = "$trustedName (just this once)"
                Log.i(TAG, "one-time device at $peer, ${left}s left")
                // The visit ends when the one-time trust does, at most an hour.
                onceTimer = java.util.Timer("oyna-once", true).apply {
                    schedule(object : java.util.TimerTask() {
                        override fun run() {
                            Log.i(TAG, "one-time session with $peer reached its time limit")
                            runCatching { socket.close() }
                        }
                    }, left.toLong() * 1000)
                }
            }
            val (kind, hello) = readPacket(input)
            Log.i(TAG, "first packet kind=$kind from $peer")
            if (kind == 51) {
                if (!ownDevice || oneOff || session.viewOnly || !hello.contentEquals(byteArrayOf(1))) return
                val key = tls?.peerPublicKey() ?: return
                val queue = java.util.concurrent.ArrayBlockingQueue<ByteArray>(8)
                session.listenQueue = queue
                // Keep ready false so no picture or timing packet can enter this stream.
                synchronized(clientLock) {
                    if (client != null) return
                    client = session
                }
                if (!audioExecutor.submit<Boolean> { audio?.start() == true }.get()) return
                val shown = historyName ?: getString(R.string.host_history_guest)
                historyId = HostSessionHistory.start(this, shown, historyKind, false)
                viewerName = shown
                viewerControls = false
                refreshNotification()
                session.send(packet(51, byteArrayOf(1)))
                session.audioOn = true
                thread(name = "oyna-listen-send", isDaemon = true) {
                    try {
                        var checkAt = 0L
                        while (running.get() && session.audioOn && !socket.isClosed) {
                            if (SystemClock.elapsedRealtime() >= checkAt) {
                                if (settings().getBoolean(HostActivity.KEY_VIEW_ONLY, false) ||
                                    deviceCore?.trustedDevices()?.none {
                                        it.publicKey.contentEquals(key) && it.kind == DeviceKind.PERSONAL &&
                                            it.permissions.view && it.permissions.control
                                    } != false) break
                                checkAt = SystemClock.elapsedRealtime() + 1000
                            }
                            val next = queue.poll(1, java.util.concurrent.TimeUnit.SECONDS) ?: continue
                            if (!isPaused) session.send(next)
                        }
                    } catch (e: Exception) {
                        Log.i(TAG, "Listener disconnected", e)
                    } finally { runCatching { socket.close() } }
                }
                input.read() // EOF or any client data ends this one-way session.
                return
            }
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
            session.mayMark = !oneOff && session.tls != null && trustedName != null && (hello[3].toInt() and 128) == 0
            val address = socket.inetAddress.hostAddress ?: "a device"
            if (!claimSlot(session, address, takeOver = false)) {
                session.send(packet(TYPE_ACK, helloAck(STATUS_BUSY, session)))
                socket.close()
                Log.w(TAG, "rejected $peer: a viewer is already connected")
                return
            }
            if (trustedName == null) {
                // Without pairing the link is unencrypted and anyone on the
                // network could reach it, so the owner is always asked then,
                // whatever "Ask before connecting" says.
                val mustAsk = settings().getBoolean(HostActivity.KEY_ASK_CONSENT, true) || deviceCore == null
                if (mustAsk && !oneOff) {
                    val known = approvals[address]
                    val answer = known ?: askOwner(null)
                    if (answer == "refuse") {
                        session.send(packet(TYPE_ACK, helloAck(STATUS_BUSY, session)))
                        socket.close()
                        Log.w(TAG, "owner refused $peer")
                        return
                    }
                    if (known == null) approvals.allow(address, answer)
                    visitor = address
                    approvals.began(address)
                    if (answer == "watch") {
                        session.mayOnlyWatch = true
                        session.viewOnly = true
                    }
                }
            } else {
                Log.i(TAG, "trusted device $trustedName at $peer connected")
            }
            session.videoStartNs = SystemClock.elapsedRealtimeNanos()
            val wantsHevc = hevcSupported && (request.codecMask and MASK_HEVC) != 0
            val desiredMime = if (wantsHevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
            synchronized(encoderLock) {
                var needReconfigure = false
                synchronized(clientLock) {
                    // A viewer reconnecting from the same address replaces its stale session.
                    if (!claimSlot(session, address, takeOver = true, preconnect = request.wantsPreconnect)) {
                        session.send(packet(TYPE_ACK, helloAck(STATUS_BUSY, session)))
                        socket.close()
                        return
                    }
                    session.bitrateCap = request.bitrateKbps.coerceIn(1_000, MAX_BITRATE_KBPS) * 1000
                    // Start conservatively on mobile Wi-Fi so the initial keyframe + FEC burst does
                    // not saturate 2.4 GHz; ABR ramps up to session.bitrateCap when the link is clean.
                    session.currentBitrate = minOf(session.bitrateCap, 8_000_000)
                    session.resolutionPercent = 100
                    session.preconnectPaused = request.wantsPreconnect
                    if (session.preconnectPaused) {
                        runCatching { socket.soTimeout = 3_500 }
                    }
                    needReconfigure = encoder == null || desiredMime != activeCodecMime || width != baseWidth || height != baseHeight
                    if (!needReconfigure) {
                        encoder?.setParameters(Bundle().apply {
                            putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, session.currentBitrate)
                        })
                    }
                }
                // Reconfigure outside `clientLock` so the outgoing drain thread can exit cleanly.
                if (needReconfigure &&
                    !reconfigureEncoder(baseWidth, baseHeight, desiredMime, session.currentBitrate, closeViewer = false)
                ) {
                    socket.close()
                    return
                }
            }
            synchronized(clientLock) {
                if (client !== session) {
                    socket.close()
                    return
                }
                // Request the IDR while setting up transport. Holding clientLock
                // through the ACK keeps the drain thread from consuming it early.
                if (!session.preconnectPaused && !isPaused && startupFrame.current == null) {
                    requestKeyframe()
                }
                // OYN2 UDP when the viewer asks for it; TCP video otherwise or on any failure.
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
                    val sender = Oyn2Sender(
                        request.udpSession, socket.inetAddress.hostAddress ?: "", request.udpPort,
                        session.currentBitrate, DATA_SHARDS, PARITY_SHARDS, QUEUE_FRAMES, token, nonce,
                    )
                    if (sender.isOpen) {
                        sender.setMaxBitrate(session.bitrateCap)
                        sender.setAudioRedundancy(1)
                        session.audioRedundancy = 1
                        session.calmAudioReports = 0
                        if (request.wantsDelayGradient) {
                            sender.setDelayGradient(true)
                            session.delayGradient = true
                        }
                        session.sender = sender
                        session.sessionNonce = nonce
                    } else {
                        sender.close()
                    }
                }
                session.send(packet(TYPE_ACK, helloAck(STATUS_OK, session)))
                session.send(capabilitiesPacket(session))
                Log.i(
                    TAG,
                    "viewer ${request.width}x${request.height} ${if (activeCodecWire == 2.toByte()) "HEVC" else "H264"} " +
                        "${if (session.sender != null) "OYN2 UDP" else "TCP"} " +
                        "${session.bitrateCap / 1000} kbps${if (session.viewOnly) ", watch only" else ""}" +
                        (if (session.sessionNonce != null) ", per-session key" else "") +
                        (if (session.delayGradient) ", delay-gradient" else "") +
                        if (session.preconnectPaused) ", preconnect" else "",
                )
                if (!session.preconnectPaused && !isPaused) {
                    startupFrame.current?.let {
                        sendVideo(session, it)
                        session.waitingForKeyframe = false
                    }
                }
                session.ready = true
            }
            val shownName = historyName ?: getString(R.string.host_history_guest)
            historyId = runCatching {
                HostSessionHistory.start(this, shownName, historyKind, !session.viewOnly)
            }.onFailure { Log.w(TAG, "could not record the session", it) }.getOrNull()
            viewerName = shownName
            viewerControls = !session.viewOnly
            refreshNotification()
            val inputPollerStop = AtomicBoolean(false)
            val inputPoller = session.sender?.let { udpSender ->
                thread(name = "oyna-udp-input", isDaemon = true) {
                    while (!inputPollerStop.get() && running.get() && !socket.isClosed) {
                        var drained = false
                        while (!inputPollerStop.get()) {
                            val batch = udpSender.pollInput() ?: break
                            drained = true
                            val highest = handleInputBatch(session, batch)
                            if (highest >= 0L) {
                                udpSender.inputAck(highest.toInt())
                            }
                        }
                        if (!drained) {
                            try {
                                Thread.sleep(2)
                            } catch (_: InterruptedException) {
                                break
                            }
                        }
                    }
                }
            }
            try {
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
                        TYPE_INPUT_SEQ -> {
                            val highest = handleInputBatch(session, payload)
                            if (highest >= 0L) {
                                session.sender?.inputAck(highest.toInt())
                            }
                        }
                        else -> Unit // clipboard: not supported on Android hosts
                    }
                }
            } finally {
                inputPollerStop.set(true)
                inputPoller?.interrupt()
            }
        } catch (error: Exception) {
            Log.i(TAG, "client $peer ended: ${error.message}")
        } finally {
            visitor?.let(approvals::ended)
            onceTimer?.cancel()
            historyId?.let { id ->
                runCatching { HostSessionHistory.end(this, id) }
                if (synchronized(clientLock) { client === session || client == null }) {
                    viewerName = null
                    viewerControls = false
                    refreshNotification()
                }
            }
            if (onceHeld) {
                onceKey?.let { key -> runCatching { deviceCore?.endOnce(key) } }
            }
            RemoteInputService.instance?.mark(session, 35, 0)
            synchronized(clientLock) { if (client === session) client = null }
            session.audioOn = false
            if (synchronized(clientLock) { client } == null) {
                audioExecutor.execute { audio?.stop() }
            }
            session.sender?.let { sender ->
                sender.stats()?.let {
                    Log.i(
                        TAG,
                        "OYN2 sender: ${it[0]} frames, ${it[1]} packets, ${it[3]} dropped frames, " +
                            "${it[5]} retransmits, ${it[6]} send errors",
                    )
                }
                sender.close()
            }
            runCatching { socket.close() }
        }
    }

    /**
     * Takes the single viewer slot. A live session from another address keeps it.
     * With [takeOver], a stale session from the same address is closed and replaced.
     */
    private fun claimSlot(session: ClientSession, address: String, takeOver: Boolean, preconnect: Boolean = false): Boolean = synchronized(clientLock) {
        session.address = address
        val existing = client
        if (existing == null || existing.socket.isClosed) {
            if (takeOver) client = session
            return true
        }
        if (existing.address != address) return false
        // A card's still picture never ends the session someone is watching.
        if (preconnect && !existing.preconnectPaused) return false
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
        val activity = DeviceCore.activity()?.takeUnless { it.isFinishing || it.isDestroyed } ?: return PairingChoice.Reject
        val latch = java.util.concurrent.CountDownLatch(1)
        var choice: PairingChoice = PairingChoice.Reject
        val sheet = PairingSheet(activity, comparison, null) {
            choice = it
            latch.countDown()
        }
        hostPairingSheet = sheet
        sheet.show()
        if (!latch.await(120, TimeUnit.SECONDS)) {
            sheet.finish(false)
            return PairingChoice.Reject
        }
        return choice
    }

    /**
     * F5: asks the person holding the phone. A full-screen sheet when Oyna is
     * on screen, and always a heads-up notification (tapping it opens the same
     * sheet). "Allow control too" is offered only after [CONTROL_DELAY_MS]. No
     * answer within 25 seconds refuses; without the notification permission and
     * with Oyna in the background, the request is refused rather than let in unseen.
     *
     * [name] is null for a device that did not say who it is.
     */
    private fun askOwner(name: String?, isOneOff: Boolean = false): String {
        val id = consentIds.getAndIncrement()
        // Not a SynchronousQueue: an answer given while no one is waiting must not be lost.
        val queue = LinkedBlockingQueue<String>(1)
        consentAnswers[id] = queue
        val askedAt = SystemClock.elapsedRealtime()
        val label = name ?: getString(R.string.consent_someone)
        val sheet = Intent(this, ConsentActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            .setData(Uri.parse("oyna://consent-sheet/$id"))
            .putExtra(ConsentActivity.EXTRA_ID, id)
            .putExtra(ConsentActivity.EXTRA_NAME, label)
            .putExtra(ConsentActivity.EXTRA_ASKED_AT, askedAt)
            .putExtra(ConsentActivity.EXTRA_ONE_OFF, isOneOff)
        fun action(labelId: Int, answer: String): Notification.Action {
            // Android merges PendingIntents whose Intents differ only by extras, so each
            // answer needs its own data URI as well as its own request code.
            val intent = Intent(ACTION_CONSENT).setPackage(packageName)
                .setData(Uri.parse("oyna://consent/$id/$answer"))
                .putExtra(EXTRA_CONSENT_ID, id).putExtra(EXTRA_CONSENT_ANSWER, answer)
            val pending = PendingIntent.getBroadcast(
                this, id * 5 + listOf(ANSWER_CONTROL, ANSWER_WATCH, ANSWER_REFUSE, ANSWER_REMEMBER).indexOf(answer), intent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            return Notification.Action.Builder(Icon.createWithResource(this, R.drawable.ic_stat_oyna), getString(labelId), pending).build()
        }
        fun notification(withControl: Boolean): Notification {
            val open = PendingIntent.getActivity(this, id, sheet, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            return Notification.Builder(this, CONSENT_CHANNEL)
                .setContentTitle(getString(R.string.consent_title, label))
                .setContentText(getString(R.string.consent_warning))
                .setStyle(Notification.BigTextStyle().bigText(getString(R.string.consent_warning)))
                .setSmallIcon(R.drawable.ic_stat_oyna)
                .setTimeoutAfter(CONSENT_TIMEOUT_MS + 1_000)
                .setCategory(Notification.CATEGORY_MESSAGE)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setContentIntent(open)
                .setOnlyAlertOnce(true)
                .addAction(action(R.string.consent_watch, ANSWER_WATCH))
                .apply {
                    if (withControl) {
                        addAction(action(R.string.consent_control, ANSWER_CONTROL))
                        if (isOneOff) addAction(action(R.string.consent_save_device, ANSWER_REMEMBER))
                    }
                }
                .addAction(action(R.string.consent_refuse, ANSWER_REFUSE))
                .build()
        }
        val manager = getSystemService(NotificationManager::class.java)
        // Oyna on screen: show the full sheet at once. Otherwise a heads-up
        // notification, whose tap opens the same sheet.
        val visible = (DeviceCore.activity() as? androidx.lifecycle.LifecycleOwner)
            ?.lifecycle?.currentState?.isAtLeast(androidx.lifecycle.Lifecycle.State.RESUMED) == true
        val opened = visible && runCatching { startActivity(sheet) }
            .onFailure { Log.w(TAG, "consent sheet could not open", it) }.isSuccess
        if (!opened) manager.notify(CONSENT_NOTIFICATION_BASE + id, notification(withControl = false))
        return try {
            queue.poll(CONTROL_DELAY_MS, TimeUnit.MILLISECONDS) ?: run {
                if (!opened && consentAnswers.containsKey(id)) {
                    manager.notify(CONSENT_NOTIFICATION_BASE + id, notification(withControl = true))
                }
                queue.poll(CONSENT_TIMEOUT_MS - CONTROL_DELAY_MS, TimeUnit.MILLISECONDS)
            } ?: ANSWER_REFUSE
        } finally {
            consentAnswers.remove(id)
            manager.cancel(CONSENT_NOTIFICATION_BASE + id)
        }
    }

    private fun handleControl(session: ClientSession, payload: ByteArray) {
        if (payload.isEmpty()) return
        val value = if (payload.size >= 5) ByteBuffer.wrap(payload).getInt(1) else 0
        when (payload[0].toInt()) {
            in 33..35 -> {
                val kind = payload[0].toInt()
                if (payload.size != 5 || !session.ready || !session.mayMark || session.preconnectPaused ||
                    !session.canControl() || !settings().getBoolean(HostActivity.KEY_MARKS, true)) return
                val now = SystemClock.elapsedRealtime()
                if (kind == 34 && (now - session.markStart > 10_000 || session.markStart == 0L)) return
                if (now - session.lastMark < 8 && kind != 35) return
                session.lastMark = now
                if (kind == 33) session.markStart = now
                if (kind == 35) session.markStart = 0L
                RemoteInputService.instance?.mark(session, kind, value)
            }
            CONTROL_KEYFRAME -> requestKeyframe()
            CONTROL_CAPABILITIES -> session.send(capabilitiesPacket(session))
            CONTROL_AUDIO -> {
                // 2 = Opus, only offered over OYN2 UDP; anything else turns audio off.
                // Run AudioRecord + MediaCodec start/stop off the TCP control thread so
                // 200-350 ms audio spin-up never stalls pings, NACKs, or ABR feedback.
                val wantOpus = value == 2 && session.sender != null && audio?.available == true
                session.audioOn = wantOpus
                audioExecutor.execute {
                    if (wantOpus && session.audioOn && running.get()) {
                        audio?.start()
                    } else if (synchronized(clientLock) { client?.audioOn != true }) {
                        audio?.stop()
                    }
                }
                Log.i(TAG, "viewer audio: ${if (wantOpus) "Opus over UDP" else "off"}")
            }
            CONTROL_THUMBNAIL -> {
                // One still for a device card: send a keyframe and stay paused.
                val now = SystemClock.elapsedRealtime()
                if (!session.preconnectPaused || !session.mayFetchThumbnail || !session.canControl() ||
                    (session.lastThumbnailAtMs != 0L && now - session.lastThumbnailAtMs < THUMBNAIL_INTERVAL_MS)
                ) {
                    return
                }
                session.lastThumbnailAtMs = now
                val sent = synchronized(clientLock) {
                    startupFrame.preview?.let { sendVideo(session, it); true } ?: false
                }
                if (!sent) session.thumbnailPending = true
                requestKeyframe()
                Log.i(TAG, "device-card picture ${if (sent) "sent" else "follows the next keyframe"}")
            }
            CONTROL_ACTIVATE -> {
                if (session.preconnectPaused) {
                    runCatching { session.socket.soTimeout = 0 }
                    synchronized(clientLock) {
                        if (client !== session) return
                        session.videoStartNs = SystemClock.elapsedRealtimeNanos()
                        session.preconnectPaused = false
                        session.thumbnailPending = false
                        if (!isPaused) {
                            startupFrame.preview?.let { sendVideo(session, it) }
                            session.waitingForKeyframe = startupFrame.current == null
                            if (session.waitingForKeyframe) requestKeyframe()
                        }
                    }
                    Log.i(TAG, "activated preconnected session")
                }
            }
        }
    }

    private fun handleMouse(session: ClientSession, payload: ByteArray) {
        if (!session.canControl() || payload.size < 12) {
            Log.d(TAG, "mouse dropped: canControl=${session.canControl()} viewOnly=${session.viewOnly}")
            return
        }
        val service = RemoteInputService.instance
        if (service == null) {
            Log.w(TAG, "mouse dropped: RemoteInputService.instance is null (accessibility disabled?)")
            return
        }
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

    /**
     * Parses a sequenced `InputBatch` payload (`TYPE_INPUT_SEQ` over TCP or
     * authenticated UDP uplink) and returns the highest sequence applied, or -1.
     */
    private fun handleInputBatch(session: ClientSession, payload: ByteArray): Long {
        if (payload.isEmpty()) return -1L
        val count = payload[0].toInt() and 0xFF
        if (count == 0) return -1L
        val b = ByteBuffer.wrap(payload)
        var offset = 1
        var highest = -1L
        val service = RemoteInputService.instance
        val canControl = session.canControl()
        synchronized(session.inputLock) {
            for (i in 0 until count) {
                if (offset + 5 > payload.size) break
                val seq = b.getInt(offset).toLong() and 0xFFFFFFFFL
                val kind = payload[offset + 4].toInt() and 0xFF
                offset += 5
                val bodyLen = when (kind) {
                    0 -> 6 // pointer: stream_id u8, x u16, y u16, buttons u8
                    1 -> 3 // button: stream_id u8, button u8, down u8
                    2 -> 6 // scroll: stream_id u8, dx i16, dy i16, precise u8
                    3 -> 7 // key: keysym u32, hid_usage u16, down u8
                    4 -> 10 // relative: stream_id u8, total_dx i32, total_dy i32, buttons u8
                    else -> break
                }
                if (offset + bodyLen > payload.size) break
                val isNew = session.lastInputSeq < 0L ||
                    (((seq - session.lastInputSeq) and 0xFFFFFFFFL) in 1L..0x7FFFFFFFL)
                if (isNew) {
                    session.lastInputSeq = seq
                    highest = seq
                    if (canControl && service != null) {
                        when (kind) {
                            0 -> {
                                val x = b.getShort(offset + 1).toInt() and 0xFFFF
                                val y = b.getShort(offset + 3).toInt() and 0xFFFF
                                val buttons = payload[offset + 5].toInt() and 0xFF
                                session.lastPointerX = x
                                session.lastPointerY = y
                                session.lastPointerButtons = buttons
                                service.pointer(x, y, buttons, 0, 0, width, height)
                            }
                            1 -> {
                                val button = (payload[offset + 1].toInt() and 0xFF).coerceIn(0, 7)
                                val down = payload[offset + 2].toInt() != 0
                                val bit = 1 shl button
                                session.lastPointerButtons = if (down) {
                                    session.lastPointerButtons or bit
                                } else {
                                    session.lastPointerButtons and bit.inv()
                                }
                                service.pointer(
                                    session.lastPointerX,
                                    session.lastPointerY,
                                    session.lastPointerButtons,
                                    if (down) 1 else 2,
                                    0,
                                    width,
                                    height,
                                )
                            }
                            2 -> {
                                val dy = b.getShort(offset + 3).toInt()
                                service.pointer(
                                    session.lastPointerX,
                                    session.lastPointerY,
                                    session.lastPointerButtons,
                                    3,
                                    dy,
                                    width,
                                    height,
                                )
                            }
                            3 -> {
                                val keysym = b.getInt(offset).toLong() and 0xFFFFFFFFL
                                val down = payload[offset + 6].toInt() != 0
                                service.key(down, keysym)
                            }
                        }
                    }
                }
                offset += bodyLen
            }
        }
        return highest
    }

    private fun capabilitiesPacket(session: ClientSession? = null): ByteArray {
        val hasAudio = audio?.available == true
        val udpInputJson = if (session?.sender != null && mediaToken(session) != null) {
            ""","udpInput":{"version":1}"""
        } else {
            ""
        }
        val json = """{"version":1,"audio":$hasAudio,"audioCodecs":${if (hasAudio) "[\"opus\"]" else "[]"},""" +
            """"clipboard":false,"displays":[{"id":0,"name":"Phone","width":$width,"height":$height}],""" +
            """"frameRateControl":false,"heartbeat":true$udpInputJson}"""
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
        val received = b.getInt(0)
        val lost = b.getInt(4)
        val totalAudioWindow = received.toLong() + lost.toLong()
        if (totalAudioWindow >= 20L) {
            val lossPct = lost * 100.0 / totalAudioWindow
            val wantedRedundancy = when {
                lossPct >= 5.0 -> 3
                lossPct >= 2.0 -> 2
                lossPct >= 0.5 -> 1
                else -> 0
            }
            if (wantedRedundancy > session.audioRedundancy) {
                session.audioRedundancy = wantedRedundancy
                session.calmAudioReports = 0
                sender.setAudioRedundancy(wantedRedundancy)
            } else if (wantedRedundancy < session.audioRedundancy) {
                session.calmAudioReports += 1
                if (session.calmAudioReports >= 8) {
                    session.audioRedundancy -= 1
                    session.calmAudioReports = 0
                    sender.setAudioRedundancy(session.audioRedundancy)
                }
            } else {
                session.calmAudioReports = 0
            }
        }
        val delayGradientUs = if (payload.size >= 32) b.getInt(28) else 0
        val decision = sender.feedback(
            received, lost, b.getInt(8), b.getInt(12), b.getInt(16), b.getInt(20),
            b.getShort(24).toInt() and 0xFFFF, b.getShort(26).toInt() and 0xFFFF,
            delayGradientUs,
        ) ?: return
        if (!decision.changed) return
        val target = decision.bitrateBps.coerceIn(1_000_000, session.bitrateCap)
        if (target != session.currentBitrate) {
            session.currentBitrate = target
            encoder?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, target) })
            sender.setBitrate(target)
            Log.i(TAG, "ABR: ${target / 1000} kbps (parity ${decision.parityShards}, res ${decision.resolutionPercent}%)")
        }
        val resPct = decision.resolutionPercent.coerceIn(50, 100)
        val nowNs = SystemClock.elapsedRealtimeNanos()
        if (resPct != session.resolutionPercent &&
            baseWidth > 0 && baseHeight > 0 &&
            nowNs - session.lastResolutionChangeAtNs >= 5_000_000_000L &&
            reconfiguring.compareAndSet(false, true)
        ) {
            fun target() = Pair(
                ((baseWidth * resPct) / 100).coerceAtLeast(320) and 15.inv(),
                ((baseHeight * resPct) / 100).coerceAtLeast(240) and 15.inv(),
            )
            if (target() != Pair(width, height)) {
                session.resolutionPercent = resPct
                session.lastResolutionChangeAtNs = nowNs
                val bitrate = session.currentBitrate
                encoderExecutor.execute {
                    try {
                        // Measured now: the phone can have turned since.
                        val (targetW, targetH) = target()
                        if (running.get() && reconfigureEncoder(targetW, targetH, null, bitrate, closeViewer = false)) {
                            requestKeyframe()
                            Log.i(TAG, "ABR resolution: ${targetW}x$targetH ($resPct%)")
                        }
                    } finally {
                        reconfiguring.set(false)
                    }
                }
            } else {
                reconfiguring.set(false)
            }
        }
    }

    private fun drainEncoder(codec: MediaCodec) {
        runCatching { android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY) }
        val info = MediaCodec.BufferInfo()
        var outputs = 0
        var keyframes = 0
        var bytesOut = 0L
        var lastLog = SystemClock.elapsedRealtime()
        try {
            while (running.get() && codec === encoder) {
                if (SystemClock.elapsedRealtime() - lastLog >= 10_000) {
                    val now = SystemClock.elapsedRealtime()
                    // frames, packets, bytes, dropped frames, dropped packets, resent, send errors
                    val sent = synchronized(clientLock) { client?.sender?.stats() }
                    Log.i(
                        TAG,
                        "encoder output: $outputs frames, $keyframes keyframes, ${bytesOut * 8 / (now - lastLog)} kbps, " +
                            "viewer=${client != null}, dropped=${sent?.get(3)}, resent=${sent?.get(5)}",
                    )
                    lastLog = now
                    bytesOut = 0
                }
                val index = try {
                    codec.dequeueOutputBuffer(info, 25_000)
                } catch (error: Exception) {
                    if (running.get() && codec === encoder) Log.w(TAG, "encoder stopped", error)
                    return
                }
                if (index < 0) continue
                try {
                    val buffer = codec.getOutputBuffer(index)
                    if (buffer != null && info.size > 0) {
                        buffer.position(info.offset)
                        buffer.limit(info.offset + info.size)
                        val bytes = ByteArray(info.size)
                        buffer.get(bytes)
                        if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                            synchronized(clientLock) { if (codec === encoder) codecConfig = bytes }
                        } else {
                            val keyframe = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                            outputs++
                            bytesOut += bytes.size
                            if (keyframe) keyframes++
                            val sendHostUs = SystemClock.elapsedRealtimeNanos() / 1000
                            val nowMonoUs = System.nanoTime() / 1000
                            // SurfaceFlinger stamps VirtualDisplay buffers in CLOCK_MONOTONIC
                            // (or CLOCK_BOOTTIME on some OEMs); pick whichever matches within 250 ms.
                            val monoDelta = nowMonoUs - info.presentationTimeUs
                            val bootDelta = sendHostUs - info.presentationTimeUs
                            val encodeUs = when {
                                monoDelta in 0L..250_000L -> monoDelta
                                bootDelta in 0L..250_000L -> bootDelta
                                else -> 0L
                            }
                            val ptsUs = (sendHostUs - streamStartUs).coerceAtLeast(0)
                            deliver(codec, bytes, keyframe, ptsUs, sendHostUs, encodeUs)
                        }
                    }
                    codec.releaseOutputBuffer(index, false)
                } catch (error: IllegalStateException) {
                    if (running.get() && codec === encoder) Log.w(TAG, "encoder stopped", error)
                    return
                }
            }
        } catch (error: IllegalStateException) {
            if (running.get() && codec === encoder) Log.w(TAG, "encoder stopped", error)
            return
        } finally {
            runCatching { codec.stop() }
            runCatching { codec.release() }
        }
    }

    private fun deliver(
        codec: MediaCodec,
        frame: ByteArray,
        keyframe: Boolean,
        ptsUs: Long,
        sendHostUs: Long,
        encodeUs: Long,
    ) {
        // Paused: viewers keep the last picture; nothing new leaves the phone.
        if (isPaused) return
        var timingSession: ClientSession? = null
        synchronized(clientLock) {
            if (isPaused || codec !== encoder) return
            if (!keyframe) {
                startupFrame.delta()
                if (startupFrame.preview == null) return
            }
            val withConfig = if (keyframe && !startsWithParameterSets(frame)) (codecConfig ?: ByteArray(0)) + frame else frame
            val entry = Frame(withConfig, ptsUs, keyframe)
            if (keyframe) startupFrame.keyframe(entry)
            val session = client ?: return
            if (session.ready && session.preconnectPaused && keyframe && session.thumbnailPending) {
                session.thumbnailPending = false
                sendVideo(session, entry)
                return
            }
            if (!session.ready || session.preconnectPaused) return
            if (session.waitingForKeyframe && !keyframe) return
            session.waitingForKeyframe = false
            sendVideo(session, entry)
            if (session.sender != null &&
                (session.lastTimingUs == 0L || sendHostUs - session.lastTimingUs >= 500_000L)
            ) {
                session.lastTimingUs = sendHostUs
                timingSession = session
            }
        }
        timingSession?.let { session ->
            val captureHostUs = (sendHostUs - encodeUs).coerceAtLeast(0L)
            val payload = ByteBuffer.allocate(24)
            payload.putInt((ptsUs and 0xFFFFFFFFL).toInt())
            payload.putLong(captureHostUs)
            payload.putLong(sendHostUs)
            payload.putInt(encodeUs.coerceIn(0L, Int.MAX_VALUE.toLong()).toInt())
            runCatching { session.send(packet(TYPE_TIMING, payload.array())) }
        }
    }

    private fun sendVideo(session: ClientSession, frame: Frame) {
        if (frame.keyframe && !session.preconnectPaused && session.videoStartNs != 0L) {
            val elapsedUs = (SystemClock.elapsedRealtimeNanos() - session.videoStartNs) / 1_000
            session.videoStartNs = 0L
            Log.i(TAG, "oyna_host_startup video_to_keyframe_us=$elapsedUs codec=$activeCodecWire")
        }
        val sender = session.sender
        if (sender != null) {
            // The network is behind, and nothing can be decoded before a new
            // keyframe. The viewer's own request may be stuck on the same link.
            val refused = sender.sendFrame(frame.data, frame.ptsUs, frame.keyframe) == 1
            val now = SystemClock.elapsedRealtime()
            if (refused && now - session.lastCatchUpAtMs >= CATCH_UP_INTERVAL_MS) {
                session.lastCatchUpAtMs = now
                requestKeyframe()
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
        ack.put(activeCodecWire)
        ack.putShort(width.toShort()).putShort(height.toShort()).putShort(activeFps.toShort())
        ack.putInt(0) // display id
        ack.putFloat(width.toFloat()).putFloat(height.toFloat())
        ack.put(if (sender != null) 1 else 0) // transport: 1 = OYN2 UDP
        ack.put(0) // pointer coordinates are video pixels
        ack.putShort((sender?.localPort ?: 0).toShort())
        var flags = if (sender != null && mediaToken(session) != null) UPLINK_NACK else 0
        if (nonce != null) flags = flags or SESSION_KEYS
        if (session.delayGradient) flags = flags or ACK_DELAY_GRADIENT
        ack.put(flags.toByte())
        if (nonce != null) ack.put(nonce)
        return ack.array()
    }

    override fun onDestroy() {
        isSharing = false
        isPaused = false
        viewerName = null
        viewerControls = false
        running.set(false)
        releaseWifiLock()
        runCatching { broadcastSocket?.close() }
        settings().unregisterOnSharedPreferenceChangeListener(viewOnlyListener)
        runCatching { getSystemService(DisplayManager::class.java).unregisterDisplayListener(displayListener) }
        runCatching { unregisterReceiver(consentReceiver) }
        runCatching { nsdListener?.let { nsd?.unregisterService(it) } }
        runCatching { server?.close() }
        synchronized(clientLock) { client?.let { runCatching { it.socket.close() } } }
        val currentDrain = drainThread
        encoder = null
        runCatching { currentDrain?.join(350) }
        encoderExecutor.shutdownNow()
        audioExecutor.shutdownNow()
        audio?.stop()
        runCatching { display?.release() }
        runCatching { projection?.stop() }
        Log.i(TAG, "screen host stopped")
        UniversalClipboard.sharing(false)
        super.onDestroy()
    }

    private class ClientSession(
        val socket: Socket,
        private val out: OutputStream,
    ) {
        @Volatile var listenQueue: java.util.concurrent.ArrayBlockingQueue<ByteArray>? = null
        @Volatile var ready = false
        @Volatile var viewOnly = false
        /** The owner's answer or the device's own permission: no option may lift it. */
        @Volatile var mayOnlyWatch = false
        /** One-off control becomes available after this uptime; 0 means now. */
        @Volatile var controlAt = 0L

        fun canControl(): Boolean =
            !viewOnly && !isPaused && (controlAt == 0L || SystemClock.elapsedRealtime() >= controlAt)
        @Volatile var audioOn = false
        @Volatile var address = ""
        var sender: Oyn2Sender? = null
        /** The core TLS session for a trusted or one-off connection. */
        var tls: TlsSession? = null
        /** Exporters for the media key of a core TLS session. */
        var mediaSecret: ByteArray? = null
        var mediaNonce: ByteArray? = null

        /** Per-session key nonce sent in the ack, or null when media uses the token-only key. */
        var sessionNonce: ByteArray? = null
        var bitrateCap = BITRATE
        var currentBitrate = BITRATE
        var resolutionPercent = 100
        var delayGradient = false
        @Volatile var preconnectPaused = false
        var waitingForKeyframe = true
        var videoStartNs = 0L
        /** One of the person's own devices: may ask for a device-card picture. */
        @Volatile var mayFetchThumbnail = false
        @Volatile var mayMark = false
        var lastMark = 0L
        var markStart = 0L
        /** A picture was asked for before any keyframe existed. */
        @Volatile var thumbnailPending = false
        var lastThumbnailAtMs = 0L
        var lastResolutionChangeAtNs = 0L
        var lastCatchUpAtMs = 0L
        var lastTimingUs = 0L
        var audioRedundancy = 1
        var calmAudioReports = 0
        var lastInputSeq = -1L
        var lastPointerX = 0
        var lastPointerY = 0
        var lastPointerButtons = 0
        val inputLock = Any()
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
        /** The viewer supports delay-gradient congestion control (hello flags bit 5). */
        val wantsDelayGradient: Boolean,
        /** The viewer opened a speculative pre-connect standby session (hello flags bit 6). */
        val wantsPreconnect: Boolean,
        /** Bitmask of codecs the viewer can hardware-decode (bit 0=H264, bit 1=HEVC). */
        val codecMask: Int,
    ) {
        companion object {
            fun parse(payload: ByteArray): HelloRequest? {
                if (payload.size < 14) return null
                val b = ByteBuffer.wrap(payload)
                val codecByte = payload[2].toInt() and 0xFF
                val flags = payload[3].toInt() and 0xFF
                var port: Int? = null
                var session: Int? = null
                val hasUdp = (flags and 0x02) != 0
                if (hasUdp) {
                    if (payload.size < 21) return null
                    port = b.getShort(15).toInt() and 0xFFFF
                    session = b.getInt(17)
                    if (port == 0 || session == 0) { port = null; session = null }
                }
                val maskOffset = if (hasUdp) 21 else 15
                val codecMask = if (payload.size > maskOffset) {
                    payload[maskOffset].toInt() and 0xFF
                } else if (codecByte in 1..3) {
                    1 shl (codecByte - 1)
                } else {
                    1
                }
                return HelloRequest(
                    b.getShort(0).toInt() and 0xFFFF, b.getShort(4).toInt() and 0xFFFF,
                    b.getShort(6).toInt() and 0xFFFF, b.getInt(10), port, session,
                    flags and 0x04 != 0,
                    flags and 0x20 != 0,
                    flags and 0x40 != 0,
                    codecMask,
                )
            }
        }
    }

    private fun startsWithParameterSets(frame: ByteArray): Boolean {
        // Annex-B start code (3 or 4 bytes) followed by H.264 SPS (7) or HEVC VPS (32).
        val offset = if (frame.size > 4 && frame[2] == 1.toByte()) 3 else 4
        if (frame.size <= offset) return false
        val header = frame[offset].toInt()
        return if (activeCodecWire == 2.toByte()) {
            ((header shr 1) and 0x3F) == 32
        } else {
            (header and 0x1F) == 7
        }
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
        if (header[4].toInt() == 51) require(length == 1 && header[5].toInt() == 0)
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
        /** True while viewers see a frozen picture (F10 Pause). */
        @Volatile var isPaused = false
            private set
        /** Who is on this screen now, for the notification and This phone; null when no one is. */
        @Volatile var viewerName: String? = null
            private set
        @Volatile var viewerControls = false
            private set
        /** How long an answer outlives the visit it was given for. */
        private const val VISIT_GRACE_MS = 2 * 60_000L
        const val ACTION_STOP = "oyna.abugeek.mobile.STOP_HOST"
        const val ACTION_PAUSE = "oyna.abugeek.mobile.PAUSE_HOST"
        const val ACTION_RESUME = "oyna.abugeek.mobile.RESUME_HOST"
        const val ANSWER_WATCH = "watch"
        const val ANSWER_CONTROL = "control"
        const val ANSWER_REMEMBER = "remember"
        const val ANSWER_REFUSE = "refuse"
        /** "Allow control too" appears this long after the request (F5). */
        const val CONTROL_DELAY_MS = 10_000L
        private const val CONSENT_TIMEOUT_MS = 25_000L
        private val consentAnswers = ConcurrentHashMap<Int, LinkedBlockingQueue<String>>()

        fun isConsentPending(id: Int) = consentAnswers.containsKey(id)

        /** Delivers an answer from the consent sheet or a notification action. */
        fun answerConsent(context: Context, id: Int, answer: String) {
            val taken = consentAnswers[id]?.offer(answer) == true
            Log.i(TAG, "consent $id answered $answer${if (taken) "" else " (too late)"}")
            context.getSystemService(NotificationManager::class.java).cancel(CONSENT_NOTIFICATION_BASE + id)
        }
        const val EXTRA_RESULT_CODE = "resultCode"
        const val EXTRA_RESULT_DATA = "resultData"
        private const val ACTION_CONSENT = "oyna.abugeek.mobile.CONSENT"
        private const val EXTRA_CONSENT_ID = "consentId"
        private const val EXTRA_CONSENT_ANSWER = "consentAnswer"
        private const val TAG = "OynaHost"
        private const val CHANNEL = "screen-host"
        private const val CONSENT_CHANNEL = "viewer-requests"
        private const val NOTIFICATION_ID = 41
        private const val CONSENT_NOTIFICATION_BASE = 100
        private const val PORT = RememberedDevices.DEFAULT_PORT
        private const val FPS = 60
        private const val BITRATE = 12_000_000
        private const val MAX_LONG_SIDE = 1920
        private const val MAX_PAYLOAD = 1 shl 20
        private val MAGIC = byteArrayOf('O'.code.toByte(), 'Y'.code.toByte(), 'N'.code.toByte(), '1'.code.toByte())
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
        private const val TYPE_INPUT_SEQ = 28
        private const val CONTROL_KEYFRAME = 1

        /** Hello-ack flag: media is sealed with a per-session key (the 16-byte nonce follows). */
        private const val SESSION_KEYS = 0x02
        private const val ACK_DELAY_GRADIENT = 0x04
        private const val MASK_HEVC = 0x02
        private const val DISCOVERY_PORT = NearbyDiscovery.DISCOVERY_PORT
        private const val PROBE_MAGIC = "OYNA_PROBE_V1"
        private const val PROBE_RESPONSE_PREFIX = "OYNA_RESP_V1:"
        private const val SESSION_NONCE_LEN = 16
        private const val CONTROL_CAPABILITIES = 20
        private const val CONTROL_AUDIO = 21
        // OYN1 control 27 (`docs/design/oyn1-wire.md`); 29 is SET_DISPLAY.
        private const val CONTROL_ACTIVATE = 27
        private const val CONTROL_THUMBNAIL = 30
        private const val THUMBNAIL_INTERVAL_MS = 2_000L
        private const val STATUS_OK = 0
        private const val STATUS_BUSY = 1
        private const val STATUS_BAD_REQUEST = 3
        private const val UPLINK_NACK = 1
        private const val DATA_SHARDS = 10
        private const val PARITY_SHARDS = 2
        private const val QUEUE_FRAMES = 16
        private const val CATCH_UP_INTERVAL_MS = 250L
        private const val MAX_BITRATE_KBPS = 8_000
    }
}
