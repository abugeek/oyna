package oyna.abugeek.mobile

import android.content.ClipData
import android.content.ClipboardManager
import android.app.DownloadManager
import android.content.Intent
import android.content.Context
import android.graphics.Color
import android.graphics.SurfaceTexture
import android.hardware.display.DisplayManager
import android.media.MediaCodec
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.os.SystemClock
import android.text.InputType
import android.util.Log
import android.view.Display
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.TextureView
import android.view.View
import android.view.WindowManager
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.enableEdgeToEdge
import androidx.appcompat.widget.AppCompatEditText as EditText
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.core.view.doOnPreDraw
import androidx.lifecycle.lifecycleScope
import java.util.Locale
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.oyna_viewer_ffi.PhoneFileReceiver
import uniffi.oyna_viewer_ffi.PhoneFilesRefusal
import uniffi.oyna_viewer_ffi.PhoneReceiveEvent
import uniffi.oyna_viewer_ffi.LinkGradeFfi
import uniffi.oyna_viewer_ffi.LinkHealthHandle
import uniffi.oyna_viewer_ffi.ModePolicyHandle
import uniffi.oyna_viewer_ffi.ModeSourceFfi
import uniffi.oyna_viewer_ffi.OrientationFfi
import uniffi.oyna_viewer_ffi.SessionModeFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle

internal val StreamClient.HostFeatures.canUseClipboard: Boolean get() = clipboard && !viewOnly

/**
 * Full-screen Android presenter with Compose controls, a native surface, a MediaCodec
 * decoder, and an IME bridge for remote text input.
 */
class MainActivity : ComponentActivity() {
    private lateinit var root: FrameLayout
    private lateinit var openingCurtain: View
    private var controlsMounted = false
    private val mountControls = Runnable {
        if (!controlsMounted && !isFinishing && !isDestroyed) {
            controlsMounted = true
            traceStartup("Oyna.controls") {
                mountTouchPad()
                root.addView(androidx.compose.ui.platform.ComposeView(this).apply {
                    setContent { MaterialTheme(colorScheme = darkColorScheme()) { SessionOverlay() } }
                })
            }
        }
    }
    private val openingTimeout = Runnable {
        // Allow a single grace period only when a picture has arrived.
        // If the decoder stalls the next callback mounts unconditionally.
        if (!controlsMounted && surfaceView is SurfaceView && startup.pictureInFlight(System.nanoTime())) {
            root.postDelayed(mountControls, 80)
        } else {
            mountControls.run()
        }
    }
    /** What the person calls the other device; never its address (§3). */
    private var deviceName by mutableStateOf("")
    private var serviceName: String? = null
    private var addAttempted = false
    /** Technical details on (N6): protocol status, quality and pairing controls. */
    private var developer = false
    private val showUnreachable = Runnable {
        if (!developer && client?.phase?.value == StreamClient.Phase.RECONNECTING) {
            statusText = getString(R.string.session_unreachable, deviceName)
        }
    }
    private val hideStatus = Runnable { if (!developer) statusVisible = false }
    private val autoHideControls = Runnable {
        if (client?.phase?.value == StreamClient.Phase.LIVE && !editingPad && !menuOpen && !trackpadShowing()) {
            showControls(false)
        }
    }
    private var ink: InkView? = null
    private var lastMark = 0L
    private fun toggleDrawing() {
        ink?.let {
            it.clear()
            videoContainer.removeView(it)
            ink = null
            client?.drawMark(35, 0)
            bumpControlsAutoHide()
            return
        }
        releasePointerCapture("drawing")
        hideKeyboard()
        ink = InkView(this).also { videoContainer.addView(it, FrameLayout.LayoutParams(-1, -1)) }
        showControls(true)
    }

    private lateinit var videoContainer: FrameLayout
    private lateinit var surfaceView: View
    private var linkColor by mutableIntStateOf(0xFFFF9F0A.toInt())
    /** One word for the picture's quality; null until there is a live picture. */
    private var linkWord by mutableStateOf<String?>(null)
    private var zoomLabel by mutableStateOf<String?>(null)
    private var statusText by mutableStateOf("")
    private var statusVisible by mutableStateOf(true)
    private var fileLabel by mutableStateOf<String?>(null)
    private var fileDescription by mutableStateOf<String?>(null)
    private lateinit var files: PhoneFileTransfer
    private val pickFiles = registerForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris ->
        // The picker covers this screen, which ends the session. The files wait
        // for the next one, which starts as soon as this screen is back.
        if (uris.isNotEmpty()) pendingFiles = uris
        // Opened from a device card only to send files, and none were picked.
        else if (intent.getBooleanExtra("sendFiles", false) && !hasBeenLive) finish()
    }
    private var pendingFiles: List<android.net.Uri> = emptyList()
    private var hasBeenLive = false
    private var statsVisible by mutableStateOf(false)
    private var statsText by mutableStateOf("waiting for stream...")
    private var modeLabel by mutableStateOf<String?>(null)
    private var gameAvailable by mutableStateOf(false)
    /** The host ignores this device's input, so the controls for it are hidden. */
    private var watchOnly by mutableStateOf(false)
    private var captured by mutableStateOf(false)
    private var keysVisible by mutableStateOf(false)
    private lateinit var touchPad: TouchPadOverlay
    private var controlsVisible by mutableStateOf(true)
    private var menuOpen = false
    /** The rows of the open More sheet; null while it is closed. */
    private var moreItems by mutableStateOf<List<MoreItem>?>(null)
    private class MoreItem(val title: String, val value: String? = null, val action: () -> Unit)
    private var audioRoute = AudioOutputRoute.THIS_DEVICE
    private var scaleMode = DisplayScaleMode.FIT
    private var zoomScale = SessionViewport.MIN_ZOOM
    private var panX = 0f
    private var panY = 0f
    private var appliedTotalScale = 1.0f
    private var appliedPanX = 0f
    private var appliedPanY = 0f

    /** The layout the overlay draws, so the editor's changes can be stored. */
    private var touchLayout: TouchLayoutHandle? = null

    /** Whether the on-screen gamepad is being arranged (plan 06 M4). */
    private var editingPad by mutableStateOf(false)

    private val pointerCapture = PointerCapture()
    private var keyboardInput: RemoteEditText? = null
    private val keyRow = RemoteKeys { down, keysym -> client?.sendKey(down, keysym) }
    private var audioPlayer: AudioPlayer? = null
    private var clipboardDialog: OynaDialog? = null
    private var clipboardFetch: Job? = null
        set(value) {
            field?.cancel()
            field = value
        }

    /**
     * Automatic clipboard sync with the person's own computer. [lastSyncedText]
     * is the text both sides last agreed on, so a copy is never echoed back;
     * [syncStartPending] is true until the first text of a session decides
     * which side's clipboard wins (see [onSyncedClipboard]).
     */
    private var lastSyncedText: String? = null
    private var lastSyncedAt = 0L
    private var syncStartPending = false
    private val clipboardListener = ClipboardManager.OnPrimaryClipChangedListener { pushClipboardIfChanged() }

    /** Files the computer sends: what the row under the session bar shows. */
    private var incomingActive = false
    private var incomingSavedRow = false
    private var incomingTitle = ""

    private val surface = MutableStateFlow<Surface?>(null)
    private var resumedForVideo = false

    @Volatile
    private var streamWidth = 2560

    @Volatile
    private var streamHeight = 1440

    @Volatile
    private var inputWidth = 2560

    @Volatile
    private var inputHeight = 1440

    private var host = DEFAULT_HOST
    private var port = DEFAULT_PORT
    private var udp = true
    private var quality = StreamQuality()
    private var pairingCode: String? = null
    private var wifiLock: java.io.Closeable? = null
    private var telemetry: StreamTelemetry? = null
    /** How the link feels, graded in Rust so every app agrees. One per session. */
    private var linkHealth: LinkHealthHandle? = null
    @Volatile private var linkGrade = LinkGradeFfi.GOOD
    private var playbackClock: PlaybackClock? = null
    private var lastVideoSize: StreamClient.VideoSize? = null
    private var currentHostFps = 0
    private var policy: StreamPolicy? = null
    private var policyStartMode: PolicyMode? = null
    private var policyTargetFps = 0
    private var policyTargetBitrateKbps = 0
    private var policyHud = ""
    private var avHud = ""
    private var vsyncAligner: VsyncAligner? = null
    private var latencyProbe: LatencyProbe? = null
    private var client: StreamClient? = null
    private var openingDecoder: OpeningDecoder<MediaCodec>? = null
    private var openingClient: Pair<StreamClient, StreamTelemetry>? = null
    private var pads: ControllerInput? = null
    private val modePolicy by lazy(LazyThreadSafetyMode.NONE) { ModePolicyHandle() }
    private var mode by mutableStateOf(SessionModeFfi.DESK)
    private var modePinned = false
    private var modeClock: Job? = null
    private var modeChipJob: Job? = null
    private var decoder: VideoDecoder? = null
    private var sessionJob: Job? = null
    private var sessionStarted = false
    private lateinit var startup: FirstFrameTrace
    internal val awaitingFirstPicture: Boolean get() = !::startup.isInitialized || startup.pending
    private var gamepadJob: Job? = null
    private var gamepadX = 0f
    private var gamepadY = 0f
    private var gamepadScroll = 0f
    private var lastGamepadScrollAt = 0L

    private var scrolling = false
    private var swallowUntilUp = false
    private var scrollLastY = 0f
    private var scrollAccum = 0f
    private var twoFingerMode = TwoFingerMode.NONE
    private var twoFingerStartSpan = 0f
    private var twoFingerLastSpan = 0f
    private var twoFingerStartY = 0f
    private var twoFingerLastX = 0f
    private var twoFingerLastY = 0f
    private var threeFingerDown = false
    private var threeFingerDownAtMs = 0L
    private var threeFingerStartX = 0f
    private var threeFingerStartY = 0f
    private var threeFingerMoved = false

    private enum class TwoFingerMode { NONE, UNDECIDED, SCROLL, ZOOM_PAN }

    private var relativeMode by mutableStateOf(false)
    /** One finger moves the pointer, tap clicks, two-finger tap right-clicks. */
    private var trackpadMode by mutableStateOf(false)
    private val trackpad by lazy { TrackpadGestures(slopPx = 8.px.toFloat()) }
    private var trackpadButtons = 0
    private var trackpadRemainderX = 0f
    private var trackpadRemainderY = 0f
    private var twoFingerDownAtMs = 0L
    private var relativeDown = false
    private var relativeLastX = 0f
    private var relativeLastY = 0f
    private var relativeRemainderX = 0f
    private var relativeRemainderY = 0f
    private var lastPointerX = 0
    private var lastPointerY = 0
    private var pointerKnown = false
    private var pendingMousePress = false
    private var pendingMouseButtons = 0
    private var gamepadButtons = 0
    private var mouseLastX = 0f
    private var mouseLastY = 0f

    @Volatile
    private var networkKey: String? = null

    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
            val transports = buildString {
                if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) append('w')
                if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) append('c')
                if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) append('e')
                if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) append('v')
            }
            noteNetwork("${network.networkHandle}:$transports")
        }

        override fun onLost(network: Network) {
            // A late callback for the previous route must not tear down its replacement.
            if (networkKey?.startsWith("${network.networkHandle}:") == true) {
                noteNetwork(null)
            }
        }
    }

    /**
     * Android may move the default route between Wi-Fi, cellular, and VPN
     * without closing the existing TCP socket. Force a fresh handshake so the
     * host learns the new source address for its connected UDP socket.
     */
    private fun noteNetwork(key: String?) {
        val previous = networkKey
        networkKey = key
        if (previous != null && previous != key) {
            client?.onNetworkChanged()
        }
    }

    private val Int.px: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    override fun attachBaseContext(newBase: Context) {
        super.attachBaseContext(AppLanguage.wrap(newBase))
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        val createdNs = System.nanoTime()
        super.onCreate(savedInstanceState)
        val tap = if (savedInstanceState == null) intent.getLongExtra(FirstFrameTrace.EXTRA_TAP_NS, 0) else 0L
        val linkTap = if (savedInstanceState == null) intent.getLongExtra(FirstFrameTrace.EXTRA_LINK_TAP_NS, 0) else 0L
        startup = FirstFrameTrace(tap, createdNs, linkTap)
        DeviceCore.attach(this)
        DeviceCore.skipUnlockForRig =
            (applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0 &&
                intent.getBooleanExtra("skipUnlock", false)
        host = intent.getStringExtra("host")?.trim()?.takeIf { it.isNotEmpty() } ?: DEFAULT_HOST
        port = intent.getIntExtra("port", DEFAULT_PORT).takeIf { it in 1..65535 } ?: DEFAULT_PORT
        deviceName = intent.getStringExtra("name")?.trim()?.takeIf { it.isNotEmpty() } ?: host
        serviceName = intent.getStringExtra("serviceName")?.trim()?.takeIf { it.isNotEmpty() }
        developer = DeveloperMode.isOn(this) || intent.getBooleanExtra("showStats", false)
        val emulator = Build.FINGERPRINT.contains("generic", ignoreCase = true) ||
            Build.MODEL.contains("sdk_gphone", ignoreCase = true) ||
            Build.MODEL.contains("emulator", ignoreCase = true)
        // UDP on every band, 2.4 GHz included. Measured on a 2.4 GHz Honor
        // phone, TCP turned each short radio outage (retries, Bluetooth
        // coexistence) into a ~250 ms head-of-line stall plus retransmit
        // backoff, while OYN2 UDP with FEC/NACK repaired the same losses
        // in-place. The receiver's loss watchdog still falls back to TCP when
        // UDP is blocked or collapses. `--ez udp false` forces TCP.
        udp = intent.getBooleanExtra("udp", !emulator)
        // H.264 is the default on Android: many phone HEVC decoders cannot
        // sustain 1080p60 and fall behind the live stream. HEVC remains
        // available in Stream quality or with --ez h264 false for devices
        // that decode it well.
        val savedQuality = StreamQuality.load(this)
        quality = StreamQuality.fromIntent(intent, savedQuality)
        // Intent extras are diagnostic overrides and may exceed the panel's
        // active rate. Persisted/normal launches are capped to the display so a
        // 60 Hz phone never keeps requesting 90/120 fps from an old profile.
        if (!intent.hasExtra("fps")) {
            quality = quality.copy(fps = quality.fps.coerceAtMost(maxDisplayHz())).normalized()
        }
        if (quality != savedQuality) StreamQuality.save(this, quality)
        pairingCode = (intent.getStringExtra("pairing") ?: intent.getStringExtra("pairingCode"))
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
        audioRoute = AudioOutputRoute.load(this)
        if (savedInstanceState == null) claimConfirmedLaunch()
        enableEdgeToEdge()
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        scaleMode = DisplayScaleMode.load(this)
        if (!intent.getBooleanExtra("oneOff", false)) {
            val touch = TouchMode.load(this)
            trackpadMode = touch == TouchMode.TRACKPAD
            relativeMode = touch == TouchMode.LOOK
        }
        // Only a yes or no: this activity is exported, so it never takes files
        // from an intent. The person picks them here.
        if (savedInstanceState == null && intent.getBooleanExtra("sendFiles", false)) {
            pickFiles.launch(arrayOf("*/*"))
        }

        root = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
            isFocusableInTouchMode = true
        }

        videoContainer = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
            clipChildren = true
            clipToPadding = true
            isFocusable = true
            isFocusableInTouchMode = true
        }

        // SurfaceView is composited by SurfaceFlinger (usually as a hardware
        // overlay) and honours MediaCodec render timestamps, so the playout
        // clock's jitter buffer actually paces frames to vsync. TextureView
        // latches whatever arrived by the next UI draw and adds a GPU copy;
        // it stays available for A/B comparison.
        surfaceView = if (intent.getBooleanExtra("textureView", false)) {
            AspectTextureView(this)
        } else {
            AspectSurfaceView(this) { client?.videoSize?.value }.apply {
                // Fit the first layout to the previous successful picture.
                // The negotiated size still wins, including after rotation.
                openingDecoder?.previousSize?.let { (width, height) -> prepareLayout(width, height) }
            }
        }
        if (intent.getBooleanExtra("latencyProbe", false)) {
            latencyProbe = LatencyProbe(surfaceView)
        }
        videoContainer.addView(
            surfaceView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER,
            ),
        )
        root.addView(
            videoContainer,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )
        // A separate layer so the video remains on the decoder surface.
        videoContainer.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
            applyViewportTransform()
        }
        surfaceView.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
            applyViewportTransform()
        }
        // The captured pointer's deltas arrive here, not through
        // onGenericMotionEvent: while captured the window owns the mouse.
        surfaceView.setOnCapturedPointerListener { _, event ->
            if (pointerCapture.isCaptured) {
                handleCapturedPointer(event)
            } else {
                false
            }
        }

        statusText = getString(R.string.session_opening, deviceName)
        statsVisible = intent.getBooleanExtra("showStats", false)
        files = PhoneFileTransfer(contentResolver, lifecycleScope) { id, args -> getString(id, *args) }
        lifecycleScope.launch { files.phase.collect { phase -> showFilePhase(phase) } }
        // The latency probe's barcode starts in the top-left corner. Keep the
        // status text from covering it in diagnostic runs.
        if (latencyProbe != null) {
            statusVisible = false
        }

        // Let the first traversal create the decoder's surface without
        // measuring the entire controls tree. The curtain is a separate
        // child so revealing video does not wait on a recomposition.
        openingCurtain = FrameLayout(this).apply {
            setBackgroundColor(ConsoleStyle.canvas(context))
            addView(ImageView(context).apply { setImageResource(R.drawable.ic_console_mark) },
                FrameLayout.LayoutParams(80.px, 80.px, Gravity.CENTER))
        }
        root.addView(openingCurtain)
        // A confirmed open can draw the picture before composing the
        // controls. Keep controls reachable if the host is slow or silent.
        if (openingClient != null) {
            deferControls()
        } else {
            mountControls.run()
        }
        setContentView(root)
        startup.contentReady(System.nanoTime())
        hideSystemBars()
        // The connect screen's fields leave the IME up. With
        // `adjustNothing` the keyboard then sits over the stream for the whole
        // session, shrinking the root and pushing the 16:9 picture up the
        // screen (seen on the Honor, 2026-11-01: a black band above the
        // desktop and the IME's "Клавиатура" toolbar across the top).
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN)
        root.requestFocus()
        root.post {
            getSystemService(InputMethodManager::class.java)
                ?.hideSoftInputFromWindow(root.windowToken, 0)
            hideSystemBars()
        }

        when (val view = surfaceView) {
            is TextureView -> view.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
                    surface.value = Surface(texture)
                    startSession()
                }

                override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) = Unit

                override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
                    stopSession()
                    surface.value?.release()
                    surface.value = null
                    return true
                }

                override fun onSurfaceTextureUpdated(texture: SurfaceTexture) {
                    telemetry?.onPresented()
                    if (startup.pending && sessionStarted) {
                        root.post(mountControls)
                        startup.presented(System.nanoTime(), texture = true)?.let { Log.i("Oyna", it) }
                    }
                }
            }
            is SurfaceView -> view.holder.addCallback(object : SurfaceHolder.Callback {
                override fun surfaceCreated(holder: SurfaceHolder) {
                    startup.surfaceReady(System.nanoTime())
                    surface.value = holder.surface
                    startSession()
                }

                override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit

                override fun surfaceDestroyed(holder: SurfaceHolder) {
                    stopSession()
                    // The holder owns this Surface; do not release it.
                    surface.value = null
                }
            })
        }

        videoContainer.setOnTouchListener { view, event -> handleTouch(view, event) }

        runCatching {
            getSystemService(ConnectivityManager::class.java)
                .registerDefaultNetworkCallback(networkCallback)
        }.onFailure {
            Log.w("Oyna", "default network callback unavailable", it)
        }
    }

    @Composable
    private fun SessionOverlay() {
        val game = mode == SessionModeFfi.GAME
        val oneOff = intent.getBooleanExtra("oneOff", false)
        Box(Modifier.fillMaxSize()) {
            touchPad.Controls()
            Column(Modifier.align(Alignment.TopCenter).safeDrawingPadding(),
                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                if (controlsVisible) {
                    // The shared order (§4): name and quality, Keyboard, Touch mode, More, End session.
                    Row(Modifier.background(Glass, Pill).padding(horizontal = 4.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f, fill = false).padding(start = 14.dp, end = 8.dp).combinedClickable(
                            onLongClick = { if (developer) statsVisible = !statsVisible },
                            onClick = { bumpControlsAutoHide() })
                            .semantics(mergeDescendants = true) {}) {
                            Text(deviceName, Modifier.widthIn(max = 160.dp), color = Ink, maxLines = 1,
                                fontSize = 14.sp, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                            val quality = listOfNotNull(linkWord, if (watchOnly) getString(R.string.watch_only) else null)
                            if (quality.isNotEmpty()) Row(verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                Box(Modifier.size(8.dp).background(androidx.compose.ui.graphics.Color(linkColor), Pill))
                                Text(quality.joinToString(" · "), color = Ink.copy(alpha = 0.8f), fontSize = 12.sp, maxLines = 1)
                            }
                        }
                        if (!oneOff && !watchOnly) {
                            Tool(R.drawable.ic_sym_keyboard, getString(R.string.keyboard_description)) {
                                toggleKeyboard()
                                bumpControlsAutoHide()
                            }
                            Tool(when (touchMode()) {
                                TouchMode.TRACKPAD -> R.drawable.ic_sym_mouse
                                TouchMode.LOOK -> R.drawable.ic_sym_stadia_controller
                                TouchMode.DIRECT -> R.drawable.ic_sym_touch_app
                            }, getString(R.string.pointer_mode_description, getString(touchMode().label)),
                                active = touchMode() != TouchMode.DIRECT) { showPointerModeMenu() }
                            if (editingPad) {
                                Tool(R.drawable.ic_sym_check, getString(R.string.touch_edit_done)) { togglePadEditor() }
                                Tool(R.drawable.ic_sym_restart_alt, getString(R.string.touch_edit_reset)) { touchPad.resetLayout() }
                            }
                        }
                        Tool(R.drawable.ic_sym_more_horiz, getString(R.string.controls_more_description)) { showMoreMenu() }
                        Tool(R.drawable.ic_sym_close, getString(R.string.console_disconnect), danger = true) { finish() }
                    }
                } else {
                    Box(Modifier.size(88.dp, 32.dp).clickable { showControls(true) }
                        .semantics { contentDescription = getString(R.string.controls_show_description) },
                        contentAlignment = Alignment.Center) {
                        Box(Modifier.size(44.dp, 5.dp).background(Ink.copy(alpha = 0.65f), Pill))
                    }
                }
                if (statusVisible) ChipText(statusText, Modifier.combinedClickable(
                    onClick = {}, onLongClick = { statsVisible = !statsVisible }))
                fileLabel?.let {
                    ChipText(it, Modifier.clickable { onFileRow() }
                        .semantics { contentDescription = fileDescription.orEmpty() })
                }
                modeLabel?.let {
                    ChipText(it, Modifier.clickable {
                        selectMode(if (game) SessionModeFfi.DESK else SessionModeFfi.GAME)
                        modeLabel = null
                    })
                }
            }
            Column(Modifier.align(Alignment.BottomCenter).imePadding().navigationBarsPadding(),
                horizontalAlignment = Alignment.CenterHorizontally) {
                if (statsVisible) Text(statsText,
                    Modifier.background(Glass).combinedClickable(onClick = { statsVisible = false }, onLongClick = {
                        getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("Oyna stats", statsText))
                        Toast.makeText(this@MainActivity, R.string.stats_copied, Toast.LENGTH_SHORT).show()
                    }).padding(10.dp), color = Ink, fontSize = 10.sp, fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace)
                zoomLabel?.let { ChipText(it, Modifier.clickable { resetZoom() }) }
                if (keysVisible) keyRow.Bar()
            }
            moreItems?.let { MoreSheet(it) }
        }
    }

    @OptIn(ExperimentalMaterial3Api::class)
    @Composable
    private fun MoreSheet(items: List<MoreItem>) {
        fun close() {
            moreItems = null
            menuOpen = false
            bumpControlsAutoHide()
        }
        ModalBottomSheet(onDismissRequest = ::close, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
            Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
                items.forEach { item ->
                    Row(Modifier.fillMaxWidth().clickable(role = Role.Button) { close(); item.action() }
                        .heightIn(min = 48.dp).padding(horizontal = 24.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text(item.title, Modifier.weight(1f))
                        item.value?.let {
                            Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
                        }
                    }
                }
            }
        }
    }

    private fun touchMode() = when {
        trackpadMode -> TouchMode.TRACKPAD
        relativeMode -> TouchMode.LOOK
        else -> TouchMode.DIRECT
    }

    /** Held upright, a trackpad leaves room above the picture, so the bar stays (§4). */
    private fun trackpadShowing() = trackpadMode && !watchOnly &&
        resources.configuration.orientation == android.content.res.Configuration.ORIENTATION_PORTRAIT

    private fun showControls(visible: Boolean) {
        controlsVisible = visible
        root.removeCallbacks(autoHideControls)
        if (visible) bumpControlsAutoHide()
    }

    private fun bumpControlsAutoHide() {
        // The bar may have hidden while the mode list was open.
        if (trackpadShowing()) controlsVisible = true
        root.removeCallbacks(autoHideControls)
        if (controlsVisible && ink == null &&
            getSystemService(android.view.accessibility.AccessibilityManager::class.java)?.isTouchExplorationEnabled != true &&
            !editingPad &&
            !menuOpen &&
            !trackpadShowing() &&
            client?.phase?.value == StreamClient.Phase.LIVE
        ) {
            root.postDelayed(autoHideControls, AUTO_HIDE_CONTROLS_MS)
        }
    }

    /** The stream's shape, or the same one turned: a shared phone turns while it is watched. */
    private fun shapePicture(wide: Boolean) {
        val turned = streamWidth != streamHeight && wide != (streamWidth > streamHeight)
        val width = if (turned) streamHeight else streamWidth
        val height = if (turned) streamWidth else streamHeight
        when (val view = surfaceView) {
            is AspectSurfaceView -> view.setVideoAspect(width, height)
            is AspectTextureView -> view.setVideoAspect(width, height)
        }
        applyViewportTransform()
    }

    private fun applyViewportTransform() {
        if (!::videoContainer.isInitialized || !::surfaceView.isInitialized) return
        val cw = videoContainer.width
        val ch = videoContainer.height
        val sw = surfaceView.width
        val sh = surfaceView.height
        if (cw <= 0 || ch <= 0 || sw <= 0 || sh <= 0) return

        val t = SessionViewport.computeTransform(
            containerWidth = cw,
            containerHeight = ch,
            surfaceWidth = sw,
            surfaceHeight = sh,
            scaleMode = scaleMode,
            requestedZoom = zoomScale,
            requestedPanX = panX,
            requestedPanY = panY,
        )
        zoomScale = t.zoomScale
        panX = t.panX
        panY = t.panY
        appliedTotalScale = t.totalScale
        appliedPanX = t.panX
        appliedPanY = t.panY

        surfaceView.pivotX = sw / 2f
        surfaceView.pivotY = sh / 2f
        surfaceView.scaleX = t.totalScale
        surfaceView.scaleY = t.totalScale
        surfaceView.translationX = t.panX
        surfaceView.translationY = t.panY

        zoomLabel = if (zoomScale > SessionViewport.ZOOM_EPSILON)
            getString(R.string.zoom_reset_chip, String.format(Locale.US, "%.1f", zoomScale))
        else null
    }

    private fun resetZoom() {
        zoomScale = SessionViewport.MIN_ZOOM
        panX = 0f
        panY = 0f
        applyViewportTransform()
    }

    private fun setScaleMode(next: DisplayScaleMode) {
        scaleMode = next
        DisplayScaleMode.save(this, next)
        panX = 0f
        panY = 0f
        applyViewportTransform()
    }

    private fun setAudioRoute(next: AudioOutputRoute) {
        audioRoute = next
        AudioOutputRoute.save(this, next)
        val stream = client
        stream?.setAudioRoute(next)
        val audioAvailable = stream?.features?.value?.audio ?: true
        audioPlayer?.setEnabled(audioAvailable && next.playsOnClient)
    }

    private fun showAudioOutputPicker() {
        val routes = AudioOutputRoute.entries
        val labels = arrayOf(
            getString(R.string.audio_output_client_detail),
            getString(R.string.audio_output_host_detail),
            getString(R.string.audio_output_both_detail),
        )
        val checked = routes.indexOf(audioRoute).coerceAtLeast(0)
        menuOpen = true
        root.removeCallbacks(autoHideControls)
        OynaDialog(this)
            .setTitle(R.string.audio_output_title)
            .setSingleChoiceItems(labels, checked) { dialog, which ->
                setAudioRoute(routes[which])
                dialog.dismiss()
            }
            .setNegativeButton(R.string.close, null)
            .setOnDismissListener {
                menuOpen = false
                bumpControlsAutoHide()
            }
            .show()
    }

    /** Sends what was picked once this session is live and the other device says what it takes. */
    private suspend fun sendPendingFiles(stream: StreamClient) {
        if (pendingFiles.isEmpty()) return
        stream.phase.first { it == StreamClient.Phase.LIVE }
        val limits = withTimeoutOrNull(FILE_LIMITS_WAIT_MS) { stream.filesLimits.filterNotNull().first() }
        val picked = pendingFiles
        pendingFiles = emptyList()
        // No limits means the other device takes no files from this one; send() says so.
        files.send(picked, limits, stream)
    }

    /** A tap on the file row: stop what is moving, open what arrived, or put the row away. */
    private fun onFileRow() {
        when {
            incomingActive -> client?.cancelIncomingFiles()
            files.isBusy -> files.cancel()
            else -> {
                if (incomingSavedRow) runCatching { startActivity(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)) }
                incomingSavedRow = false
                files.dismiss()
                fileLabel = null
            }
        }
    }

    /** The row under the session bar while files go to the other device. */
    private fun showFilePhase(phase: PhoneFileTransfer.Phase) {
        // Files coming from the computer own the row until they finish.
        if (incomingActive) return
        val text = when (phase) {
            PhoneFileTransfer.Phase.Idle -> null
            is PhoneFileTransfer.Phase.Waiting -> getString(R.string.files_waiting, phase.title)
            is PhoneFileTransfer.Phase.Sending ->
                getString(R.string.files_sending, phase.title, (phase.fraction * 100).toInt())
            is PhoneFileTransfer.Phase.Done ->
                resources.getQuantityString(R.plurals.files_sent, phase.saved, phase.saved)
            is PhoneFileTransfer.Phase.Failed -> phase.message
        }
        fileLabel = text
        fileDescription = when (phase) {
            is PhoneFileTransfer.Phase.Waiting, is PhoneFileTransfer.Phase.Sending ->
                getString(R.string.files_row_cancel_description, text)
            else -> text
        }
        if (text != null && !controlsVisible) showControls(true)
    }

    /** The shared order of More (§4). What the other device does not offer is left out. */
    private fun showMoreMenu() {
        val stream = client
        val features = stream?.features?.value
        val items = mutableListOf<MoreItem>()
        fun add(title: Int, value: String? = null, action: () -> Unit) { items += MoreItem(getString(title), value, action) }

        if (!watchOnly && !intent.getBooleanExtra("oneOff", false)) {
            add(R.string.touch_mode, getString(touchMode().label)) { showPointerModeMenu() }
        }
        if (stream?.filesLimits?.value != null && !files.isBusy) {
            add(R.string.files_send) { pickFiles.launch(arrayOf("*/*")) }
        }
        add(if (ink == null) R.string.quick_draw else R.string.quick_done) { toggleDrawing() }
        add(R.string.quick_still) { markPicture(surfaceView) }
        add(R.string.picture_text) { readPicture(surfaceView, ::rememberSynced) }
        if (features?.canUseClipboard == true) add(R.string.clipboard_title) { showClipboard() }
        if (features != null && features.displays.size > 1 && !watchOnly) {
            add(R.string.more_display, features.displays.size.toString()) { showDisplays() }
        }
        val fits = scaleMode == DisplayScaleMode.FIT
        add(R.string.more_screen, getString(if (fits) R.string.display_scale_fit else R.string.display_scale_fill)) {
            setScaleMode(if (fits) DisplayScaleMode.FILL else DisplayScaleMode.FIT)
        }
        if (zoomScale > SessionViewport.ZOOM_EPSILON) {
            items += MoreItem(getString(R.string.zoom_reset_row, String.format(Locale.US, "%.1f", zoomScale))) { resetZoom() }
        }
        if (features?.audio == true && !watchOnly) {
            add(R.string.settings_sound, getString(audioRoute.label)) { showAudioOutputPicker() }
        }
        add(R.string.settings_picture, if (quality.automaticQuality) {
            getString(R.string.quality_auto_button, getString(quality.intent.title))
        } else {
            "${quality.height}p @ ${quality.fps} · ${quality.bitrateKbps / 1000}M"
        }) { showQuality() }
        if (gameAvailable && !watchOnly) {
            add(R.string.more_game_mode, getString(when {
                !modePinned -> R.string.mode_auto
                mode == SessionModeFfi.GAME -> R.string.mode_game
                else -> R.string.mode_desk
            })) { showModeMenu() }
        }
        val landscape = resources.configuration.orientation ==
            android.content.res.Configuration.ORIENTATION_LANDSCAPE
        if (touchLayout != null && landscape && !watchOnly) {
            val padOn = TouchPadSetting.isOn(this)
            add(if (padOn) R.string.touch_pad_hide else R.string.touch_pad_show) { toggleTouchPadSetting() }
            if (padOn) add(if (editingPad) R.string.touch_edit_done else R.string.touch_edit) { togglePadEditor() }
        }
        if (!watchOnly && hasPointer()) {
            add(if (captured) R.string.pointer_capture_on_description else R.string.pointer_capture_description) {
                togglePointerCapture()
            }
        }
        add(R.string.session_gestures) {
            OynaDialog(this)
                .setTitle(R.string.session_gestures)
                .setMessage(getString(if (watchOnly) R.string.session_gesture_guide_watch else R.string.session_gesture_guide))
                .setPositiveButton(android.R.string.ok, null)
                .show()
        }
        if (developer) {
            add(if (statsVisible) R.string.stats_toggle_hide else R.string.stats_toggle_show) { statsVisible = !statsVisible }
            add(R.string.pairing_title) { showPairing() }
        }

        menuOpen = true
        root.removeCallbacks(autoHideControls)
        moreItems = items
    }

    /**
     * Repeated 150+ ms delivery stalls on an otherwise fast link. On a
     * shared-antenna phone the usual cause is Bluetooth: background LE
     * scanning (Fast Pair / nearby-device discovery) and page scanning take
     * the 2.4 GHz radio away from Wi-Fi in ~200 ms slices. No transport can
     * deliver while the radio is away, so tell the user what fixes it.
     */
    private fun reportRadioStalls() {
        val bluetoothOn = runCatching {
            android.provider.Settings.Global.getInt(contentResolver, "bluetooth_on", 0) != 0
        }.getOrDefault(false)
        val message = if (bluetoothOn) {
            getString(R.string.notice_bluetooth_coexistence)
        } else {
            getString(R.string.notice_wifi_stalls)
        }
        Log.w("Oyna", "repeated radio stalls; bluetooth=$bluetoothOn 2.4GHz=${is24GhzWifi()}")
        Toast.makeText(this, message, Toast.LENGTH_LONG).show()
    }

    @Suppress("DEPRECATION")
    private fun is24GhzWifi(): Boolean = runCatching {
        val wifi = applicationContext.getSystemService(WifiManager::class.java)
        wifi.connectionInfo.frequency in 2_400..2_500
    }.getOrDefault(false)

    private fun releaseWifiLock() {
        wifiLock?.close()
        wifiLock = null
    }

    // Keep View construction, accessibility setup and the saved pad layout
    // out of the first SurfaceView traversal. Always insert below the curtain.
    private fun mountTouchPad() {
        // The on-screen gamepad is its own layer above the surface, never
        // composited into the video path: the picture is decoded straight to
        // the surface, and drawing into it would cost a copy per frame.
        touchPad = TouchPadOverlay(
            this,
            onReading = { reading -> pads?.updateTouchPad(reading) },
            onLook = { dx, dy ->
                // The look area in relative-mouse mode: the same running-total
                // path the mouse uses, so a fast flick keeps its travel.
                val stepX = dx.roundToInt()
                val stepY = dy.roundToInt()
                if (stepX != 0 || stepY != 0) {
                    client?.sendRelative(stepX, stepY, 0)
                }
            },
            onLayoutChanged = { saveTouchLayout() },
        ).apply {
            visibility = View.GONE
        }
        root.addView(
            touchPad,
            root.indexOfChild(openingCurtain),
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER,
            ),
        )
        if (pads != null) {
            loadTouchLayout()
            updateTouchPadVisibility()
        }
    }

    private fun deferControls() {
        root.removeCallbacks(openingTimeout)
        root.removeCallbacks(mountControls)
        root.postDelayed(openingTimeout, 300)
    }

    private fun revealSession() {
        traceStartup("Oyna.reveal") { openingCurtain.visibility = View.INVISIBLE }
        if (!controlsMounted && surfaceView is SurfaceView) {
            deferControls()
            // The redraw can still be waiting for SurfaceFlinger when
            // pre-draw returns. Keep the controls off the UI thread until
            // the render report, with a short fallback for a lone picture.
            root.doOnPreDraw { it.postDelayed(mountControls, 80) }
        }
    }

    // This activity is exported. Only a live, single-use ticket for the exact
    // endpoint, core and credential may advance negotiation before onResume.
    private fun claimConfirmedLaunch() {
        val ticket = intent.getStringExtra(ViewerDial.EXTRA_TICKET) ?: return
        intent.removeExtra(ViewerDial.EXTRA_TICKET)
        if (intent.getBooleanExtra("oneOff", false) || intent.getBooleanExtra("sendFiles", false)) return
        val core = DeviceCore.opened() ?: return
        val dial = ViewerDial.pending.claim(ticket, host, port, core, pairingCode) ?: return
        val stats = StreamTelemetry()
        val stream = createStream(stats, core)
        wifiLock = dial.takeWifi()
        val opening = stream to stats
        openingClient = opening
        stream.negotiate(dial)
        if (!intent.getBooleanExtra("textureView", false)) {
            openingDecoder = VideoDecoder.prepareOpening(lifecycleScope, "$host:$port", quality)
        }
        // Android can create a viewer without ever resuming it. Release
        // only this unconsumed launch, even if another session has started.
        lifecycleScope.launch {
            delay(ViewerDial.LAUNCH_LIFETIME_MS)
            if (openingClient === opening) {
                openingClient = null
                openingDecoder?.cancel()
                openingDecoder = null
                releaseWifiLock()
                stream.stop()
            }
        }
    }

    private fun createStream(stats: StreamTelemetry, core: uniffi.oyna_core_ffi.Core?): StreamClient {
        applyPolicyInitialMode()
        return StreamClient(
            host = host,
            port = port,
            udp = udp,
            preferredCodec = quality.codec,
            pairingCode = pairingCode,
            requestedFps = quality.fps,
            telemetry = stats,
            udpLossFallback = intent.getBooleanExtra("udpFallback", true),
            requestedWidth = quality.width,
            requestedHeight = quality.height,
            requestedBitrateKbps = quality.bitrateKbps,
            requestedQualityPercent = quality.qualityPercent,
            deviceCore = core,
            oneOff = intent.getBooleanExtra("oneOff", false),
            visitorName = DeviceCore.deviceName(this),
            initialAudioRoute = audioRoute,
            startup = startup,
        )
    }

    private fun startSession() {
        if (!resumedForVideo || sessionStarted) {
            return
        }
        sessionStarted = true
        pointerKnown = false
        pendingMousePress = false
        pendingMouseButtons = 0
        gamepadButtons = 0
        if (wifiLock == null) wifiLock = acquireViewerWifi()
        val prepared = openingClient
        openingClient = null
        val stats = prepared?.second ?: StreamTelemetry()
        telemetry = stats
        linkHealth = null
        linkGrade = LinkGradeFfi.GOOD
        val stream = prepared?.first ?: createStream(stats, runCatching { DeviceCore.get(this) }.getOrNull())
        val initialJitterMs = when {
            quality.maxJitterMs <= 80 -> 20L
            quality.maxJitterMs <= 180 -> 35L
            else -> 50L
        }.coerceAtMost(quality.maxJitterMs.toLong())
        // Low-latency mode caps the adaptive buffer at 60 ms; the default keeps
        // the full quality budget.
        val lowLatency = intent.getBooleanExtra("lowLatency", false)
        val minDelayNs = if (lowLatency) 4_000_000L else 8_000_000L
        val maxDelayNs = if (lowLatency) {
            minOf(quality.maxJitterMs * 1_000_000L, 60_000_000L)
        } else {
            quality.maxJitterMs * 1_000_000L
        }
        val clock = PlaybackClock(
            minDelayNs = minDelayNs,
            maxDelayNs = maxDelayNs,
            initialDelayNs = initialJitterMs * 1_000_000L,
            // Opt-in: the A/V anchor trades video delay for audio sync.
            avAnchorEnabled = intent.getBooleanExtra("avAnchor", false),
        )
        playbackClock = clock
        updateClockMode()
        currentHostFps = quality.fps
        // Let the first SurfaceView picture use the shortest panel interval.
        var firstPicture = startup.pending && surfaceView is SurfaceView && !lowLatency
        fun restoreVideoCadence() {
            if (!firstPicture || client !== stream) return
            firstPicture = false
            lastVideoSize?.let { voteVideoCadence(it.fps, lowLatency) }
        }
        val videoDecoder = VideoDecoder(
            source = "$host:$port",
            startup = startup,
            clock = clock,
            telemetry = stats,
            onKeyframeNeeded = { stream.requestKeyframe() },
            onDecoderUnsupported = { runOnUiThread { handleDecoderUnsupported() } },
            onFirstFrame = { runOnUiThread { if (client === stream) revealSession() } },
            onFirstRender = {
                runOnUiThread {
                    if (client === stream) {
                        restoreVideoCadence()
                        if (!controlsMounted && openingCurtain.visibility == View.INVISIBLE) root.post(mountControls)
                    }
                }
            },
            onShape = { wide -> runOnUiThread { if (client === stream) shapePicture(wide) } },
            onWarmUp = { codec, width, height, fps -> recordDecodeWarmUp(codec, width, height, fps) },
        )
        stats.setExtra {
            "jb=${clock.currentDelayMs} aq=${audioPlayer?.queueMs ?: -1} " +
                "at=${audioPlayer?.targetLeadMs ?: -1} dq=${videoDecoder.queueDepth} " +
                stream.takeUdpCounters().trimEnd()
        }
        stream.setDecoderQueueProvider { videoDecoder.queueDepth }
        videoDecoder.reportRenders = surfaceView is SurfaceView
        videoDecoder.immediateRelease = lowLatency
        if (surfaceView is SurfaceView && !intent.getBooleanExtra("noVsyncAlign", false)) {
            val aligner = VsyncAligner(display?.refreshRate ?: 60f)
            vsyncAligner = aligner
            videoDecoder.vsync = aligner
        }
        decoder = videoDecoder
        videoDecoder.start(
            { surface.filterNotNull().first() },
            stream.videoSize,
            stream.framesChannel,
            openingDecoder.also { openingDecoder = null },
        )
        // Coarse pre-wait before the track is created, so the first packet is
        // not written a whole jitter-buffer early. AudioPlayer then paces each
        // packet against the queue actually inside AudioTrack, so this value
        // no longer adds latency once the stream is running.
        val audioLeadMs = when {
            quality.maxJitterMs <= 80 -> 20
            quality.maxJitterMs <= 180 -> 35
            else -> 60
        }
        val player = AudioPlayer(
            clock,
            writeLeadMs = audioLeadMs,
            lowJitterLink = { !is24GhzWifi() },
        ).also { it.start() }
        client = stream
        // The pad layer owns the shared mapping: it reads InputDevice, hands
        // reports to the Rust PadSessionHandle, and writes the frames that come
        // back. Nothing here reimplements the deadzone or the keep-alive.
        stream.onMode = { next, source -> runOnUiThread { receiveMode(next, source) } }
        val padLayer = ControllerInput(
            send = { frame -> stream.sendFrame(frame) },
            // The first pad is the ControllerConnected game-mode source: a
            // person who picks up a controller is about to play. A second pad
            // changes nothing, so the mode does not flap.
            onFirstPad = { applyMode(SessionModeFfi.GAME, ModeSourceFfi.CONTROLLER_CONNECTED) },
            onPadsChanged = { updateTouchPadVisibility() },
        )
        stream.onRumble = { pad, low, high, ttlMs ->
            padLayer.applyRumble(pad, low, high, ttlMs)
        }
        stream.onPadAssign = { pad, slot, reason ->
            padLayer.applyAssign(pad, slot, reason)
        }
        // Always connect first. The host answers `PairingRequiredException` when
        // this phone is not one of its own devices, and `showPhase` starts the
        // comparison then. Pairing up front broke every link to a host this
        // phone already trusts: the host refuses a second pairing, and the
        // viewer waits out its read timeout instead of streaming.
        // External storage lookup can involve Binder and disk I/O. Keep it
        // off the UI thread and skip it unless the host offers file sending.
        val app = applicationContext
        stream.createFileReceiver = {
            PhoneFileReceiver(IncomingFiles.folder(app).apply { mkdirs() }.path)
        }
        syncStartPending = true
        stream.setClipboardSync(ClipboardSyncSetting.isOn(this))
        getSystemService(ClipboardManager::class.java)?.addPrimaryClipChangedListener(clipboardListener)
        stream.start()
        fun startPads() {
            if (client !== stream) return
            padLayer.start(this)
            pads = padLayer
            if (controlsMounted) {
                loadTouchLayout()
                updateTouchPadVisibility()
            }
        }
        // Device enumeration and vibrator lookups need Binder. Let the
        // first layout publish the Surface before doing that work.
        if (prepared != null && surfaceView is SurfaceView && !lowLatency) {
            root.doOnPreDraw { it.post { startPads() } }
        } else {
            startPads()
        }
        startModeClock()
        audioPlayer = player
        clipboardFetch = null
        sessionJob = lifecycleScope.launch {
            if (developer) launch {
                stream.status.collect { status -> statusText = getString(R.string.status_generic, status) }
            }
            launch {
                stream.phase.collect { phase -> showPhase(stream, phase) }
            }
            if (pendingFiles.isNotEmpty()) launch { sendPendingFiles(stream) }
            launch {
                stream.failure.filterNotNull().collect { failure ->
                    // A typed refusal: show the exact message, keep the saved
                    // host, and let the person fix the host (SEC1).
                    val text = when (failure) {
                        StreamFailure.HostTooOld -> getString(R.string.host_too_old, deviceName)
                    }
                    root.removeCallbacks(hideStatus)
                    statusVisible = true
                    statusText = text
                }
            }
            launch {
                stream.videoSize.filterNotNull().collect { size ->
                    // A slow negotiation can put the opening timeout right
                    // on top of the first draw. Extend once, only for video.
                    if (lastVideoSize == null && !controlsMounted && surfaceView is SurfaceView) {
                        deferControls()
                    }
                    lastVideoSize = size
                    streamWidth = size.width
                    streamHeight = size.height
                    inputWidth = size.pointWidth
                    inputHeight = size.pointHeight
                    shapePicture(size.width > size.height)
                    if (!pointerKnown) {
                        lastPointerX = inputWidth / 2
                        lastPointerY = inputHeight / 2
                        pointerKnown = true
                    }
                    if (developer) {
                        statusText = getString(
                            R.string.status_stream,
                            size.codec.label,
                            size.width,
                            size.height,
                            size.fps,
                            size.transport,
                        )
                    }
                    if (surfaceView is SurfaceView) surface.filterNotNull().first()
                    voteVideoCadence(size.fps, lowLatency || firstPicture)
                    // Some codecs omit the render callback. Bound the extra display power.
                    if (firstPicture) launch {
                        delay(1_000)
                        restoreVideoCadence()
                    }
                }
            }
            launch {
                stream.features.collect { features ->
                    if (features.viewOnly && !watchOnly) {
                        Toast.makeText(this@MainActivity, R.string.watch_only_hint, Toast.LENGTH_LONG).show()
                    }
                    if (watchOnly != features.viewOnly) {
                        watchOnly = features.viewOnly
                        updateTouchPadVisibility()
                    }
                    // Without the capability the switch is hidden and no
                    // SET_MODE is sent: a command nothing would answer is worse
                    // than no command.
                    gameAvailable = features.game
                    if (moreItems != null) showMoreMenu()
                    if (!features.canUseClipboard) {
                        clipboardDialog?.dismiss()
                        clipboardFetch = null
                    }
                    if (features.game &&
                        intent.getBooleanExtra("gameMode", false) &&
                        mode != SessionModeFfi.GAME
                    ) {
                        selectMode(SessionModeFfi.GAME)
                    }
                    updatePointerCaptureButton()
                    player.setEnabled(features.audio && audioRoute.playsOnClient)
                }
            }
            launch {
                val stalled = ArrayDeque<Boolean>()
                var warned = false
                while (isActive) {
                    delay(1_000)
                    val report = stats.flush()
                    updatePolicy(report)
                    gradeLink(report)
                    logAudioSync()
                    if (report.sourceFps > 0) {
                        playbackClock?.setSourceFrameRate(report.sourceFps)
                    }
                    if (statsVisible) {
                        val extraHud = policyHud + avHud
                        runOnUiThread { statsText = report.hud + extraHud }
                    }
                    val maxGapMs = report.maxGapMs
                    if (maxGapMs < 0) continue
                    val realStall = maxGapMs >= COEX_STALL_MS &&
                        report.maxExcessDelayMs >= COEX_STALL_MS &&
                        report.arrivedFps >= 10
                    stalled.addLast(realStall)
                    if (stalled.size > COEX_WINDOW_SECONDS) stalled.removeFirst()
                    if (!warned && stalled.size == COEX_WINDOW_SECONDS &&
                        stalled.count { it } >= COEX_STALLED_SECONDS
                    ) {
                        warned = true
                        reportRadioStalls()
                    }
                }
            }
            launch {
                val power = getSystemService(PowerManager::class.java)
                while (isActive) {
                    delay(5_000)
                    if (policy != null) continue
                    val thermal = power?.currentThermalStatus ?: PowerManager.THERMAL_STATUS_NONE
                    val networkPressure = client?.networkConstrained() == true
                    val constrained = (quality.respectBatterySaver && power?.isPowerSaveMode == true) ||
                        thermal >= PowerManager.THERMAL_STATUS_SEVERE ||
                        networkPressure
                    val target = if (constrained && quality.fps > 30) 30 else quality.fps
                    if (target != currentHostFps && client?.setHostFrameRate(target) == true) {
                        Log.i(
                            "Oyna",
                            "adaptive fps $target (powerSave=${power?.isPowerSaveMode}, " +
                                "thermal=$thermal, networkPressure=$networkPressure)",
                        )
                        applyLiveFps(target)
                    }
                }
            }
            val probe = latencyProbe
            if (probe != null) {
                launch {
                    while (isActive) {
                        delay(250)
                        probe.sample()
                    }
                }
            }
            // Off the main thread: a busy screen must not hold the sound back.
            launch(Dispatchers.Default) {
                for (packet in stream.audioPackets) {
                    player.submit(packet)
                }
            }
            launch {
                stream.clipboardText.collect { text ->
                    if (text != null) {
                        onHostClipboard(text)
                    }
                }
            }
            launch {
                stream.syncedClipboard.collect { text -> onSyncedClipboard(stream, text) }
            }
            launch {
                stream.clipboardPictures.collect { picture -> onHostPicture(stream, picture) }
            }
            launch {
                stream.incomingFiles.collect { event -> onIncomingFiles(event) }
            }
            launch {
                stream.approvalAsk.collect { ask -> if (ask != null) showApprovalAsk(stream, ask) }
            }
            launch {
                stream.notice.collect { notice ->
                    if (notice.isNotBlank()) {
                        Toast.makeText(this@MainActivity, notice, Toast.LENGTH_SHORT).show()
                    }
                }
            }
        }
    }

    // Repeat a held stick as pointer motion. A neutral stick, or a session
    // with no controller, needs no animation-rate timer.
    private fun updateGamepadMotion() {
        if (!gamepadPointerActive(gamepadX, gamepadY) && !gamepadScrollActive(gamepadScroll)) {
            gamepadJob?.cancel()
            gamepadJob = null
            return
        }
        if (gamepadJob?.isActive == true) return
        gamepadJob = lifecycleScope.launch {
            while (isActive) {
                delay(16)
                val active = client ?: break
                val x = gamepadX
                val y = gamepadY
                if (gamepadPointerActive(x, y)) {
                    val dx = (x * GAMEPAD_SENSITIVITY).roundToInt()
                    val dy = (y * GAMEPAD_SENSITIVITY).roundToInt()
                    if (dx != 0 || dy != 0) {
                        applyRelative(dx, dy)
                        active.sendRelative(dx, dy, gamepadButtons)
                    }
                }
                val scroll = gamepadScroll
                if (gamepadScrollActive(scroll)) {
                    val now = System.currentTimeMillis()
                    if (now - lastGamepadScrollAt >= 50) {
                        lastGamepadScrollAt = now
                        active.sendRelative(
                            0,
                            0,
                            gamepadButtons,
                            scrollY = (scroll * 120f).roundToInt(),
                        )
                    }
                }
            }
        }
    }

    private fun voteVideoCadence(fps: Int, lowLatency: Boolean) {
        val targetHz = if (lowLatency && surfaceView is SurfaceView) maxDisplayHz().toFloat() else fps.toFloat()
        if (Build.VERSION.SDK_INT >= 35) {
            // Android 15+ adaptive refresh rate: SurfaceView votes
            // are honoured by ARR-aware devices. This is a no-op on
            // Android 13 and older vendor stacks.
            runCatching {
                surfaceView.requestedFrameRate = targetHz
            }.onFailure { Log.w("Oyna", "requestedFrameRate failed", it) }
        }
        if (surfaceView is SurfaceView) {
            // In Desk mode lock SurfaceFlinger to the stream cadence
            // so a 60/90 Hz panel avoids 3:2 judder. In low-latency /
            // Game mode keep the panel's highest refresh rate so
            // immediate presentation latches on the shortest VSync
            // interval (11.1 ms @ 90 Hz instead of 16.7 ms @ 60 Hz)
            // and avoids 60 Hz boundary collisions.
            val compat = if (lowLatency) {
                Surface.FRAME_RATE_COMPATIBILITY_DEFAULT
            } else {
                Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE
            }
            val activeSurface = surface.value ?: return
            runCatching {
                activeSurface.setFrameRate(targetHz, compat)
            }.onFailure { Log.w("Oyna", "setFrameRate failed", it) }
        }
    }

    private fun applyPolicyInitialMode() {
        if (!quality.automaticQuality) {
            policy?.close()
            policy = null
            policyStartMode = null
            return
        }
        val next = StreamPolicy.create(
            PolicyCapabilities.current(this),
            quality.intent,
            policyStartMode,
        )
        if (next == null) {
            policy?.close()
            policy = null
            Log.w("Oyna", "stream policy unavailable; keeping manual quality")
            return
        }
        policy?.close()
        policy = next
        val mode = next.mode ?: return
        quality = quality.copy(
            width = mode.width,
            height = mode.height,
            fps = mode.fps,
            bitrateKbps = mode.bitrateCapBps / 1_000,
            qualityPercent = mode.cq,
            codec = mode.codec,
        ).normalized()
        policyTargetFps = mode.fps
        policyTargetBitrateKbps = mode.bitrateCapBps / 1_000
        policyHud = ""
        // Deliberately not saved: this is a mode for the current link, not a
        // change to what the person asked for. Saving it made a brief bad
        // patch permanent — the next launch started at 540p30 and took minutes
        // to climb back (rig, 2026-11-01).
        Log.i("Oyna", "policy start ${mode.summary}")
    }

    private fun updatePolicy(report: StreamTelemetry.Report) {
        val current = policy
        if (current == null) {
            policyHud = ""
            return
        }
        val power = getSystemService(PowerManager::class.java)
        val thermalCode = when (power?.currentThermalStatus ?: PowerManager.THERMAL_STATUS_NONE) {
            PowerManager.THERMAL_STATUS_LIGHT -> 1
            PowerManager.THERMAL_STATUS_MODERATE -> 2
            PowerManager.THERMAL_STATUS_SEVERE,
            PowerManager.THERMAL_STATUS_CRITICAL,
            PowerManager.THERMAL_STATUS_EMERGENCY,
            PowerManager.THERMAL_STATUS_SHUTDOWN -> 3
            else -> 0
        }
        val decision = current.update(
            PolicyMeasurements(
                // MediaCodec is pipelined; feed-to-output latency is not a
                // throughput budget. Presentation cadence, drops, and queue
                // depth decide pressure on this platform.
                decodeP50Ms = 0,
                decodeP95Ms = 0,
                arrivedFps = report.arrivedFps,
                presentedFps = report.presentedFps,
                droppedFrames = report.droppedFrames,
                lateFrames = 0,
                decodeQueue = decoder?.queueDepth ?: 0,
                rttMs = client?.policyRttMs() ?: 0,
                lossPpm = 0,
                nackPpm = 0,
                arrivalGapP95Ms = report.maxGapMs.coerceAtLeast(0),
                thermal = thermalCode,
                lowPower = quality.respectBatterySaver && (power?.isPowerSaveMode == true),
            ),
        ) ?: return
        policyHud = "\npolicy ${decision.mode.summary} · ${decision.reason}"
        if (!decision.changed) {
            return
        }
        Log.i("Oyna", "policy ${decision.reason} ${decision.mode.summary}")
        val geometryChanged = decision.mode.width != quality.width ||
            decision.mode.height != quality.height ||
            decision.mode.codec != quality.codec
        if (geometryChanged) {
            quality = quality.copy(
                width = decision.mode.width,
                height = decision.mode.height,
                fps = decision.mode.fps,
                bitrateKbps = decision.mode.bitrateCapBps / 1_000,
                qualityPercent = decision.mode.cq,
                codec = decision.mode.codec,
            ).normalized()
            policyStartMode = decision.mode
            // Not saved; see the note in `startPolicySession`.
            runOnUiThread { restartSession() }
            return
        }
        if (decision.mode.fps != currentHostFps &&
            client?.setHostFrameRate(decision.mode.fps) == true
        ) {
            applyLiveFps(decision.mode.fps)
        }
        val kbps = decision.mode.bitrateCapBps / 1_000
        if (kbps < policyTargetBitrateKbps && client?.setHostBitrate(kbps) == true) {
            policyTargetBitrateKbps = kbps
        }
    }

    /**
     * Logs the host PTS audible at the AudioTrack hardware timestamp against
     * two video references: the last frame MediaCodec reported rendered, and
     * the frame whose submitted display slot covers this instant. The second
     * one tracks the screen; the render callback lands 1-2 frames later, so
     * using only that reference makes audio look earlier than it is.
     *
     * Positive offset means audio is ahead of video.
     */
    private fun logAudioSync() {
        val sync = audioPlayer?.syncSample()
        if (sync == null) {
            avHud = ""
            return
        }
        val videoPts = telemetry?.lastVideoPts ?: Long.MIN_VALUE
        val videoPresentNs = telemetry?.lastVideoPresentedNs ?: 0L
        val now = System.nanoTime()
        val videoAgeMs = if (videoPresentNs > 0) (now - videoPresentNs) / 1_000_000 else -1
        val audioTsAgeMs = (now - sync.timestampNs) / 1_000_000
        // Two references. `video_pts` is the frame MediaCodec reported last,
        // which lands 1-2 frames after scanout; `video_glass_pts` is the frame
        // whose submitted display slot covers this instant and is advanced to
        // the current time inside that slot. The glass reference is the one
        // that says what the viewer actually sees.
        val glassPts = telemetry?.scheduledVideoPts(now) ?: Long.MIN_VALUE
        val slot = telemetry?.scheduledVideoSlot(now)
        val slotPts = slot?.first ?: Long.MIN_VALUE
        val slotAgeMs = if (slot != null) (now - slot.second) / 1_000_000 else -1
        val offsetMs = if (videoPts != Long.MIN_VALUE) {
            (sync.hostPtsUs - videoPts) / 1_000.0
        } else {
            Double.NaN
        }
        val glassOffsetMs = if (glassPts != Long.MIN_VALUE) {
            (sync.hostPtsUs - glassPts) / 1_000.0
        } else {
            Double.NaN
        }
        val headGlassOffsetMs = if (glassPts != Long.MIN_VALUE) {
            (sync.headPtsUs - glassPts) / 1_000.0
        } else {
            Double.NaN
        }
        // The frame actually on screen is the slot's frame. glassPts advances
        // inside the slot and overstates content time by the slot age.
        val slotOffsetMs = if (slotPts != Long.MIN_VALUE) {
            (sync.hostPtsUs - slotPts) / 1_000.0
        } else {
            Double.NaN
        }
        if (!slotOffsetMs.isNaN() && audioTsAgeMs <= 500) {
            // A stale hardware timestamp after the sound stops must not keep
            // feeding the anchor old offsets (and video delay) forever.
            playbackClock?.onAvOffsetSample(slotOffsetMs)
        }
        avHud = if (glassOffsetMs.isNaN()) {
            ""
        } else {
            val sign = if (glassOffsetMs >= 0) "+" else ""
            "av ${sign}${"%.1f".format(Locale.US, glassOffsetMs)}ms " +
                "(rel ${"%.1f".format(Locale.US, offsetMs)}) " +
                "aq=${sync.queueMs} hw=${sync.hardwareLatencyMs} wl=${sync.writeLeadMs}"
        }
        val offsetText = if (offsetMs.isNaN()) "na" else "%.1f".format(Locale.US, offsetMs)
        val glassText = if (glassOffsetMs.isNaN()) "na" else "%.1f".format(Locale.US, glassOffsetMs)
        val headGlassText =
            if (headGlassOffsetMs.isNaN()) "na" else "%.1f".format(Locale.US, headGlassOffsetMs)
        Log.i(
            "OynaAvSync",
            "offset_ms=$offsetText offset_glass_ms=$glassText " +
                "offset_head_glass_ms=$headGlassText audio_pts=${sync.hostPtsUs} " +
                "head_pts=${sync.headPtsUs} head_vs_ts_ms=${sync.headVsTimestampMs} " +
                "video_pts=${if (videoPts == Long.MIN_VALUE) -1 else videoPts} " +
                "video_glass_pts=${if (glassPts == Long.MIN_VALUE) -1 else glassPts} " +
                "audio_frame=${sync.framePosition} audio_ts_age_ms=$audioTsAgeMs " +
                "audio_queue_ms=${sync.queueMs} target_lead_ms=${sync.targetLeadMs} " +
                "hw_latency_ms=${sync.hardwareLatencyMs} write_lead_ms=${sync.writeLeadMs} " +
                "buffered_ms=${sync.bufferedMs} write_head_pts=${sync.writeHeadPtsUs} " +
                "resyncs=${audioPlayer?.resyncCount ?: -1} " +
                "video_age_ms=$videoAgeMs video_slot_age_ms=$slotAgeMs",
        )
    }

    private fun stopSession() {
        openingDecoder?.cancel()
        openingDecoder = null
        openingClient?.first?.stop()
        openingClient = null
        if (ink != null) toggleDrawing()
        sessionStarted = false
        vsyncAligner?.stop()
        vsyncAligner = null
        releaseWifiLock()
        relativeDown = false
        gamepadJob?.cancel()
        gamepadJob = null
        gamepadX = 0f
        gamepadY = 0f
        gamepadScroll = 0f
        lastGamepadScrollAt = 0L
        sessionJob?.cancel()
        sessionJob = null
        clipboardDialog?.dismiss()
        clipboardFetch = null
        if (::touchPad.isInitialized) {
            touchPad.releaseAll()
            touchPad.showControls(false)
        }
        // A press that was held when the app went away must not stay held: send
        // a neutral snapshot before the detach, so the host sees the release
        // even if the detach frame is the one that is lost.
        pads?.updateTouchPad(GamepadReading())
        pads?.stop()
        pads = null
        stopModeClock()
        mode = SessionModeFfi.DESK
        modePinned = false
        files.connectionEnded()
        getSystemService(ClipboardManager::class.java)?.removePrimaryClipChangedListener(clipboardListener)
        syncStartPending = false
        if (incomingActive) {
            // The receiver already removed the partial files.
            incomingActive = false
            fileLabel = getString(R.string.files_incoming_stopped)
            fileDescription = fileLabel
        }
        client?.stop()
        client = null
        policy?.close()
        policy = null
        policyHud = ""
        decoder?.stop()
        decoder = null
        audioPlayer?.stop()
        audioPlayer = null
        playbackClock = null
        lastVideoSize = null
    }

    // MARK: Desk and Game mode (plan 02)

    /**
     * Tells the playout clock which mode it is in, so the audio target follows
     * (plan 12 M2). Called wherever [mode] changes.
     */
    private fun updateClockMode() {
        playbackClock?.mode = mode
        applyPolicyIntent()
    }

    /**
     * Tells the policy which mode the session is in (plan 02 M2).
     *
     * Game mode asks for `Latency`: frame rate over resolution, and the
     * smallest bitrate that keeps the picture. Desk mode goes back to the
     * person's own choice. Only frame rate and bitrate are applied here — a
     * geometry change would cost a reconnect, and the switch is supposed to be
     * free.
     */
    private fun applyPolicyIntent() {
        val current = policy ?: return
        val intent = if (mode == SessionModeFfi.GAME) StreamIntent.LATENCY else quality.intent
        val decision = current.setIntent(intent) ?: return
        policyHud = "\npolicy ${decision.mode.summary} · ${decision.reason}"
        Log.i("Oyna", "policy intent $intent for $mode")
        if (decision.mode.fps != currentHostFps &&
            client?.setHostFrameRate(decision.mode.fps) == true
        ) {
            applyLiveFps(decision.mode.fps)
        }
        val kbps = decision.mode.bitrateCapBps / 1_000
        if (kbps < policyTargetBitrateKbps && client?.setHostBitrate(kbps) == true) {
            policyTargetBitrateKbps = kbps
        }
    }

    /**
     * A person chose Desk or Game. This pins the mode for the session.
     */
    private fun selectMode(next: SessionModeFfi) {
        val active = client ?: return
        if (!active.features.value.game) return
        applyMode(next, ModeSourceFfi.MANUAL)
    }

    /** Hands the mode back to the automatic sources. */
    private fun setModeAuto() {
        val active = client ?: return
        if (!active.features.value.game) return
        val confirmed = modePolicy.clearPin(nowMs())
        if (confirmed != null) {
            active.sendMode(confirmed, ModeSourceFfi.AUTO)
            mode = confirmed
        }
        modePinned = modePolicy.pinned()
        updateClockMode()
    }

    /**
     * Feeds one mode event to the shared table and sends what it decided.
     *
     * The table is the rule: a manual choice pins, an automatic source is
     * ignored while pinned, and leaving game mode waits for both sources to be
     * gone for ten seconds. Sending only what it returns is what keeps the two
     * ends from flapping.
     */
    private fun applyMode(next: SessionModeFfi, source: ModeSourceFfi) {
        val active = client ?: return
        val confirmed = modePolicy.apply(next, source, nowMs())
        if (confirmed != null) {
            active.sendMode(confirmed, source)
        }
        modePinned = modePolicy.pinned()
        mode = modePolicy.mode()
        updateClockMode()
    }

    /**
     * Applies a `SET_MODE` the host sent, which is its confirmation.
     *
     * The viewer applies the host's confirmation, not its own request, so both
     * ends switch on the same frame boundary.
     */
    private fun receiveMode(next: SessionModeFfi, source: ModeSourceFfi) {
        modePolicy.apply(next, source, nowMs())
        val confirmed = modePolicy.mode()
        val changed = confirmed != mode
        mode = confirmed
        modePinned = modePolicy.pinned()
        updateClockMode()
        if (changed && source != ModeSourceFfi.MANUAL) {
            showModeChip(confirmed)
        }
    }

    /**
     * Runs the ten-second rule once a second.
     *
     * Leaving game mode is the only thing that needs a clock; entering it is
     * immediate, so a person who picks up a controller sees the switch at once.
     */
    private fun startModeClock() {
        modeClock?.cancel()
        modeClock = lifecycleScope.launch {
            while (isActive) {
                delay(1_000)
                val confirmed = modePolicy.tick(nowMs()) ?: continue
                client?.sendMode(confirmed, ModeSourceFfi.AUTO)
                mode = confirmed
                showModeChip(confirmed)
            }
        }
    }

    private fun stopModeClock() {
        modeClock?.cancel()
        modeClock = null
        modeChipJob?.cancel()
        modeChipJob = null
        modeLabel = null
    }

    private fun showModeMenu() {
        OynaDialog(this).setTitle(R.string.mode_description)
            .setItems(arrayOf(getString(R.string.mode_desk), getString(R.string.mode_game), getString(R.string.mode_auto))) { _, index ->
                when (index) {
                    0 -> selectMode(SessionModeFfi.DESK)
                    1 -> selectMode(SessionModeFfi.GAME)
                    2 -> setModeAuto()
                }
            }.setOnDismissListener { bumpControlsAutoHide() }.show()
    }

    /**
     * Shows "Game mode" for three seconds after an automatic switch, with an
     * Undo that pins the other mode.
     *
     * An automatic switch is never something that happened without a way back.
     */
    private fun showModeChip(confirmed: SessionModeFfi) {
        modeChipJob?.cancel()
        modeLabel = getString(
            if (confirmed == SessionModeFfi.GAME) R.string.mode_chip_game else R.string.mode_chip_desk,
        )
        modeChipJob = lifecycleScope.launch {
            delay(3_000)
            modeLabel = null
        }
    }

    private fun nowMs(): ULong = android.os.SystemClock.uptimeMillis().toULong()

    // MARK: Pointer capture (plan 07 M5)

    /**
     * Asks the window for the pointer, or lets it go.
     *
     * The state machine decides whether the request is worth making; this only
     * carries it out and shows the result.
     */
    private fun togglePointerCapture() {
        if (pointerCapture.isCaptured || pointerCapture.isRequested) {
            releasePointerCapture("the toolbar button")
            return
        }
        requestPointerCapture()
    }

    private fun requestPointerCapture() {
        if (ink != null) return
        if (!pointerCapture.request()) return
        // The window answers through the listener below; a refusal arrives as a
        // release with no capture in between.
        surfaceView.requestPointerCapture()
        updatePointerCaptureButton()
    }

    private fun releasePointerCapture(why: String) {
        if (!pointerCapture.release(why)) return
        surfaceView.releasePointerCapture()
        client?.sendRelative(0, 0, 0)
        updatePointerCaptureButton()
    }

    /**
     * Whether a mouse is attached.
     *
     * A pointer is only worth capturing when there is one, so the button stays
     * hidden on a phone with no mouse rather than offering a control that would
     * do nothing.
     */
    private fun hasPointer(): Boolean {
        val manager = getSystemService(android.hardware.input.InputManager::class.java) ?: return false
        return manager.inputDeviceIds.any { id ->
            val device = manager.getInputDevice(id) ?: return@any false
            val sources = device.sources
            sources and InputDevice.SOURCE_MOUSE == InputDevice.SOURCE_MOUSE ||
                sources and InputDevice.SOURCE_TOUCHPAD == InputDevice.SOURCE_TOUCHPAD
        }
    }

    private fun updatePointerCaptureButton() {
        captured = pointerCapture.isCaptured
    }

    /**
     * One captured pointer event: the mouse's own deltas, with no acceleration
     * and no window edge in the way.
     */
    private fun handleCapturedPointer(event: MotionEvent): Boolean {
        val active = client ?: return false
        val dx = event.getAxisValue(MotionEvent.AXIS_RELATIVE_X).roundToInt()
        val dy = event.getAxisValue(MotionEvent.AXIS_RELATIVE_Y).roundToInt()
        val buttons = hostButtonMask(event.buttonState)
        if (dx != 0 || dy != 0 || buttons != 0) {
            active.sendRelative(dx, dy, buttons)
        }
        return true
    }

    // MARK: The on-screen gamepad (plan 06)

    /**
     * Loads the layout for this orientation, from storage when there is one.
     *
     * The schema, the defaults and the validation are Rust; a stored layout
     * that this build cannot read falls back to the default rather than leaving
     * the person with no gamepad.
     */
    private fun loadTouchLayout() {
        val orientation = if (resources.configuration.orientation ==
            android.content.res.Configuration.ORIENTATION_PORTRAIT
        ) {
            OrientationFfi.PORTRAIT
        } else {
            OrientationFfi.LANDSCAPE
        }
        val stored = TouchPadLayoutStore.load(this, orientation)
        // The right half's job is part of the layout, so it is applied to the
        // layout the overlay draws rather than kept beside it.
        val rightSide = TouchPadLayoutStore.rightSide(this)
        if (stored.rightSide() != rightSide) {
            stored.setRightSide(rightSide)
        }
        // The larger-controls preset is one number on the layout, so a person
        // who needs bigger targets keeps the arrangement they made.
        stored.setScale(TouchPadLayoutStore.scale(this).toUShort())
        touchLayout = stored
        touchPad.setLayout(stored)
    }

    /** Stores the layout the overlay is drawing, after an edit. */
    private fun saveTouchLayout() {
        touchLayout?.let { TouchPadLayoutStore.save(this, it) }
    }

    /**
     * Enters or leaves the on-screen gamepad's editor (plan 06 M4).
     *
     * The pad is forced on screen while editing: a person arranging controls
     * with no controls in front of them has nothing to arrange.
     */
    private fun togglePadEditor() {
        if (!::touchPad.isInitialized) return
        editingPad = !editingPad
        touchPad.setEditing(editingPad)
        if (editingPad) {
            touchPad.showControls(true)
            showControls(true)
            Toast.makeText(this, R.string.touch_edit_hint, Toast.LENGTH_LONG).show()
        } else {
            updateTouchPadVisibility()
            bumpControlsAutoHide()
        }
    }

    /** Hides or shows the on-screen gamepad for this and later sessions. */
    private fun toggleTouchPadSetting() {
        if (editingPad) return
        TouchPadSetting.set(this, !TouchPadSetting.isOn(this))
        updateTouchPadVisibility()
    }

    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        updateTouchPadVisibility()
        bumpControlsAutoHide()
    }

    /**
     * Shows the on-screen gamepad when there is no physical pad in hand.
     *
     * The plan's rule: it hides while a real controller is attached and comes
     * back when it goes, so a person is never fighting two pads for the same
     * stick.
     */
    private fun updateTouchPadVisibility() {
        if (!::touchPad.isInitialized) return
        val active = pads
        // The pad is a landscape control: stretched over a portrait phone it
        // covered the picture and the session toolbar. In portrait the person
        // gets the picture and the trackpad gestures; turn the phone to play.
        val landscape = resources.configuration.orientation ==
            android.content.res.Configuration.ORIENTATION_LANDSCAPE
        val wanted = active != null &&
            client?.phase?.value == StreamClient.Phase.LIVE &&
            landscape &&
            !watchOnly &&
            TouchPadSetting.isOn(this) &&
            active.physicalCount == 0 &&
            touchPad.hasLayout
        if (wanted) {
            if (active.attachTouchPad() != null) {
                touchPad.showControls(true)
            }
        } else {
            touchPad.releaseAll()
            touchPad.showControls(false)
            active?.detachTouchPad()
        }
    }

    private fun restartSession() {
        stopSession()
        startSession()
    }

    /** Applies a host/playout/display frame-rate change without reconnecting. */
    private fun applyLiveFps(fps: Int) {
        currentHostFps = fps
        playbackClock?.setFrameRate(fps)
        telemetry?.updateFps(fps)
        applySurfaceCadence(fps)
        lastVideoSize?.takeIf { developer }?.let { size ->
            statusText = getString(
                R.string.status_stream,
                size.codec.label,
                size.width,
                size.height,
                fps,
                size.transport,
            )
        }
    }

    /**
     * Updates SurfaceFlinger/ARR votes after a live frame-rate change.
     *
     * The vote is the stream's rate capped by the panel: asking a 60 Hz panel
     * for 120 is a vote the system cannot honour, and some ROMs answer it by
     * dropping the surface.
     */
    private fun applySurfaceCadence(fps: Int) {
        val cadence = DisplayRefresh.cadence(fps, maxDisplayHz())
        if (Build.VERSION.SDK_INT >= 35) {
            runCatching { surfaceView.requestedFrameRate = cadence }
                .onFailure { Log.w("Oyna", "requestedFrameRate failed", it) }
        }
        val active = surface.value
        if (active != null && surfaceView is SurfaceView) {
            runCatching {
                active.setFrameRate(
                    cadence,
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                )
            }.onFailure { Log.w("Oyna", "setFrameRate failed", it) }
        }
        applyPreferredMode(fps)
    }

    /**
     * Asks the panel for the highest mode at the picture's size (plan 08 M5).
     *
     * A phone with a 120 Hz panel does not run at 120 Hz by default: the system
     * picks a mode for its own reasons, and a stream at 120 fps on a 60 Hz mode
     * judders. The mode is chosen at the picture's own size so the compositor
     * does not scale every frame.
     */
    private fun applyPreferredMode(fps: Int) {
        val size = lastVideoSize ?: return
        val modes = runCatching {
            display?.supportedModes.orEmpty().map {
                DisplayMode(
                    id = it.modeId,
                    width = it.physicalWidth,
                    height = it.physicalHeight,
                    hz = it.refreshRate.roundToInt(),
                )
            }
        }.getOrDefault(emptyList())
        val best = DisplayRefresh.bestMode(modes, size.width, size.height, fps) ?: return
        val attributes = window.attributes
        if (attributes.preferredDisplayModeId == best.id) return
        attributes.preferredDisplayModeId = best.id
        runCatching { window.attributes = attributes }
            .onFailure { Log.w("Oyna", "preferredDisplayModeId failed", it) }
    }

    /** Highest panel refresh rate advertised by the display's supported modes. */
    private fun maxDisplayHz(): Int {
        val targetDisplay = display ?: getSystemService(DisplayManager::class.java)
            ?.getDisplay(Display.DEFAULT_DISPLAY)
        val maxSupported = runCatching {
            targetDisplay?.supportedModes?.maxOfOrNull { it.refreshRate.roundToInt() }
        }.getOrNull()
        return (maxSupported ?: currentDisplayHz()).coerceIn(30, 240)
    }

    /** Active panel rate; this is the hard upper bound for a stream. */
    private fun currentDisplayHz(): Int {
        val rate = display?.refreshRate
            ?: getSystemService(DisplayManager::class.java)
                ?.getDisplay(Display.DEFAULT_DISPLAY)
                ?.refreshRate
            ?: 60f
        return rate.roundToInt().coerceIn(30, 240)
    }

    /**
     * Device-driven frame-rate choices: 30/60 plus every native display mode
     * up to the panel's highest refresh rate. Manual quality always exposes the
     * panel's full range so a source-limited warm-up on a static desktop never
     * hides 60 fps (or 90/120 fps) from the person choosing manually.
     */
    private fun displayFrameRates(): List<Int> {
        val native = runCatching {
            display?.supportedModes?.map { it.refreshRate.roundToInt() }.orEmpty()
        }.getOrDefault(emptyList())
        return DisplayRefresh.rates(maxDisplayHz(), native, quality.fps)
    }

    /**
     * Records what the decoder sustained in its first second (plan 08 M6).
     *
     * A decoder's advertised frame rate is a capability range, not a
     * measurement: a phone that says it does 120 fps at 1080p may do 90 with a
     * game's bitrate and its own thermal budget. The measurement is cached per
     * device, so the next session's policy asks for a rate the decoder has
     * shown it can keep up with.
     */
    private fun recordDecodeWarmUp(codec: VideoCodec, width: Int, height: Int, fps: Int) {
        val budget = DecodeBudgetStore.load(this)
        budget.record(DecodeBudgetStore.codecOf(codec), width.toUInt(), height.toUInt(), fps.toUInt())
        DecodeBudgetStore.save(this, budget)
        val ceiling = budget.ceiling(DecodeBudgetStore.codecOf(codec), width.toUInt(), height.toUInt())
        Log.i("Oyna", "decode budget: ${codec.label} ${width}x$height measured $fps fps, ceiling $ceiling")
    }

    /**
     * A decoder can reject a size the host is happy to encode. Retry once at
     * the largest size Android decoders reliably support here instead of
     * leaving the user on a black screen while keyframes loop.
     */
    private fun handleDecoderUnsupported() {
        val nextCodec = CodecNegotiation.nextAfterReject(quality.codec) { option ->
            DecoderCapabilities.manualSupports(option, quality.width, quality.height)
        }
        if (nextCodec != null) {
            val rejected = quality.summary
            val nextQuality = quality.copy(codec = nextCodec, automaticQuality = false)
            policyStartMode = null
            quality = nextQuality
            StreamQuality.save(this, nextQuality)
            Toast.makeText(
                this,
                getString(R.string.decoder_fallback, rejected, nextQuality.summary),
                Toast.LENGTH_LONG,
            ).show()
            if (sessionStarted) {
                restartSession()
            }
            return
        }
        val fallback = when {
            quality.width > 1920 || quality.height > 1080 ->
                quality.copy(width = 1920, height = 1080).normalized()
            quality.width > 1280 || quality.height > 720 ->
                quality.copy(width = 1280, height = 720).normalized()
            else -> null
        }
        if (fallback == null) {
            Toast.makeText(this, R.string.decoder_unsupported, Toast.LENGTH_LONG).show()
            return
        }
        val rejected = quality.summary
        // A decoder that rejected the size is stronger evidence than any
        // capability claim. Keep the manual fallback instead of letting the
        // policy choose the same unsupported mode again.
        val nextQuality = fallback.copy(automaticQuality = false)
        policyStartMode = null
        quality = nextQuality
        StreamQuality.save(this, nextQuality)
        Toast.makeText(
            this,
            getString(R.string.decoder_fallback, rejected, nextQuality.summary),
            Toast.LENGTH_LONG,
        ).show()
        if (sessionStarted) {
            restartSession()
        }
    }

    private fun showQuality() {
        val codec = quality.codec
        val hardwareResolutions = StreamQuality.resolutions.filter {
            DecoderCapabilities.manualSupports(codec, it.width, it.height)
        }.ifEmpty { StreamQuality.resolutions }
        val resolutions = hardwareResolutions.toMutableList()
        val currentSupported = resolutions.any {
            it.width == quality.width && it.height == quality.height
        }
        if (!currentSupported) {
            val label = if (DecoderCapabilities.manualSupports(
                    codec,
                    quality.width,
                    quality.height,
                )
            ) {
                getString(R.string.quality_custom)
            } else {
                getString(R.string.quality_unsupported)
            }
            resolutions.add(
                0,
                StreamQuality.Resolution(label, quality.width, quality.height),
            )
        }
        val resolutionIndex = resolutions.indexOfFirst {
            it.width == quality.width && it.height == quality.height
        }.coerceAtLeast(0)
        val resolutionLabels = resolutions.map { "${it.label} (${it.width}x${it.height})" }

        // Offer the panel's actual modes, not a fixed 90/120/144 list.
        val fpsValues = displayFrameRates()
        val selectedFps = fpsValues.lastOrNull { it <= quality.fps } ?: fpsValues.first()
        val fpsLabels = fpsValues.map { "$it fps" }
        val qualityValues = (listOf(60, 72, 84, 92) + quality.qualityPercent).distinct().sorted()
        fun qualityLabel(value: Int): String = when (value) {
            60 -> getString(R.string.quality_cq_efficient)
            72 -> getString(R.string.quality_cq_balanced)
            84 -> getString(R.string.quality_cq_sharp)
            92 -> getString(R.string.quality_cq_maximum)
            else -> getString(R.string.quality_cq_value, value)
        }
        val qualityLabels = qualityValues.map(::qualityLabel)
        val codecOptions = VideoCodec.entries
        val codecLabels = codecOptions.map { option ->
            when (option) {
                VideoCodec.H264 -> getString(R.string.quality_codec_h264)
                VideoCodec.HEVC -> getString(R.string.quality_codec_hevc)
                VideoCodec.AV1 -> getString(R.string.quality_codec_av1)
            }
        }

        var automatic by mutableStateOf(quality.automaticQuality)
        var respectBattery by mutableStateOf(quality.respectBatterySaver)
        val intentValues = StreamIntent.entries
        val profile = QualityChoice(intentValues.map { getString(it.title) }, intentValues.indexOf(quality.intent))
        val resolutionChoice = QualityChoice(resolutionLabels, resolutionIndex)
        val fpsChoice = QualityChoice(fpsLabels, fpsValues.indexOf(selectedFps))
        val bitrateValues = (listOf(4_000, 8_000, 12_000, 20_000, 35_000, 50_000) + quality.bitrateKbps)
            .distinct()
            .sorted()
        val bitrateLabels = bitrateValues.map { kbps ->
            if (kbps % 1_000 == 0) "${kbps / 1_000} Mbps" else "${kbps} kbps"
        }
        val rate = QualityChoice(bitrateLabels, bitrateValues.indexOf(quality.bitrateKbps))
        val cq = QualityChoice(qualityLabels, qualityValues.indexOf(quality.qualityPercent))
        val jitterValues = (listOf(70, 150, 300) + quality.maxJitterMs).distinct().sorted()
        fun jitterLabel(value: Int): String = when (value) {
            70 -> getString(R.string.quality_jitter_low)
            150 -> getString(R.string.quality_jitter_balanced)
            300 -> getString(R.string.quality_jitter_smooth)
            else -> getString(R.string.quality_jitter_value, value)
        }
        val jitter = QualityChoice(jitterValues.map(::jitterLabel), jitterValues.indexOf(quality.maxJitterMs))
        val codecChoice = QualityChoice(codecLabels, codecOptions.indexOf(quality.codec))
        menuOpen = true
        root.removeCallbacks(autoHideControls)
        val dialog = OynaDialog(this).setTitle(R.string.quality_title)
            .content {
                Option(getString(R.string.quality_automatic), automatic) { automatic = it }
                Option(getString(R.string.quality_respect_battery_saver), respectBattery) { respectBattery = it }
                profile.Picker(getString(R.string.quality_profile), automatic)
                resolutionChoice.Picker(getString(R.string.quality_resolution), !automatic)
                fpsChoice.Picker(getString(R.string.quality_fps_display, maxDisplayHz()), !automatic)
                rate.Picker(getString(R.string.quality_bitrate_max), !automatic)
                cq.Picker(getString(R.string.quality_cq), !automatic)
                jitter.Picker(getString(R.string.quality_jitter), !automatic)
                codecChoice.Picker(getString(R.string.quality_codec), !automatic)
                Text(getString(R.string.quality_help))
                Text(getString(R.string.quality_note))
            }
            .setNegativeButton(android.R.string.cancel, null)
            .setOnDismissListener {
                menuOpen = false
                bumpControlsAutoHide()
            }
        dialog.validate(R.string.quality_apply) {
            val automaticMode = automatic
            val selectedIntent = intentValues[profile.index]
            val bitrate = bitrateValues[rate.index]
            val resolution = resolutions[resolutionChoice.index]
            val selectedCodec = codecOptions[codecChoice.index]
            if (!automaticMode && !DecoderCapabilities.manualSupports(
                    selectedCodec,
                    resolution.width,
                    resolution.height,
                )
            ) {
                Toast.makeText(
                    this@MainActivity,
                    getString(R.string.quality_codec_unavailable, selectedCodec.label),
                    Toast.LENGTH_LONG,
                ).show()
                return@validate
            }
            val updated = if (automaticMode) {
                quality.copy(
                    automaticQuality = true,
                    intent = selectedIntent,
                    respectBatterySaver = respectBattery,
                )
            } else {
                StreamQuality(
                    width = resolution.width,
                    height = resolution.height,
                    fps = fpsValues[fpsChoice.index],
                    bitrateKbps = bitrate,
                    qualityPercent = qualityValues[cq.index],
                    codec = selectedCodec,
                    maxJitterMs = jitterValues[jitter.index],
                    automaticQuality = false,
                    intent = selectedIntent,
                    respectBatterySaver = respectBattery,
                ).normalized()
            }
            val previous = quality
            val modeChanged = updated.automaticQuality != previous.automaticQuality ||
                updated.intent != previous.intent
            quality = updated
            StreamQuality.save(this@MainActivity, updated)
            dialog.dismiss()
            if (sessionStarted) {
                if (automaticMode) {
                    if (modeChanged) {
                        policyStartMode = null
                        restartSession()
                    }
                } else if (modeChanged) {
                    policyStartMode = null
                    restartSession()
                } else {
                    val liveFieldsOnly = updated.copy(
                        fps = previous.fps,
                        bitrateKbps = previous.bitrateKbps,
                    ) == previous
                    val live = liveFieldsOnly &&
                        (updated.fps == previous.fps ||
                            client?.setHostFrameRate(updated.fps) == true) &&
                        (updated.bitrateKbps == previous.bitrateKbps ||
                            client?.setHostBitrate(updated.bitrateKbps) == true)
                    if (live) {
                        if (updated.fps != previous.fps) {
                            applyLiveFps(updated.fps)
                        }
                        Toast.makeText(
                            this@MainActivity,
                            if (updated.fps != previous.fps) {
                                getString(R.string.frame_rate_applied, updated.fps)
                            } else {
                                getString(R.string.settings_applied)
                            },
                            Toast.LENGTH_SHORT,
                        ).show()
                    } else {
                        restartSession()
                    }
                }
            }
        }.show()
    }

    private fun showPairing() {
        val input = FormField(pairingCode.orEmpty())
        val dialog = OynaDialog(this).setTitle(R.string.pairing_title)
            .setMessage(R.string.pairing_help)
            .setNegativeButton(android.R.string.cancel, null)
        dialog.content {
            input.Input(getString(R.string.pairing_hint), secret = true)
            OutlinedButton({ dialog.dismiss(); pairThisDevice() }) { Text(getString(R.string.add_title, deviceName)) }
        }
        if (pairingCode != null) dialog.setNeutralButton(R.string.pairing_clear) { _, _ ->
            pairingCode = null
            restartSession()
        }
        dialog.validate(R.string.pairing_apply) {
            val code = input.value.trim()
            if (PairingKey.parse(code) == null) input.error = getString(R.string.pairing_invalid)
            else {
                pairingCode = code
                dialog.dismiss()
                restartSession()
            }
        }.show()
    }

    private fun gradeColor(grade: LinkGradeFfi): Int = when (grade) {
        LinkGradeFfi.GOOD -> 0xFF34C759.toInt()
        LinkGradeFfi.FAIR -> 0xFFFFD60A.toInt()
        LinkGradeFfi.POOR -> 0xFFFF453A.toInt()
    }

    private fun gradeWord(grade: LinkGradeFfi): String = getString(
        when (grade) {
            LinkGradeFfi.GOOD -> R.string.link_good
            LinkGradeFfi.FAIR -> R.string.link_fair
            LinkGradeFfi.POOR -> R.string.link_poor
        },
    )

    /** One second of numbers into the shared grader; the dot and a once-a-session hint follow it. */
    private fun gradeLink(report: StreamTelemetry.Report) {
        val stream = client ?: return
        if (stream.phase.value != StreamClient.Phase.LIVE) return
        val health = linkHealth ?: LinkHealthHandle().also { linkHealth = it }
        val grade = health.sample(stream.takeLinkSample(report.presentedFps, report.droppedFrames))
        val hint = health.takeSlowHint()
        runOnUiThread {
            if (client !== stream) return@runOnUiThread
            val changed = grade != linkGrade
            linkGrade = grade
            if (changed && stream.phase.value == StreamClient.Phase.LIVE) {
                linkColor = gradeColor(grade)
                linkWord = gradeWord(grade)
            }
            if (hint) {
                Toast.makeText(this, R.string.link_slow_hint, Toast.LENGTH_LONG).show()
            }
        }
    }

    /** Plain words for where the session is (§3, F8). Technical text only with details on. */
    private fun showPhase(stream: StreamClient, phase: StreamClient.Phase) {
        if (client !== stream) return
        if (phase != StreamClient.Phase.CONNECTING && phase != StreamClient.Phase.LIVE) mountControls.run()
        updateTouchPadVisibility()
        root.removeCallbacks(hideStatus)
        if (phase != StreamClient.Phase.RECONNECTING) root.removeCallbacks(showUnreachable)
        if (phase == StreamClient.Phase.RECONNECTING) {
            // A fresh grade after the link comes back; the slow hint stays once a session.
            linkHealth?.resetAfterReconnect()
            linkGrade = LinkGradeFfi.GOOD
        }
        val dotColor = when (phase) {
            StreamClient.Phase.LIVE -> gradeColor(linkGrade)
            StreamClient.Phase.CONNECTING,
            StreamClient.Phase.RECONNECTING,
            StreamClient.Phase.NEEDS_ADD -> 0xFFFF9F0A.toInt()
            StreamClient.Phase.SHARING_OFF,
            StreamClient.Phase.UNREACHABLE,
            StreamClient.Phase.ENDED -> 0xFFFF453A.toInt()
        }
        linkColor = dotColor
        linkWord = if (phase == StreamClient.Phase.LIVE) gradeWord(linkGrade) else null
        if (phase != StreamClient.Phase.LIVE) {
            if (!controlsVisible) showControls(true)
            root.removeCallbacks(autoHideControls)
            statusVisible = true
        }
        when (phase) {
            StreamClient.Phase.CONNECTING -> if (!developer) statusText = getString(R.string.session_opening, deviceName)
            StreamClient.Phase.LIVE -> {
                hasBeenLive = true
                if (developer) {
                    statusVisible = true
                } else {
                    statusVisible = false
                }
                bumpControlsAutoHide()
                if (!OnboardingPrefs.hasSeenHint(this, OnboardingPrefs.HINT_FIRST_SESSION)) {
                    OnboardingPrefs.markHintSeen(this, OnboardingPrefs.HINT_FIRST_SESSION)
                    Toast.makeText(this, R.string.hint_three_finger_controls, Toast.LENGTH_LONG).show()
                }
            }
            StreamClient.Phase.RECONNECTING -> {
                // F8: after 5 s say so plainly; the session stays open and keeps trying.
                if (!developer) statusText = getString(R.string.session_reconnecting)
                root.removeCallbacks(showUnreachable)
                root.postDelayed(showUnreachable, 5_000)
            }
            StreamClient.Phase.SHARING_OFF -> {
                if (!developer) statusText = getString(R.string.session_sharing_off, deviceName)
            }
            StreamClient.Phase.UNREACHABLE -> {
                if (!developer) statusText = getString(R.string.session_firewall_or_unreachable, deviceName)
            }
            StreamClient.Phase.NEEDS_ADD -> {
                if (!developer) statusText = getString(R.string.session_needs_add, deviceName)
                if (!addAttempted) {
                    addAttempted = true
                    addThisDevice(stream)
                }
            }
            // A typed failure (an old version) already says what happened and what to do.
            StreamClient.Phase.ENDED -> if (!developer && stream.failure.value == null) {
                statusText = getString(R.string.session_ended)
            }
        }
    }

    /**
     * F2: both screens show the same six digits and emblems. The other device
     * must be waiting to add one (its person chose Add a device).
     */
    private fun addThisDevice(stream: StreamClient) {
        lifecycleScope.launch {
            statusVisible = true
            statusText = getString(R.string.add_waiting, deviceName)
            // A scanned code needs no digits compared, and a web page or another
            // app can open the same link, so one from outside Oyna asks first.
            val scanned = intent.getStringExtra("scanned")
            if (scanned != null && !ScannedHere.has(scanned) && !confirmScanned()) return@launch finish()
            val result = runCatching { stream.pairDevice(scanned) { comparison -> askPairingComparison(comparison) } }
            result.exceptionOrNull()?.let { Log.e("Oyna", "device pairing failed", it) }
            val outcome = result.getOrNull()
            val pairResult = outcome?.result
            pairingSheet?.finish(
                added = pairResult?.isStored == true,
                once = pairResult == PairResult.ONCE,
                downgradedFromMine = outcome?.downgradedFromMine == true,
            )
            pairingSheet = null
            if (outcome?.downgradedFromMine == true) {
                Toast.makeText(this@MainActivity, R.string.pair_downgraded_from_mine, Toast.LENGTH_LONG).show()
            }
            if (client !== stream) return@launch
            when {
                pairResult?.isStored == true || pairResult == PairResult.ONCE -> {
                    val authenticatedName = outcome.peerName?.trim()?.takeIf { it.isNotEmpty() }
                    if (authenticatedName != null) {
                        deviceName = authenticatedName
                    }
                    if (pairResult.isStored) {
                        RememberedDevices(this@MainActivity).remember(
                            RememberedDevices.Entry(
                                name = deviceName,
                                host = host,
                                port = port,
                                serviceName = serviceName,
                            ),
                        )
                    }
                    statusText = getString(R.string.session_opening, deviceName)
                    restartSession()
                }
                else -> {
                    val message = if (result.isFailure && scanned != null) {
                        getString(R.string.add_scan_failed, deviceName)
                    } else if (result.isFailure) {
                        getString(R.string.add_failed, deviceName)
                    } else {
                        getString(R.string.add_cancelled, deviceName)
                    }
                    statusText = message
                    OynaDialog(this@MainActivity)
                        .setTitle(getString(R.string.add_title, deviceName))
                        .setMessage(message)
                        .setPositiveButton(android.R.string.ok) { _, _ -> finish() }
                        .setCancelable(false)
                        .show()
                }
            }
        }
    }

    private suspend fun confirmScanned(): Boolean {
        val answer = CompletableDeferred<Boolean>()
        OynaDialog(this)
            .setTitle(getString(R.string.add_title, deviceName))
            .setMessage(R.string.add_scanned_message)
            .setPositiveButton(R.string.card_add) { _, _ -> answer.complete(true) }
            .setNegativeButton(android.R.string.cancel, null)
            .setOnDismissListener { answer.complete(false) }
            .show()
        return answer.await()
    }

    /** Developer path: the pairing control in the session toolbar. */
    private fun pairThisDevice() {
        val active = client
        if (active == null) {
            Toast.makeText(this, getString(R.string.session_opening, deviceName), Toast.LENGTH_SHORT).show()
            return
        }
        addThisDevice(active)
    }

    /** The open pairing sheet, ended by [addThisDevice] with the result. */
    private var pairingSheet: PairingSheet? = null

    private suspend fun askPairingComparison(comparison: PairingComparison): PairingChoice =
        withContext(Dispatchers.Main) {
            val answer = CompletableDeferred<PairingChoice>()
            pairingSheet = PairingSheet(
                this@MainActivity,
                comparison,
                deviceName,
                // Cancel while it waits: leave, which ends the connection and the pairing.
                onCancel = { finish() },
            ) { answer.complete(it) }.also { it.show() }
            answer.await()
        }

    private fun handleTouch(view: View, event: MotionEvent): Boolean {
        ink?.let { drawing ->
            val begin = event.actionMasked == MotionEvent.ACTION_DOWN
            if (begin || event.actionMasked == MotionEvent.ACTION_MOVE) {
                drawing.mark(begin, event.x, event.y)
                if (!watchOnly && !intent.getBooleanExtra("oneOff", false) && (begin || event.eventTime - lastMark >= 10)) {
                    lastMark = event.eventTime
                    val (x, y) = mapTouch(view, event.x, event.y)
                    val nx = x.toLong() * 65535 / max(1, inputWidth)
                    val ny = y.toLong() * 65535 / max(1, inputHeight)
                    client?.drawMark(if (begin) 33 else 34, (nx.toInt() shl 16) or ny.toInt())
                }
            }
            return true
        }
        val active = client ?: return true
        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) {
            return handleMouseTouch(active, event)
        }
        if (inputWidth <= 0 || inputHeight <= 0) {
            return true
        }
        val action = event.actionMasked
        if (action == MotionEvent.ACTION_DOWN) {
            hideKeyboard()
            scrolling = false
            twoFingerMode = TwoFingerMode.NONE
            threeFingerDown = false
            threeFingerMoved = false
            swallowUntilUp = false
            relativeDown = false
            if (trackpadMode) {
                view.requestFocus()
                applyTrackpad(active, view, trackpad.down(event.getX(0), event.getY(0), SystemClock.uptimeMillis()))
                return true
            }
            if (relativeMode) {
                relativeLastX = event.getX(0)
                relativeLastY = event.getY(0)
                relativeRemainderX = 0f
                relativeRemainderY = 0f
                relativeDown = true
                view.requestFocus()
                active.sendRelative(0, 0, 1)
                return true
            }
        }
        if (threeFingerDown) {
            when (action) {
                MotionEvent.ACTION_MOVE -> {
                    val cx = averageX(event)
                    val cy = averageY(event)
                    if (hypot((cx - threeFingerStartX).toDouble(), (cy - threeFingerStartY).toDouble()) > 24.px) {
                        threeFingerMoved = true
                    }
                }
                MotionEvent.ACTION_UP -> {
                    val elapsed = SystemClock.uptimeMillis() - threeFingerDownAtMs
                    if (!threeFingerMoved && elapsed <= 450L) {
                        showControls(!controlsVisible)
                    }
                    threeFingerDown = false
                    scrolling = false
                    twoFingerMode = TwoFingerMode.NONE
                    swallowUntilUp = false
                }
                MotionEvent.ACTION_CANCEL -> {
                    threeFingerDown = false
                    scrolling = false
                    twoFingerMode = TwoFingerMode.NONE
                    swallowUntilUp = false
                }
            }
            return true
        }
        if (swallowUntilUp) {
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                swallowUntilUp = false
            }
            return true
        }
        if (action == MotionEvent.ACTION_POINTER_DOWN && event.pointerCount == 3) {
            threeFingerDown = true
            threeFingerDownAtMs = SystemClock.uptimeMillis()
            threeFingerStartX = averageX(event)
            threeFingerStartY = averageY(event)
            threeFingerMoved = false
            scrolling = false
            twoFingerMode = TwoFingerMode.NONE
            if (relativeDown) {
                active.sendRelative(0, 0, 0)
                relativeDown = false
            }
            return true
        }
        if (action == MotionEvent.ACTION_POINTER_DOWN && event.pointerCount == 2) {
            twoFingerDownAtMs = SystemClock.uptimeMillis()
            if (trackpadMode) applyTrackpad(active, view, trackpad.cancel())
            scrolling = true
            scrollAccum = 0f
            val cx = averageX(event)
            val cy = averageY(event)
            val span = twoFingerSpan(event)
            scrollLastY = cy
            twoFingerStartSpan = span
            twoFingerLastSpan = span
            twoFingerStartY = cy
            twoFingerLastX = cx
            twoFingerLastY = cy
            twoFingerMode = if (zoomScale > SessionViewport.ZOOM_EPSILON) {
                TwoFingerMode.ZOOM_PAN
            } else {
                TwoFingerMode.UNDECIDED
            }
            if (relativeMode) {
                if (relativeDown) {
                    active.sendRelative(0, 0, 0)
                    relativeDown = false
                }
            } else if (!trackpadMode) {
                val point = mapTouch(view, event.getX(0), event.getY(0))
                active.sendPointer(point.first, point.second, 0, 2)
            }
            return true
        }
        if (scrolling) {
            if (action == MotionEvent.ACTION_MOVE && event.pointerCount >= 2) {
                val cx = averageX(event)
                val cy = averageY(event)
                val span = twoFingerSpan(event)
                if (twoFingerMode == TwoFingerMode.UNDECIDED) {
                    val spanDelta = abs(span - twoFingerStartSpan)
                    val yDelta = abs(cy - twoFingerStartY)
                    val xDelta = abs(cx - twoFingerLastX)
                    if (spanDelta > 16.px || (scaleMode == DisplayScaleMode.FILL && xDelta > 16.px)) {
                        twoFingerMode = TwoFingerMode.ZOOM_PAN
                    } else if (yDelta > 12.px) {
                        twoFingerMode = TwoFingerMode.SCROLL
                    }
                }
                if (twoFingerMode == TwoFingerMode.ZOOM_PAN) {
                    val scaleFactor = if (twoFingerLastSpan > 1f) span / twoFingerLastSpan else 1f
                    val nextZoom = (zoomScale * scaleFactor)
                        .coerceIn(SessionViewport.MIN_ZOOM, SessionViewport.MAX_ZOOM)
                    val zoomRatio = if (zoomScale > 0.01f) nextZoom / zoomScale else 1f
                    val dx = cx - twoFingerLastX
                    val dy = cy - twoFingerLastY
                    val centerX = videoContainer.width / 2f
                    val centerY = videoContainer.height / 2f
                    // Keep the pinch midpoint stationary while zooming, then apply pan delta.
                    panX = (panX - (cx - centerX)) * zoomRatio + (cx - centerX) + dx
                    panY = (panY - (cy - centerY)) * zoomRatio + (cy - centerY) + dy
                    zoomScale = nextZoom
                    applyViewportTransform()
                } else if (twoFingerMode == TwoFingerMode.SCROLL) {
                    scrollAccum += cy - scrollLastY
                    val point = if (trackpadMode) {
                        Pair(lastPointerX, lastPointerY)
                    } else {
                        mapTouch(view, event.getX(0), event.getY(0))
                    }
                    while (scrollAccum <= -60f) {
                        if (relativeMode) {
                            active.sendRelative(0, 0, 0, scrollY = 120)
                        } else {
                            active.sendPointer(point.first, point.second, 0, 3, scrollY = 120)
                        }
                        scrollAccum += 60f
                    }
                    while (scrollAccum >= 60f) {
                        if (relativeMode) {
                            active.sendRelative(0, 0, 0, scrollY = -120)
                        } else {
                            active.sendPointer(point.first, point.second, 0, 3, scrollY = -120)
                        }
                        scrollAccum -= 60f
                    }
                }
                scrollLastY = cy
                twoFingerLastSpan = span
                twoFingerLastX = cx
                twoFingerLastY = cy
            } else if (action == MotionEvent.ACTION_POINTER_UP) {
                if (trackpadMode && twoFingerMode == TwoFingerMode.UNDECIDED) {
                    val held = SystemClock.uptimeMillis() - twoFingerDownAtMs
                    applyTrackpad(active, view, trackpad.twoFingerTap(held, moved = false))
                }
                if (twoFingerMode == TwoFingerMode.ZOOM_PAN && zoomScale <= SessionViewport.ZOOM_EPSILON) {
                    resetZoom()
                }
                scrolling = false
                twoFingerMode = TwoFingerMode.NONE
                swallowUntilUp = true
                relativeDown = false
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                if (twoFingerMode == TwoFingerMode.ZOOM_PAN && zoomScale <= SessionViewport.ZOOM_EPSILON) {
                    resetZoom()
                }
                scrolling = false
                twoFingerMode = TwoFingerMode.NONE
                swallowUntilUp = false
                relativeDown = false
            }
            return true
        }
        if (trackpadMode) {
            when (action) {
                MotionEvent.ACTION_MOVE ->
                    applyTrackpad(active, view, trackpad.move(event.getX(0), event.getY(0)))
                MotionEvent.ACTION_UP -> {
                    applyTrackpad(active, view, trackpad.up(SystemClock.uptimeMillis()))
                    view.performClick()
                }
                MotionEvent.ACTION_CANCEL -> applyTrackpad(active, view, trackpad.cancel())
            }
            return true
        }
        if (relativeMode) {
            if (action == MotionEvent.ACTION_MOVE && relativeDown) {
                val deltaX = event.getX(0) - relativeLastX
                val deltaY = event.getY(0) - relativeLastY
                relativeLastX = event.getX(0)
                relativeLastY = event.getY(0)
                val scaledX = deltaX * RELATIVE_SENSITIVITY + relativeRemainderX
                val scaledY = deltaY * RELATIVE_SENSITIVITY + relativeRemainderY
                val dx = scaledX.toInt()
                val dy = scaledY.toInt()
                relativeRemainderX = scaledX - dx
                relativeRemainderY = scaledY - dy
                if (dx != 0 || dy != 0) {
                    applyRelative(dx, dy)
                    active.sendRelative(dx, dy, 1)
                }
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                if (relativeDown) {
                    active.sendRelative(0, 0, 0)
                    relativeDown = false
                }
                if (action == MotionEvent.ACTION_UP) {
                    view.performClick()
                }
            }
            return true
        }
        if (action != MotionEvent.ACTION_DOWN && action != MotionEvent.ACTION_MOVE &&
            action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL
        ) {
            return true
        }
        val point = mapTouch(view, event.getX(0), event.getY(0))
        when (action) {
            MotionEvent.ACTION_DOWN -> {
                view.requestFocus()
                active.sendPointer(point.first, point.second, 1, 1)
            }
            MotionEvent.ACTION_MOVE -> {
                active.sendPointer(point.first, point.second, 1, 0)
            }
            else -> {
                active.sendPointer(point.first, point.second, 0, 2)
                if (action == MotionEvent.ACTION_UP) {
                    view.performClick()
                }
            }
        }
        return true
    }

    /**
     * Button-held mouse movement arrives through the touch pipeline; hover,
     * scroll, and press/release arrive through onGenericMotionEvent. Do not
     * send press here (that path already does) but do forward drag moves.
     */
    private fun handleMouseTouch(active: StreamClient, event: MotionEvent): Boolean {
        val action = event.actionMasked
        val buttons = hostButtonMask(event.buttonState)
        when (action) {
            MotionEvent.ACTION_DOWN -> {
                mouseLastX = event.getX(0)
                mouseLastY = event.getY(0)
            }
            MotionEvent.ACTION_MOVE -> {
                if (relativeMode) {
                    val dx = event.getX(0) - mouseLastX
                    val dy = event.getY(0) - mouseLastY
                    mouseLastX = event.getX(0)
                    mouseLastY = event.getY(0)
                    val scaledX = (dx * RELATIVE_SENSITIVITY).roundToInt()
                    val scaledY = (dy * RELATIVE_SENSITIVITY).roundToInt()
                    if (scaledX != 0 || scaledY != 0) {
                        applyRelative(scaledX, scaledY)
                        active.sendRelative(scaledX, scaledY, if (buttons != 0) buttons else 1)
                    }
                } else {
                    val point = mapTouch(surfaceView, event.getX(0), event.getY(0))
                    if (pendingMousePress) {
                        active.sendPointer(
                            point.first,
                            point.second,
                            pendingMouseButtons,
                            1,
                        )
                        pendingMousePress = false
                    }
                    active.sendPointer(
                        point.first,
                        point.second,
                        if (buttons != 0) buttons else 1,
                        0,
                    )
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (relativeMode) {
                    active.sendRelative(0, 0, 0)
                } else {
                    if (pendingMousePress) {
                        active.sendPointer(pointerX(), pointerY(), pendingMouseButtons, 1)
                        pendingMousePress = false
                    }
                    active.sendPointer(pointerX(), pointerY(), 0, 2)
                }
            }
            else -> return true
        }
        return true
    }

    private fun handleMouse(active: StreamClient, event: MotionEvent): Boolean {
        val action = event.actionMasked
        val buttons = hostButtonMask(event.buttonState)
        // onGenericMotionEvent is dispatched to the Activity, so its
        // coordinates are window-relative; videoContainer fills the root.
        val mouseX = event.getX(0) - videoContainer.left
        val mouseY = event.getY(0) - videoContainer.top

        when (action) {
            MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_MOVE -> {
                if (relativeMode) {
                    val dx = mouseX - mouseLastX
                    val dy = mouseY - mouseLastY
                    mouseLastX = mouseX
                    mouseLastY = mouseY
                    val scaledX = (dx * RELATIVE_SENSITIVITY).roundToInt()
                    val scaledY = (dy * RELATIVE_SENSITIVITY).roundToInt()
                    if (scaledX != 0 || scaledY != 0 || buttons != 0) {
                        applyRelative(scaledX, scaledY)
                        active.sendRelative(scaledX, scaledY, buttons)
                    }
                } else {
                    val point = mapTouch(surfaceView, mouseX, mouseY)
                    if (pendingMousePress && buttons != 0) {
                        active.sendPointer(point.first, point.second, pendingMouseButtons, 1)
                        pendingMousePress = false
                    }
                    active.sendPointer(point.first, point.second, buttons, 0)
                }
            }
            MotionEvent.ACTION_BUTTON_PRESS -> {
                if (relativeMode) {
                    active.sendRelative(0, 0, buttons)
                } else {
                    pendingMousePress = true
                    pendingMouseButtons = if (buttons != 0) buttons else 1
                }
            }
            MotionEvent.ACTION_BUTTON_RELEASE -> {
                if (relativeMode) {
                    active.sendRelative(0, 0, 0)
                } else {
                    if (pendingMousePress) {
                        active.sendPointer(pointerX(), pointerY(), pendingMouseButtons, 1)
                        pendingMousePress = false
                    }
                    active.sendPointer(pointerX(), pointerY(), 0, 2)
                }
            }
            MotionEvent.ACTION_SCROLL -> {
                val vertical = (event.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120f).roundToInt()
                val horizontal = (event.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120f).roundToInt()
                if (vertical != 0 || horizontal != 0) {
                    val point = mapTouch(surfaceView, mouseX, mouseY)
                    active.sendPointer(
                        point.first,
                        point.second,
                        0,
                        3,
                        scrollX = horizontal,
                        scrollY = vertical,
                    )
                }
            }
            MotionEvent.ACTION_DOWN -> {
                mouseLastX = mouseX
                mouseLastY = mouseY
                // Game mode plus a click into the picture is the plan's cue to
                // take the pointer: a person who clicks into a game is about to
                // aim, and a cursor that stops at the window edge is not aiming.
                if (mode == SessionModeFfi.GAME && !pointerCapture.isCaptured) {
                    requestPointerCapture()
                }
                if (!relativeMode && buttons != 0) {
                    pendingMousePress = true
                    pendingMouseButtons = buttons
                }
            }
            MotionEvent.ACTION_UP -> {
                if (relativeMode) {
                    active.sendRelative(0, 0, 0)
                } else {
                    if (pendingMousePress) {
                        active.sendPointer(pointerX(), pointerY(), pendingMouseButtons, 1)
                        pendingMousePress = false
                    }
                    active.sendPointer(pointerX(), pointerY(), 0, 2)
                }
            }
            else -> return false
        }
        return true
    }
    private fun pointerX(): Int =
        if (pointerKnown) lastPointerX else inputWidth / 2

    private fun pointerY(): Int =
        if (pointerKnown) lastPointerY else inputHeight / 2

    private fun hostButtonMask(state: Int): Int {
        var mask = 0
        if (state and MotionEvent.BUTTON_PRIMARY != 0) mask = mask or 1
        // OynaStream mouse mask: 1 left, 2 right, 4 middle (macos-host/PROTOCOL.md).
        if (state and MotionEvent.BUTTON_SECONDARY != 0) mask = mask or 2
        if (state and MotionEvent.BUTTON_TERTIARY != 0) mask = mask or 4
        return mask
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (ink != null) return true
        val active = client
        if (active != null && event.source and InputDevice.SOURCE_MOUSE == InputDevice.SOURCE_MOUSE) {
            if (handleMouse(active, event)) {
                return true
            }
        }
        // A pad drives the game unless the person asked for the desktop
        // behaviour, so the two paths never both act on one stick.
        val padAsMouse = ControllerMouseMode.isOn(this)
        if (!padAsMouse && pads?.onGenericMotionEvent(event) == true) {
            return true
        }
        if (padAsMouse &&
            active != null &&
            event.source and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK &&
            event.actionMasked == MotionEvent.ACTION_MOVE
        ) {
            gamepadX = event.getAxisValue(MotionEvent.AXIS_X)
            gamepadY = event.getAxisValue(MotionEvent.AXIS_Y)
            val scrollAxes = listOf(
                MotionEvent.AXIS_RY,
                MotionEvent.AXIS_RX,
                MotionEvent.AXIS_RZ,
                MotionEvent.AXIS_Z,
            ).map { event.getAxisValue(it) }
            gamepadScroll = scrollAxes.maxBy { abs(it) }
            updateGamepadMotion()
            return true
        }
        return super.onGenericMotionEvent(event)
    }

    private fun handleGamepadButton(event: KeyEvent, down: Boolean): Boolean {
        val button = when (event.keyCode) {
            KeyEvent.KEYCODE_BUTTON_A -> 1
            KeyEvent.KEYCODE_BUTTON_B -> 4
            KeyEvent.KEYCODE_BUTTON_X -> 2
            else -> 0
        }
        if (button == 0) {
            return false
        }
        if (down && event.repeatCount > 0) {
            return true
        }
        val active = client ?: return true
        gamepadButtons = if (down) {
            gamepadButtons or button
        } else {
            gamepadButtons and button.inv()
        }
        if (relativeMode) {
            active.sendRelative(0, 0, gamepadButtons)
        } else {
            active.sendPointer(
                pointerX(),
                pointerY(),
                gamepadButtons,
                if (down) 1 else 2,
            )
        }
        return true
    }

    private fun mapTouch(view: View, x: Float, y: Float): Pair<Int, Int> {
        val (fbX, fbY) = SessionViewport.mapPoint(
            x = x,
            y = y,
            surfaceLeft = surfaceView.left.toFloat(),
            surfaceTop = surfaceView.top.toFloat(),
            surfaceWidth = max(1, surfaceView.width),
            surfaceHeight = max(1, surfaceView.height),
            totalScale = appliedTotalScale,
            panX = appliedPanX,
            panY = appliedPanY,
            inputWidth = max(1, inputWidth),
            inputHeight = max(1, inputHeight),
        )
        lastPointerX = fbX
        lastPointerY = fbY
        pointerKnown = true
        return fbX to fbY
    }

    private fun averageX(event: MotionEvent): Float {
        var sum = 0f
        val count = max(1, event.pointerCount)
        for (index in 0 until count) {
            sum += event.getX(index)
        }
        return sum / count
    }

    private fun twoFingerSpan(event: MotionEvent): Float {
        if (event.pointerCount < 2) return 0f
        return hypot(
            (event.getX(0) - event.getX(1)).toDouble(),
            (event.getY(0) - event.getY(1)).toDouble(),
        ).toFloat()
    }

    private fun applyRelative(dx: Int, dy: Int) {
        if (!pointerKnown) {
            lastPointerX = inputWidth / 2
            lastPointerY = inputHeight / 2
            pointerKnown = true
        }
        lastPointerX = (lastPointerX + dx).coerceIn(0, max(0, inputWidth - 1))
        lastPointerY = (lastPointerY + dy).coerceIn(0, max(0, inputHeight - 1))
    }

    private fun averageY(event: MotionEvent): Float {
        var sum = 0f
        val count = max(1, event.pointerCount)
        for (index in 0 until count) {
            sum += event.getY(index)
        }
        return sum / count
    }

    /**
     * Direct touch, trackpad, or mouse look for games. The first two are what a
     * person at a desktop wants; the third is the drag-to-look the button used
     * to toggle on its own.
     */
    private fun showPointerModeMenu() {
        OynaDialog(this).setTitle(R.string.touch_mode)
            .setSingleChoiceItems(TouchMode.entries.map { getString(it.label) }.toTypedArray(), touchMode().ordinal) { _, index ->
                val next = TouchMode.entries[index]
                TouchMode.save(this, next)
                setPointerMode(trackpad = next == TouchMode.TRACKPAD, look = next == TouchMode.LOOK)
            }.setOnDismissListener { bumpControlsAutoHide() }.show()
    }

    private fun setPointerMode(trackpad: Boolean, look: Boolean) {
        if (trackpadButtons != 0) {
            client?.sendPointer(lastPointerX, lastPointerY, 0, 2)
            trackpadButtons = 0
        }
        this.trackpad.cancel()
        trackpadMode = trackpad
        if (relativeMode != look) toggleRelativeMode()
        if (trackpad) {
            Toast.makeText(this, R.string.pointer_trackpad_hint, Toast.LENGTH_SHORT).show()
        }
    }

    /** Sends what a trackpad gesture means, moving the cursor the host draws. */
    private fun applyTrackpad(active: StreamClient, view: View, actions: List<TrackpadGestures.Action>) {
        if (actions.isEmpty()) return
        if (!pointerKnown) {
            lastPointerX = inputWidth / 2
            lastPointerY = inputHeight / 2
            pointerKnown = true
        }
        for (step in actions) {
            when (step) {
                is TrackpadGestures.Action.Move -> {
                    // Screen pixels to host points: the larger ratio, so a swipe
                    // across the phone covers the host screen on either axis.
                    val width = max(1, view.width).toFloat()
                    val height = max(1, view.height).toFloat()
                    val scale = max(inputWidth / width, inputHeight / height) / max(1f, zoomScale)
                    val fx = step.dx * scale + trackpadRemainderX
                    val fy = step.dy * scale + trackpadRemainderY
                    val dx = fx.toInt()
                    val dy = fy.toInt()
                    trackpadRemainderX = fx - dx
                    trackpadRemainderY = fy - dy
                    lastPointerX = (lastPointerX + dx).coerceIn(0, max(0, inputWidth - 1))
                    lastPointerY = (lastPointerY + dy).coerceIn(0, max(0, inputHeight - 1))
                    active.sendPointer(lastPointerX, lastPointerY, trackpadButtons, 0)
                }
                is TrackpadGestures.Action.Click -> {
                    active.sendPointer(lastPointerX, lastPointerY, step.buttons, 1)
                    active.sendPointer(lastPointerX, lastPointerY, 0, 2)
                }
                is TrackpadGestures.Action.Press -> {
                    trackpadButtons = step.buttons
                    active.sendPointer(lastPointerX, lastPointerY, step.buttons, 1)
                }
                is TrackpadGestures.Action.Release -> {
                    trackpadButtons = 0
                    active.sendPointer(lastPointerX, lastPointerY, 0, 2)
                }
            }
        }
    }

    private fun toggleRelativeMode() {
        relativeMode = !relativeMode
        relativeDown = false
        scrolling = false
        twoFingerMode = TwoFingerMode.NONE
        swallowUntilUp = false
        hideKeyboard()
        client?.sendRelative(0, 0, 0)
    }

    private fun toggleKeyboard() {
        // AppCompatEditText loads text styling and IME support on first use.
        // Only a session that actually opens the keyboard needs that work.
        val input = keyboardInput ?: RemoteEditText(this).also { editor ->
            editor.alpha = 0.01f
            editor.isCursorVisible = false
            editor.setOnFocusChangeListener { _, focused ->
                keysVisible = focused
                if (!focused) keyRow.reset()
            }
            root.addView(editor, FrameLayout.LayoutParams(2.px, 2.px, Gravity.BOTTOM or Gravity.START))
            keyboardInput = editor
        }
        if (input.hasFocus()) {
            hideKeyboard()
            return
        }
        input.requestFocus()
        input.postDelayed({
            if (input.hasFocus()) {
                WindowCompat.getInsetsController(window, input).show(WindowInsetsCompat.Type.ime())
            }
        }, 100)
    }

    private fun showClipboard() {
        val stream = client ?: return
        fun available() = client === stream && stream.features.value.canUseClipboard
        if (!available()) return
        clipboardDialog = OynaDialog(this)
            .setOnDismissListener { clipboardDialog = null }
            .setTitle(R.string.clipboard_title)
            .setMessage(R.string.clipboard_help)
            .setPositiveButton(R.string.clipboard_send) { _, _ ->
                if (!available()) return@setPositiveButton
                val clip = getSystemService(ClipboardManager::class.java)?.primaryClip
                val picture = ClipboardPictures.find(clip)
                val text = textOf(clip)
                if (picture != null && stream.clipboardPicturesOffered) {
                    sendPicture(stream, picture) { sent ->
                        val said = if (sent) R.string.clipboard_sent else R.string.clipboard_picture_failed
                        Toast.makeText(this, said, Toast.LENGTH_SHORT).show()
                    }
                } else if (picture != null) {
                    Toast.makeText(this, R.string.clipboard_only_text, Toast.LENGTH_SHORT).show()
                } else if (text.isNullOrEmpty()) {
                    Toast.makeText(this, R.string.clipboard_empty, Toast.LENGTH_SHORT).show()
                } else {
                    if (!available()) return@setPositiveButton
                    stream.sendClipboard(text)
                    Toast.makeText(this, R.string.clipboard_sent, Toast.LENGTH_SHORT).show()
                }
            }
            .setNeutralButton(R.string.clipboard_fetch) { _, _ ->
                if (!available()) return@setNeutralButton
                clipboardFetch = lifecycleScope.launch {
                    // A picture may be 4 MB, so leave time for a slow link.
                    delay(30_000)
                    clipboardFetch = null
                    Toast.makeText(this@MainActivity, R.string.clipboard_no_reply, Toast.LENGTH_SHORT).show()
                }
                stream.requestClipboard()
                Toast.makeText(this, R.string.clipboard_requested, Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton(R.string.close, null)
            .also { it.show() }
    }

    /** Names who asks for which device; only Allow lets the request through. */
    private fun showApprovalAsk(stream: StreamClient, ask: ApprovalAsk) {
        var answered = false
        OynaDialog(this)
            .setTitle(getString(R.string.approval_title, ask.requester, ask.host))
            .setMessage(getString(R.string.approval_body, ask.host))
            .setPositiveButton(R.string.approval_allow) { _, _ ->
                answered = true
                stream.answerApproval(true)
            }
            .setNegativeButton(R.string.approval_deny) { _, _ ->
                answered = true
                stream.answerApproval(false)
            }
            .setOnDismissListener { if (!answered) stream.answerApproval(false) }
            .show()
    }

    private fun onHostClipboard(text: String) {
        // Only text the person asked for with Fetch replaces their clipboard;
        // anything else (a replayed value, an unasked push) is left alone.
        if (clipboardFetch == null) return
        val manager = getSystemService(ClipboardManager::class.java)
        manager?.setPrimaryClip(ClipData.newPlainText(getString(R.string.app_name), text))
        clipboardFetch = null
        Log.i("Oyna", "clipboard copied to device chars=${text.length}")
        Toast.makeText(this, R.string.clipboard_received, Toast.LENGTH_SHORT).show()
    }

    /**
     * Text the computer copied, with clipboard sync on.
     *
     * The first text of a session is the computer's current clipboard. If the
     * person copied something here since the last sync (or, on the first
     * session, in the last two minutes), that copy is newer: it goes to the
     * computer instead, so opening Oyna to paste never loses it.
     */
    private fun onSyncedClipboard(stream: StreamClient, text: String) {
        if (!ClipboardSyncSetting.isOn(this)) return
        val manager = getSystemService(ClipboardManager::class.java) ?: return
        if (sentNewerPhoneCopy(stream, manager, text)) return
        rememberSynced(text)
        if (textOf(manager.primaryClip) == text) return
        manager.setPrimaryClip(ClipData.newPlainText(getString(R.string.app_name), text))
        Log.i("Oyna", "clipboard sync: from computer chars=${text.length}")
    }

    /**
     * The start of a session: a copy made here since the last sync goes to the
     * computer instead of being replaced. [theirs] is the computer's text, or
     * null when it holds a picture.
     */
    private fun sentNewerPhoneCopy(stream: StreamClient, manager: ClipboardManager, theirs: String?): Boolean {
        if (!syncStartPending) return false
        syncStartPending = false
        val clip = manager.primaryClip?.takeIf { it.itemCount > 0 } ?: return false
        val since = if (lastSyncedAt > 0) lastSyncedAt else System.currentTimeMillis() - FRESH_COPY_MS
        if (clip.description.timestamp <= since) return false
        val picture = ClipboardPictures.find(clip)
        if (picture != null) {
            if (!stream.clipboardPicturesOffered || ClipboardPictures.isOurs(this, picture)) return false
            rememberSynced(null)
            sendPicture(stream, picture)
            return true
        }
        val local = textOf(clip)
        if (local.isNullOrEmpty() || local == theirs || local == lastSyncedText) return false
        rememberSynced(local)
        stream.sendClipboard(local)
        Log.i("Oyna", "clipboard sync: phone copy is newer chars=${local.length}")
        return true
    }

    /** A picture the computer copied, or the answer to Fetch. */
    private fun onHostPicture(stream: StreamClient, picture: StreamClient.HostPicture) {
        if (picture.synced) {
            if (!ClipboardSyncSetting.isOn(this)) return
            val manager = getSystemService(ClipboardManager::class.java) ?: return
            if (sentNewerPhoneCopy(stream, manager, null)) return
        } else {
            if (clipboardFetch == null) return
            clipboardFetch = null
        }
        lifecycleScope.launch {
            val copied = withContext(Dispatchers.IO) { ClipboardPictures.put(this@MainActivity, picture.file) }
            if (!copied) return@launch
            rememberSynced(null)
            Log.i("Oyna", "clipboard picture from computer bytes=${picture.file.size}")
            if (!picture.synced) {
                Toast.makeText(this@MainActivity, R.string.clipboard_received, Toast.LENGTH_SHORT).show()
            }
        }
    }

    /** Reads and sends a picture copied on this phone; says whether it went. */
    private fun sendPicture(stream: StreamClient, picture: Uri, done: (Boolean) -> Unit = {}) {
        lifecycleScope.launch {
            val file = withContext(Dispatchers.IO) { ClipboardPictures.fileToSend(this@MainActivity, picture) }
            if (client !== stream || !stream.features.value.canUseClipboard || !stream.clipboardPicturesOffered) return@launch
            if (file != null) stream.sendClipboardPicture(file)
            done(file != null)
        }
    }

    /** A copy made on this phone while Oyna is in front goes to the computer. */
    private fun pushClipboardIfChanged() {
        val stream = client ?: return
        if (!stream.clipboardSyncOffered.value || !ClipboardSyncSetting.isOn(this)) return
        val clip = getSystemService(ClipboardManager::class.java)?.primaryClip
        val picture = ClipboardPictures.find(clip)
        if (picture != null) {
            // Ours came from the computer.
            if (!stream.clipboardPicturesOffered || ClipboardPictures.isOurs(this, picture)) return
            syncStartPending = false
            rememberSynced(null)
            sendPicture(stream, picture)
            return
        }
        val text = textOf(clip)
        if (text.isNullOrEmpty() || text == lastSyncedText) return
        // A copy made before the first text arrived is settled there.
        syncStartPending = false
        rememberSynced(text)
        stream.sendClipboard(text)
        Log.i("Oyna", "clipboard sync: to computer chars=${text.length}")
    }

    /** The clipboard as text; a picture has none, only an address. */
    private fun textOf(clip: ClipData?): String? = clip
        ?.takeIf { it.itemCount > 0 && ClipboardPictures.find(it) == null }
        ?.getItemAt(0)?.coerceToText(this)?.toString()

    /** What both clipboards hold now: this text, or null for a picture. */
    private fun rememberSynced(text: String?) {
        lastSyncedText = text
        lastSyncedAt = System.currentTimeMillis()
    }

    /** Files the computer sends: progress in the row, then where they went. */
    private fun onIncomingFiles(event: PhoneReceiveEvent) {
        val text: String? = when (event) {
            is PhoneReceiveEvent.Started -> {
                incomingActive = true
                incomingSavedRow = false
                incomingTitle = if (event.names.size == 1) {
                    event.names.first()
                } else {
                    getString(R.string.files_count, event.names.size)
                }
                getString(R.string.files_incoming, incomingTitle, 0)
            }
            is PhoneReceiveEvent.Progress -> {
                val total = event.totalBytes.toLong().coerceAtLeast(1)
                val percent = (event.receivedBytes.toLong() * 100 / total).toInt().coerceIn(0, 100)
                getString(R.string.files_incoming, incomingTitle, percent)
            }
            is PhoneReceiveEvent.Finished -> {
                incomingActive = false
                val names = event.saved
                val complete = event.complete
                lifecycleScope.launch {
                    val moved = withContext(Dispatchers.IO) { IncomingFiles.publish(this@MainActivity, names) }
                    showIncomingResult(moved, complete && moved == names.size)
                }
                null
            }
            is PhoneReceiveEvent.Refused -> {
                incomingActive = false
                getString(
                    when (event.reason) {
                        PhoneFilesRefusal.TOO_LARGE -> R.string.files_incoming_too_large
                        PhoneFilesRefusal.NO_SPACE -> R.string.files_incoming_no_space
                        PhoneFilesRefusal.BAD_NAME -> R.string.files_incoming_bad_name
                        PhoneFilesRefusal.BUSY -> R.string.files_incoming_busy
                        else -> R.string.files_incoming_refused
                    },
                )
            }
            PhoneReceiveEvent.Cancelled -> {
                incomingActive = false
                getString(R.string.files_incoming_stopped)
            }
            PhoneReceiveEvent.Ignored -> return
        }
        if (text != null) showIncomingRow(text)
    }

    private fun showIncomingResult(moved: Int, complete: Boolean) {
        incomingSavedRow = moved > 0
        val text = if (complete) {
            resources.getQuantityString(R.plurals.files_incoming_saved, moved, moved)
        } else {
            getString(R.string.files_incoming_partial, moved)
        }
        showIncomingRow(text)
    }

    private fun showIncomingRow(text: String) {
        fileLabel = text
        fileDescription = if (incomingActive) getString(R.string.files_row_cancel_description, text) else text
        if (!controlsVisible) showControls(true)
    }

    private fun showDisplays() {
        val stream = client ?: return
        val displays = stream.features.value.displays
        if (displays.size <= 1) {
            return
        }
        OynaDialog(this)
            .setTitle(R.string.display_title)
            .setItems(displays.map { it.name }.toTypedArray()) { _, which ->
                val display = displays[which]
                stream.selectDisplay(display.id)
                Toast.makeText(
                    this,
                    getString(R.string.display_switching, display.name),
                    Toast.LENGTH_SHORT,
                ).show()
            }
            .setNegativeButton(R.string.close, null)
            .show()
    }

    private fun hideKeyboard() {
        WindowCompat.getInsetsController(window, root).hide(WindowInsetsCompat.Type.ime())
        keyboardInput?.clearFocus()
        root.requestFocus()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        // Escape is held, not tapped: a game uses it for its own menus, so a tap
        // must reach the game and only a deliberate hold takes the pointer back.
        if (keyCode == KeyEvent.KEYCODE_ESCAPE && pointerCapture.isCaptured) {
            if (pointerCapture.escapeDown(SystemClock.uptimeMillis())) {
                releasePointerCapture("Escape held")
            }
            return true
        }
        val padAsMouse = ControllerMouseMode.isOn(this)
        if (!padAsMouse && pads?.onKeyEvent(event, true) == true) {
            return true
        }
        if (padAsMouse && handleGamepadButton(event, true)) {
            return true
        }
        val active = client
        if (active != null) {
            val keysym = keysymFor(event)
            if (keysym != 0) {
                active.sendKey(true, keysym)
                return true
            }
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_ESCAPE && pointerCapture.escapeHeld) {
            pointerCapture.escapeUp()
            return true
        }
        val padAsMouse = ControllerMouseMode.isOn(this)
        if (!padAsMouse && pads?.onKeyEvent(event, false) == true) {
            return true
        }
        if (padAsMouse && handleGamepadButton(event, false)) {
            return true
        }
        val active = client
        if (active != null) {
            val keysym = keysymFor(event)
            if (keysym != 0) {
                active.sendKey(false, keysym)
                return true
            }
        }
        return super.onKeyUp(keyCode, event)
    }

    override fun onResume() {
        super.onResume()
        hideSystemBars()
        resumedForVideo = true
        startSession()
        startup.resumed(System.nanoTime())
    }

    override fun onPause() {
        resumedForVideo = false
        hideKeyboard()
        stopSession()
        super.onPause()
    }

    override fun onDestroy() {
        runCatching {
            getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(networkCallback)
        }
        networkKey = null
        root.removeCallbacks(openingTimeout)
        root.removeCallbacks(mountControls)
        root.removeCallbacks(hideStatus)
        root.removeCallbacks(showUnreachable)
        root.removeCallbacks(autoHideControls)
        stopSession()
        super.onDestroy()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            hideSystemBars()
        } else if (pointerCapture.focusLost()) {
            // A capture that outlived focus would keep the pointer away from
            // whatever the person switched to.
            surfaceView.releasePointerCapture()
            updatePointerCaptureButton()
        }
    }

    private fun hideSystemBars() {
        WindowCompat.getInsetsController(window, window.decorView).apply {
            hide(WindowInsetsCompat.Type.systemBars())
            systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    }

    /** Invisible EditText that forwards IME commits to the host. */
    private inner class RemoteEditText(context: Context) : EditText(context) {
        init {
            inputType = InputType.TYPE_CLASS_TEXT or
                InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or
                InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or
                EditorInfo.IME_FLAG_NO_FULLSCREEN
            setSingleLine(true)
            setBackgroundColor(Color.TRANSPARENT)
            setTextColor(Color.TRANSPARENT)
        }

        override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
            outAttrs.inputType = InputType.TYPE_CLASS_TEXT or
                InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or
                InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or
                EditorInfo.IME_FLAG_NO_FULLSCREEN
            return object : BaseInputConnection(this@RemoteEditText, false) {
                override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                    sendText(text)
                    return true
                }

                override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                    val target = client
                    if (target != null) {
                        repeat(beforeLength) {
                            target.sendKey(true, 0xFF08)
                            target.sendKey(false, 0xFF08)
                        }
                        repeat(afterLength) {
                            target.sendKey(true, 0xFFFF)
                            target.sendKey(false, 0xFFFF)
                        }
                    }
                    return true
                }

                override fun sendKeyEvent(event: KeyEvent): Boolean {
                    val target = client
                    if (target != null &&
                        (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP)
                    ) {
                        val keysym = keysymFor(event)
                        if (keysym != 0 && keyRow.anyHeld()) {
                            // A held Ctrl/Alt/Shift from the row wraps this key once.
                            if (event.action == KeyEvent.ACTION_DOWN) {
                                keyRow.type(keysym)
                            }
                            return true
                        }
                        if (keysym != 0) {
                            target.sendKey(event.action == KeyEvent.ACTION_DOWN, keysym)
                            return true
                        }
                    }
                    return super.sendKeyEvent(event)
                }

                override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean = true

                override fun finishComposingText(): Boolean = true
            }
        }

        private fun sendText(text: CharSequence?) {
            val target = client ?: return
            if (text == null) {
                return
            }
            var index = 0
            while (index < text.length) {
                val codePoint = Character.codePointAt(text, index)
                val keysym = if (codePoint == '\n'.code) 0xFF0D else codePoint
                if (keyRow.anyHeld()) {
                    keyRow.type(keysym)
                } else {
                    target.sendKey(true, keysym)
                    target.sendKey(false, keysym)
                }
                index += Character.charCount(codePoint)
            }
        }
    }

    /** Dynamic-aspect SurfaceView that fits inside videoContainer (Fill/Zoom transform is applied via hardware scale/translation). */
    private class AspectSurfaceView(
        context: Context,
        private var openingSize: (() -> StreamClient.VideoSize?)?,
    ) : SurfaceView(context) {
        private var aspectWidth = 16
        private var aspectHeight = 9

        init {
            isFocusable = true
            isFocusableInTouchMode = true
        }

        fun prepareLayout(width: Int, height: Int) {
            // Only use a bounded size that already produced a picture on
            // this phone. Never allocate a fixed surface from a new ACK.
            if (!canSizeOpeningSurface(width, height)) return
            openingSize = null
            aspectWidth = width
            aspectHeight = height
            holder.setFixedSize(width, height)
        }

        fun setVideoAspect(width: Int, height: Int) {
            if (width <= 0 || height <= 0) return
            openingSize = null
            if (aspectWidth == width && aspectHeight == height) return
            aspectWidth = width
            aspectHeight = height
            holder.setSizeFromLayout()
            requestLayout()
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            // An ACK can arrive during traversal, before the UI collector
            // runs. Fit the first surface without a second resize. Never
            // use incoming dimensions as a fixed buffer allocation.
            openingSize?.invoke()?.let { size ->
                if (size.width > 0 && size.height > 0) {
                    aspectWidth = size.width
                    aspectHeight = size.height
                }
            }
            openingSize = null
            var width = MeasureSpec.getSize(widthMeasureSpec)
            var height = MeasureSpec.getSize(heightMeasureSpec)
            val aw = aspectWidth.toLong()
            val ah = aspectHeight.toLong()
            if (width.toLong() * ah > height.toLong() * aw) {
                width = (height.toLong() * aw / ah).toInt()
            } else {
                height = (width.toLong() * ah / aw).toInt()
            }
            setMeasuredDimension(max(1, width), max(1, height))
        }

        override fun performClick(): Boolean {
            super.performClick()
            return true
        }
    }

    /** Dynamic-aspect TextureView that fits inside videoContainer. */
    private class AspectTextureView(context: Context) : TextureView(context) {
        private var aspectWidth = 16
        private var aspectHeight = 9

        init {
            isFocusable = true
            isFocusableInTouchMode = true
        }

        fun setVideoAspect(width: Int, height: Int) {
            if (width <= 0 || height <= 0) return
            if (aspectWidth == width && aspectHeight == height) return
            aspectWidth = width
            aspectHeight = height
            requestLayout()
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            var width = MeasureSpec.getSize(widthMeasureSpec)
            var height = MeasureSpec.getSize(heightMeasureSpec)
            val aw = aspectWidth.toLong()
            val ah = aspectHeight.toLong()
            if (width.toLong() * ah > height.toLong() * aw) {
                width = (height.toLong() * aw / ah).toInt()
            } else {
                height = (width.toLong() * ah / aw).toInt()
            }
            setMeasuredDimension(max(1, width), max(1, height))
        }

        override fun performClick(): Boolean {
            super.performClick()
            return true
        }
    }

    companion object {
        private const val DEFAULT_HOST = "127.0.0.1"
        private const val DEFAULT_PORT = RememberedDevices.DEFAULT_PORT
        private const val RELATIVE_SENSITIVITY = 1.75f
        private const val GAMEPAD_SENSITIVITY = 14f
        private const val AUTO_HIDE_CONTROLS_MS = 2_000L
        private const val FILE_LIMITS_WAIT_MS = 5_000L

        /** On a first session, a phone copy this recent beats the computer's clipboard. */
        private const val FRESH_COPY_MS = 120_000L
        /**
         * Jitter buffer ceiling. It bounds added latency; outages longer than
         * this (e.g. Bluetooth coexistence slices) show as a brief hitch.
         */
        private const val COEX_STALL_MS = 150
        private const val COEX_WINDOW_SECONDS = 8
        private const val COEX_STALLED_SECONDS = 5
    }
}

/** The X11 key code the hosts expect for a phone or hardware key, or 0. */
internal fun keysymFor(event: KeyEvent): Int {
    // Enter and Tab have control characters (10, 9) that no host knows, so
    // only printable ones pass. With Ctrl, Alt or Meta held a letter has no
    // character at all: send the plain letter, the host holds the modifier.
    val shift = event.metaState and (KeyEvent.META_SHIFT_MASK or KeyEvent.META_CAPS_LOCK_ON)
    val unicode = event.getUnicodeChar(event.metaState).takeIf { it != 0 } ?: event.getUnicodeChar(shift)
    if (unicode >= 0x20) {
        return unicode
    }
    return when (event.keyCode) {
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> 0xFF0D
        KeyEvent.KEYCODE_DEL -> 0xFF08
        KeyEvent.KEYCODE_FORWARD_DEL -> 0xFFFF
        KeyEvent.KEYCODE_ESCAPE -> 0xFF1B
        KeyEvent.KEYCODE_TAB -> 0xFF09
        KeyEvent.KEYCODE_SHIFT_LEFT, KeyEvent.KEYCODE_SHIFT_RIGHT -> 0xFFE1
        KeyEvent.KEYCODE_CTRL_LEFT, KeyEvent.KEYCODE_CTRL_RIGHT -> 0xFFE3
        KeyEvent.KEYCODE_ALT_LEFT, KeyEvent.KEYCODE_ALT_RIGHT -> 0xFFE9
        KeyEvent.KEYCODE_META_LEFT, KeyEvent.KEYCODE_META_RIGHT -> 0xFFE7
        KeyEvent.KEYCODE_DPAD_LEFT -> 0xFF51
        KeyEvent.KEYCODE_DPAD_UP -> 0xFF52
        KeyEvent.KEYCODE_DPAD_RIGHT -> 0xFF53
        KeyEvent.KEYCODE_DPAD_DOWN -> 0xFF54
        KeyEvent.KEYCODE_MOVE_HOME -> 0xFF50
        KeyEvent.KEYCODE_MOVE_END -> 0xFF57
        KeyEvent.KEYCODE_PAGE_UP -> 0xFF55
        KeyEvent.KEYCODE_PAGE_DOWN -> 0xFF56
        else -> {
            if (event.keyCode in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12) {
                0xFFBE + (event.keyCode - KeyEvent.KEYCODE_F1)
            } else {
                0
            }
        }
    }
}
