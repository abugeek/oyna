package oyna.abugeek.mobile

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.app.AlertDialog
import android.graphics.Color
import android.graphics.SurfaceTexture
import android.graphics.Typeface
import android.hardware.display.DisplayManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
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
import android.widget.ArrayAdapter
import com.google.android.material.button.MaterialButton as Button
import android.widget.CheckBox
import androidx.appcompat.widget.AppCompatEditText as EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.enableEdgeToEdge
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.Locale
import uniffi.oyna_viewer_ffi.DecodeBudgetHandle
import uniffi.oyna_viewer_ffi.ModePolicyHandle
import uniffi.oyna_viewer_ffi.OrientationFfi
import uniffi.oyna_viewer_ffi.ModeSourceFfi
import uniffi.oyna_viewer_ffi.SessionModeFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * Full-screen Compose-free Android presenter: a TextureView, a MediaCodec
 * decoder, and an IME bridge for remote text input.
 */
class MainActivity : ComponentActivity() {
    private lateinit var root: FrameLayout
    /** What the person calls the other device; never its address (§3). */
    private var deviceName = ""
    private var serviceName: String? = null
    private var addAttempted = false
    /** Technical details on (N6): protocol status, quality and pairing controls. */
    private var developer = false
    private val showUnreachable = Runnable {
        if (!developer && client?.phase?.value == StreamClient.Phase.RECONNECTING) {
            statusView.text = getString(R.string.session_unreachable, deviceName)
        }
    }
    private val hideStatus = Runnable { if (!developer) statusView.visibility = View.GONE }
    private lateinit var surfaceView: View
    private lateinit var statusView: TextView
    private lateinit var statsView: TextView
    private lateinit var relativeButton: Button
    private lateinit var keyboardButton: Button
    private lateinit var pairingButton: Button
    private lateinit var qualityButton: Button
    private lateinit var audioButton: Button
    private lateinit var clipboardButton: Button
    private lateinit var displayButton: Button
    private lateinit var modeButton: Button
    private lateinit var modeChip: TextView
    private lateinit var touchPad: TouchPadOverlay

    /** The layout the overlay draws, so the editor's changes can be stored. */
    private var touchLayout: TouchLayoutHandle? = null

    /** What this device's decoders were measured at (plan 08 M6). */
    private var decodeBudget: DecodeBudgetHandle? = null

    /** Whether the on-screen gamepad is being arranged (plan 06 M4). */
    private var editingPad = false

    private lateinit var editPadButton: Button
    private lateinit var hidePadButton: Button
    private lateinit var resetPadButton: Button
    private lateinit var pointerButton: Button
    private val pointerCapture = PointerCapture()
    private lateinit var keyboardInput: RemoteEditText
    private var audioPlayer: AudioPlayer? = null
    private var clipboardFetchPending = false

    @Volatile
    private var surface: Surface? = null

    @Volatile
    private var surfaceReady = false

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
    private var wifiLock: WifiManager.WifiLock? = null
    private var telemetry: StreamTelemetry? = null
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
    private var pads: ControllerInput? = null
    private val modePolicy = ModePolicyHandle()
    private var mode = SessionModeFfi.DESK
    private var modePinned = false
    private var modeClock: Job? = null
    private var modeChipJob: Job? = null
    private var decoder: VideoDecoder? = null
    private var sessionJob: Job? = null
    private var sessionStarted = false
    private var gamepadJob: Job? = null
    private var gamepadX = 0f
    private var gamepadY = 0f
    private var gamepadScroll = 0f
    private var lastGamepadScrollAt = 0L

    private var scrolling = false
    private var swallowUntilUp = false
    private var scrollLastY = 0f
    private var scrollAccum = 0f

    private var relativeMode = false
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
            noteNetwork(null)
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

    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        DeviceCore.skipUnlockForRig =
            (applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0 &&
                intent.getBooleanExtra("skipUnlock", false)
        enableEdgeToEdge()
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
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
        if (is24GhzWifi()) {
            Log.i("Oyna", "2.4 GHz Wi-Fi association; using ${if (udp) "UDP" else "TCP"} media")
        }
        // H.264 is the default on Android: many phone HEVC decoders cannot
        // sustain 1080p60 and fall behind the live stream. HEVC remains
        // available in Stream quality or with --ez h264 false for devices
        // that decode it well.
        quality = StreamQuality.fromIntent(intent, StreamQuality.load(this))
        // Intent extras are diagnostic overrides and may exceed the panel's
        // active rate. Persisted/normal launches are capped to the display so a
        // 60 Hz phone never keeps requesting 90/120 fps from an old profile.
        if (!intent.hasExtra("fps")) {
            quality = quality.copy(fps = quality.fps.coerceAtMost(currentDisplayHz())).normalized()
        }
        StreamQuality.save(this, quality)
        pairingCode = (intent.getStringExtra("pairing") ?: intent.getStringExtra("pairingCode"))
            ?.trim()
            ?.takeIf { it.isNotEmpty() }

        root = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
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
            AspectSurfaceView(this)
        }
        if (intent.getBooleanExtra("latencyProbe", false)) {
            latencyProbe = LatencyProbe(surfaceView)
        }
        root.addView(
            surfaceView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER,
            ),
        )
        // The captured pointer's deltas arrive here, not through
        // onGenericMotionEvent: while captured the window owns the mouse.
        surfaceView.setOnCapturedPointerListener { _, event ->
            if (pointerCapture.isCaptured) {
                handleCapturedPointer(event)
            } else {
                false
            }
        }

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
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER,
            ),
        )

        statusView = TextView(this).apply {
            setTextColor(Color.WHITE)
            textSize = 12f
            setPadding(18.dp, 12.dp, 18.dp, 12.dp)
            setBackgroundColor(0x99000000.toInt())
            text = getString(R.string.session_opening, deviceName)
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        // The status line and the toolbar share one top bar. Before this they
        // were two children of the FrameLayout with overlapping bounds, so
        // "Oyna / H.264 …" sat underneath the buttons.
        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.END
        }
        topBar.addView(
            statusView,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { setMargins(20.dp, 12.dp, 20.dp, 0) },
        )
        // The latency probe's barcode starts in the top-left corner. Keep the
        // status text from covering it in diagnostic runs.
        if (latencyProbe != null) {
            statusView.visibility = View.GONE
        }

        statsView = TextView(this).apply {
            setTextColor(0xFFE8E8E8.toInt())
            textSize = 9.5f
            typeface = Typeface.MONOSPACE
            setPadding(12.dp, 8.dp, 12.dp, 8.dp)
            setBackgroundColor(0xB0000000.toInt())
            maxLines = 5
            text = "waiting for stream..."
            visibility = if (intent.getBooleanExtra("showStats", false)) View.VISIBLE else View.GONE
            setOnClickListener { visibility = View.GONE }
            setOnLongClickListener {
                getSystemService(ClipboardManager::class.java)
                    ?.setPrimaryClip(ClipData.newPlainText("Oyna stats", text))
                Toast.makeText(
                    this@MainActivity,
                    R.string.stats_copied,
                    Toast.LENGTH_SHORT,
                ).show()
                true
            }
        }
        root.addView(
            statsView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.START,
            ).apply { setMargins(20.dp, 20.dp, 20.dp, 20.dp) },
        )
        statusView.setOnLongClickListener {
            statsView.visibility =
                if (statsView.visibility == View.VISIBLE) View.GONE else View.VISIBLE
            true
        }

        keyboardInput = RemoteEditText(this).apply {
            alpha = 0.01f
            isCursorVisible = false
        }
        root.addView(
            keyboardInput,
            FrameLayout.LayoutParams(2.dp, 2.dp, Gravity.BOTTOM or Gravity.START),
        )

        pairingButton = actionButton(
            getString(if (pairingCode != null) R.string.pairing_on else R.string.pairing_symbol),
            getString(R.string.pairing_description),
        ) { showPairing() }
        // Compact labels: three full words do not fit a phone width at any
        // font scale, and a squeezed label is unreadable (2026-11-01). The
        // spoken name stays in the content description.
        relativeButton = actionButton(
            "1:1",
            getString(R.string.relative_mode_description),
        ) { toggleRelativeMode() }
        keyboardButton = actionButton(
            "⌨",
            getString(R.string.keyboard_description),
        ) { toggleKeyboard() }.apply {
            textSize = 20f
        }
        audioButton = actionButton(
            getString(R.string.audio_on),
            getString(R.string.audio_on_description),
        ) { toggleAudio() }.apply {
            visibility = View.GONE
        }
        clipboardButton = actionButton(
            getString(R.string.clipboard_symbol),
            getString(R.string.clipboard_description),
        ) { showClipboard() }.apply {
            visibility = View.GONE
        }
        displayButton = actionButton(
            getString(R.string.display_symbol),
            getString(R.string.display_description),
        ) { showDisplays() }.apply {
            visibility = View.GONE
        }
        qualityButton = actionButton(
            getString(R.string.quality_button, quality.height),
            getString(R.string.quality_description, quality.summary),
        ) { showQuality() }
        // The plan asks for a segmented control on a desktop and a compact icon
        // on a phone; the capsule has five controls already, so the icon opens
        // the three choices. "Auto" is the absence of a pin, which is why it is
        // a separate action rather than a third segment.
        modeButton = actionButton(
            getString(R.string.mode_desk_symbol),
            getString(R.string.mode_description),
        ) { showModeMenu() }.apply {
            visibility = View.GONE
        }
        // Pointer capture (plan 07 M5): the cursor stops at the window edge and
        // the deltas are the mouse's own, which is what makes aiming feel local.
        pointerButton = actionButton(
            getString(R.string.pointer_capture_symbol),
            getString(R.string.pointer_capture_description),
        ) { togglePointerCapture() }.apply {
            visibility = View.GONE
        }
        // The editor (plan 06 M4): arrange the on-screen gamepad. Only offered
        // when the pad is on, because there is nothing to arrange otherwise.
        editPadButton = actionButton(
            getString(R.string.touch_edit_symbol),
            getString(R.string.touch_edit),
        ) { togglePadEditor() }.apply {
            visibility = View.GONE
        }
        // The pad can be put away in the middle of a game and brought back from
        // the same place; the choice is the same one Settings shows.
        hidePadButton = actionButton(
            getString(R.string.touch_pad_hide_symbol),
            getString(R.string.touch_pad_hide),
        ) { toggleTouchPadSetting() }.apply {
            visibility = View.GONE
        }
        resetPadButton = actionButton(
            getString(R.string.touch_edit_reset_symbol),
            getString(R.string.touch_edit_reset),
        ) { touchPad.resetLayout() }.apply {
            visibility = View.GONE
        }
        if (!developer) {
            pairingButton.visibility = View.GONE
            qualityButton.visibility = View.GONE
        }
        val primaryRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            )
            addView(modeButton)
            addView(hidePadButton)
            addView(editPadButton)
            addView(resetPadButton)
            addView(pointerButton)
            addView(relativeButton)
            addView(keyboardButton)
            // "✕" renders in every font; U+23FB (power) is missing on some
            // Honor ROMs and left an empty pill (2026-11-01). The screen
            // reader still says "Disconnect".
            addView(actionButton("✕", getString(R.string.console_disconnect)) { finish() })
        }
        val optionalRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            )
            addView(pairingButton)
            addView(qualityButton)
            addView(audioButton)
            addView(clipboardButton)
            addView(displayButton)
        }
        val toolbar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.END
            addView(android.widget.HorizontalScrollView(this@MainActivity).apply {
                isHorizontalScrollBarEnabled = false
                addView(primaryRow)
            })
            addView(android.widget.HorizontalScrollView(this@MainActivity).apply {
                isHorizontalScrollBarEnabled = true
                addView(optionalRow)
            })
        }
        // WRAP_CONTENT, not MATCH_PARENT: a full-width row with Gravity.END is
        // ignored by FrameLayout, which left the buttons at the left edge on
        // top of the status text. A wrapping toolbar anchored top-end is what
        // the layout always meant.
        // MATCH_PARENT, so each row's HorizontalScrollView is the screen width
        // and long labels scroll instead of running off the edge.
        topBar.addView(toolbar, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ).apply { setMargins(12.dp, 8.dp, 12.dp, 12.dp) })
        root.addView(topBar, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.WRAP_CONTENT,
            Gravity.TOP,
        ))
        // The automatic-switch chip: a small pill under the toolbar that names
        // the mode for three seconds and offers a way back.
        modeChip = TextView(this).apply {
            visibility = View.GONE
            setTextColor(ConsoleStyle.text(this@MainActivity))
            setBackgroundColor(ConsoleStyle.canvas(this@MainActivity))
            textSize = 14f
            setPadding(16.dp, 8.dp, 16.dp, 8.dp)
            isClickable = true
            isFocusable = true
            setOnClickListener {
                setMode(if (mode == SessionModeFfi.GAME) SessionModeFfi.DESK else SessionModeFfi.GAME)
                visibility = View.GONE
            }
        }
        root.addView(modeChip, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.WRAP_CONTENT,
            FrameLayout.LayoutParams.WRAP_CONTENT,
            Gravity.TOP or Gravity.CENTER_HORIZONTAL,
        ).apply { topMargin = 96.dp })
        setContentView(root)
        androidx.core.view.ViewCompat.setOnApplyWindowInsetsListener(toolbar) { view, insets ->
            val safe = insets.getInsets(WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.systemBars())
            view.setPadding(safe.left, safe.top, safe.right, safe.bottom)
            insets
        }
        updatePairingButton()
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
                    surface = Surface(texture)
                    surfaceReady = true
                    startSession()
                }

                override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) = Unit

                override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
                    surfaceReady = false
                    stopSession()
                    surface?.release()
                    surface = null
                    return true
                }

                override fun onSurfaceTextureUpdated(texture: SurfaceTexture) {
                    telemetry?.onPresented()
                }
            }
            is SurfaceView -> view.holder.addCallback(object : SurfaceHolder.Callback {
                override fun surfaceCreated(holder: SurfaceHolder) {
                    surface = holder.surface
                    surfaceReady = true
                    startSession()
                }

                override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit

                override fun surfaceDestroyed(holder: SurfaceHolder) {
                    surfaceReady = false
                    stopSession()
                    // The holder owns this Surface; do not release it.
                    surface = null
                }
            })
        }

        surfaceView.setOnTouchListener { view, event -> handleTouch(view, event) }

        runCatching {
            getSystemService(ConnectivityManager::class.java)
                .registerDefaultNetworkCallback(networkCallback)
        }.onFailure {
            Log.w("Oyna", "default network callback unavailable", it)
        }
    }

    private fun actionButton(label: String, description: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            textSize = 13f
            // One line, never squeezed: the row scrolls instead. On a 540 dpi
            // phone the old wrap-content buttons overlapped each other and
            // "Отключиться" was laid out as a one-character-wide column
            // (2026-11-01).
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
            ConsoleStyle.button(this)
            contentDescription = description
            minWidth = 44.dp
            minHeight = 40.dp
            minimumWidth = 44.dp
            minimumHeight = 40.dp
            setPadding(12.dp, 6.dp, 12.dp, 6.dp)
            isFocusable = false
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                40.dp,
            ).apply { marginStart = 4.dp }
            setOnClickListener { onClick() }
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

    @Suppress("DEPRECATION")
    private fun acquireWifiLock() {
        if (wifiLock != null) {
            return
        }
        runCatching {
            val wifi = applicationContext.getSystemService(WifiManager::class.java)
            // LOW_LATENCY disables 802.11 power save and background roaming
            // scans while the activity is foreground with the screen on. On a
            // 2.4 GHz link a dozing radio lets the AP buffer downlink frames
            // until the next beacon, which shows up as periodic ~100-300 ms
            // delivery stalls. HIGH_PERF alone does not disable power save on
            // every vendor stack (Honor 9X / Android 13 keeps it enabled).
            wifiLock = wifi.createWifiLock(
                WifiManager.WIFI_MODE_FULL_LOW_LATENCY,
                "oyna:stream",
            ).apply {
                setReferenceCounted(false)
                acquire()
            }
            Log.i("Oyna", "low-latency Wi-Fi lock acquired")
        }.onFailure {
            Log.w("Oyna", "could not acquire Wi-Fi lock", it)
        }
    }

    private fun releaseWifiLock() {
        wifiLock?.let {
            runCatching { if (it.isHeld) it.release() }
            wifiLock = null
        }
    }

    private fun startSession() {
        val currentSurface = surface
        if (!surfaceReady || currentSurface == null || sessionStarted) {
            return
        }
        sessionStarted = true
        pointerKnown = false
        pendingMousePress = false
        pendingMouseButtons = 0
        gamepadButtons = 0
        acquireWifiLock()
        val stats = StreamTelemetry()
        telemetry = stats
        applyPolicyInitialMode()
        val stream = StreamClient(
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
            deviceCore = runCatching { DeviceCore.get(this) }.getOrNull(),
            oneOff = intent.getBooleanExtra("oneOff", false),
        )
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
        decodeBudget = DecodeBudgetStore.load(this)
        val videoDecoder = VideoDecoder(
            clock = clock,
            telemetry = stats,
            onKeyframeNeeded = { stream.requestKeyframe() },
            onDecoderUnsupported = { runOnUiThread { handleDecoderUnsupported() } },
            onWarmUp = { codec, width, height, fps -> recordDecodeWarmUp(codec, width, height, fps) },
        )
        stats.setExtra {
            "jb=${clock.currentDelayMs} aq=${audioPlayer?.queueMs ?: -1} " +
                "at=${audioPlayer?.targetLeadMs ?: -1} dq=${videoDecoder.queueDepth} " +
                stream.takeUdpCounters().trimEnd()
        }
        stream.setDecoderQueueProvider { videoDecoder.queueDepth }
        videoDecoder.reportRenders = surfaceView is SurfaceView
        if (surfaceView is SurfaceView && !intent.getBooleanExtra("noVsyncAlign", false)) {
            val aligner = VsyncAligner(display?.refreshRate ?: 60f)
            vsyncAligner = aligner
            videoDecoder.vsync = aligner
        }
        // Coarse pre-wait before the track is created, so the first packet is
        // not written a whole jitter-buffer early. AudioPlayer then paces each
        // packet against the queue actually inside AudioTrack, so this value
        // no longer adds latency once the stream is running.
        val audioLeadMs = when {
            quality.maxJitterMs <= 80 -> 20
            quality.maxJitterMs <= 180 -> 35
            else -> 60
        }
        val player = AudioPlayer(clock, writeLeadMs = audioLeadMs).also { it.start() }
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
        padLayer.start(this)
        pads = padLayer
        startModeClock()
        loadTouchLayout()
        updateTouchPadVisibility()
        decoder = videoDecoder
        audioPlayer = player
        clipboardFetchPending = false
        audioButton.visibility = View.GONE
        clipboardButton.visibility = View.GONE
        displayButton.visibility = View.GONE
        sessionJob = lifecycleScope.launch {
            launch {
                stream.status.collect { status ->
                    if (developer) statusView.text = getString(R.string.status_generic, status)
                }
            }
            launch {
                stream.phase.collect { phase -> showPhase(stream, phase) }
            }
            launch {
                stream.failure.filterNotNull().collect { failure ->
                    // A typed refusal: show the exact message, keep the saved
                    // host, and let the person fix the host (SEC1).
                    val text = when (failure) {
                        StreamFailure.HostTooOld -> getString(R.string.host_too_old, deviceName)
                    }
                    root.removeCallbacks(hideStatus)
                    statusView.visibility = View.VISIBLE
                    statusView.text = text
                }
            }
            launch {
                stream.videoSize.filterNotNull().collect { size ->
                    lastVideoSize = size
                    stats.configure(size.transport, size.fps)
                    clock.setFrameRate(size.fps)
                    streamWidth = size.width
                    streamHeight = size.height
                    inputWidth = size.pointWidth
                    inputHeight = size.pointHeight
                    if (!pointerKnown) {
                        lastPointerX = inputWidth / 2
                        lastPointerY = inputHeight / 2
                        pointerKnown = true
                    }
                    if (developer) {
                        statusView.text = getString(
                            R.string.status_stream,
                            size.codec.label,
                            size.width,
                            size.height,
                            size.fps,
                            size.transport,
                        )
                    }
                    val activeSurface = surface
                    if (Build.VERSION.SDK_INT >= 35) {
                        // Android 15+ adaptive refresh rate: SurfaceView votes
                        // are honoured by ARR-aware devices. This is a no-op on
                        // Android 13 and older vendor stacks.
                        runCatching {
                            surfaceView.requestedFrameRate = size.fps.toFloat()
                        }.onFailure { Log.w("Oyna", "requestedFrameRate failed", it) }
                    }
                    if (activeSurface != null && surfaceView is SurfaceView) {
                        // Tell SurfaceFlinger the content cadence so a 60/90 Hz
                        // panel runs at a multiple of the stream rate instead of
                        // showing 60 fps with 3:2 judder at 90 Hz.
                        runCatching {
                            activeSurface.setFrameRate(
                                size.fps.toFloat(),
                                Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                            )
                        }.onFailure { Log.w("Oyna", "setFrameRate failed", it) }
                    }
                    if (activeSurface != null) {
                        videoDecoder.start(
                            activeSurface,
                            size.width,
                            size.height,
                            size.fps,
                            size.codec,
                            stream.framesChannel,
                        )
                    }
                    stream.requestKeyframe()
                }
            }
            launch {
                stream.features.collect { features ->
                    audioButton.visibility = if (features.audio) View.VISIBLE else View.GONE
                    // Without the capability the switch is hidden and no
                    // SET_MODE is sent: a command nothing would answer is worse
                    // than no command.
                    modeButton.visibility = if (features.game) View.VISIBLE else View.GONE
                    updateModeButton()
                    // A pointer is only worth capturing when there is one.
                    pointerButton.visibility = if (hasPointer()) View.VISIBLE else View.GONE
                    updatePointerButton()
                    clipboardButton.visibility = if (features.clipboard) View.VISIBLE else View.GONE
                    displayButton.visibility = if (features.displays.size > 1) View.VISIBLE else View.GONE
                    player.setEnabled(features.audio && stream.audioEnabled.value)
                    updateAudioButton()
                }
            }
            launch {
                val stalled = ArrayDeque<Boolean>()
                var warned = false
                while (isActive) {
                    delay(1_000)
                    val report = stats.flush()
                    updatePolicy(report)
                    logAudioSync()
                    if (report.sourceFps > 0) {
                        playbackClock?.setSourceFrameRate(report.sourceFps)
                    }
                    if (statsView.visibility == View.VISIBLE) {
                        val extraHud = policyHud + avHud
                        runOnUiThread { statsView.text = report.hud + extraHud }
                    }
                    val maxGapMs = report.maxGapMs
                    if (maxGapMs < 0) continue
                    stalled.addLast(maxGapMs >= COEX_STALL_MS)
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
                    val constrained = power?.isPowerSaveMode == true ||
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
            launch {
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
                stream.notice.collect { notice ->
                    if (notice.isNotBlank()) {
                        Toast.makeText(this@MainActivity, notice, Toast.LENGTH_SHORT).show()
                    }
                }
            }
        }
        // Always connect first. The host answers `PairingRequiredException` when
        // this phone is not one of its own devices, and `showPhase` starts the
        // comparison then. Pairing up front broke every link to a host this
        // phone already trusts: the host refuses a second pairing, and the
        // viewer waits out its read timeout instead of streaming.
        stream.start()
        gamepadJob = lifecycleScope.launch {
            while (isActive) {
                delay(16)
                val active = client ?: continue
                val x = gamepadX
                val y = gamepadY
                if (abs(x) > 0.18f || abs(y) > 0.18f) {
                    val dx = (x * GAMEPAD_SENSITIVITY).roundToInt()
                    val dy = (y * GAMEPAD_SENSITIVITY).roundToInt()
                    if (dx != 0 || dy != 0) {
                        applyRelative(dx, dy)
                        active.sendRelative(dx, dy, gamepadButtons)
                    }
                }
                val scroll = gamepadScroll
                if (abs(scroll) > 0.25f) {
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
        updateQualityButton()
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
                lowPower = power?.isPowerSaveMode == true,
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
            updateQualityButton()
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
        touchPad.releaseAll()
        touchPad.visibility = View.GONE
        // A press that was held when the app went away must not stay held: send
        // a neutral snapshot before the detach, so the host sees the release
        // even if the detach frame is the one that is lost.
        pads?.updateTouchPad(GamepadReading())
        pads?.stop()
        pads = null
        stopModeClock()
        mode = SessionModeFfi.DESK
        modePinned = false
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
    private fun setMode(next: SessionModeFfi) {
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
        updateModeButton()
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
        updateModeButton()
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
        updateModeButton()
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
                updateModeButton()
                showModeChip(confirmed)
            }
        }
    }

    private fun stopModeClock() {
        modeClock?.cancel()
        modeClock = null
        modeChipJob?.cancel()
        modeChipJob = null
        if (::modeChip.isInitialized) modeChip.visibility = View.GONE
    }

    private fun updateModeButton() {
        if (!::modeButton.isInitialized) return
        modeButton.text = getString(
            if (mode == SessionModeFfi.GAME) R.string.mode_game_symbol else R.string.mode_desk_symbol,
        )
        modeButton.contentDescription = getString(
            if (mode == SessionModeFfi.GAME) R.string.mode_game_description else R.string.mode_desk_description,
        )
    }

    private fun showModeMenu() {
        val popup = android.widget.PopupMenu(this, modeButton)
        popup.menu.add(0, 1, 0, getString(R.string.mode_desk))
        popup.menu.add(0, 2, 1, getString(R.string.mode_game))
        popup.menu.add(0, 3, 2, getString(R.string.mode_auto))
        popup.setOnMenuItemClickListener { item ->
            when (item.itemId) {
                1 -> setMode(SessionModeFfi.DESK)
                2 -> setMode(SessionModeFfi.GAME)
                3 -> setModeAuto()
            }
            true
        }
        popup.show()
    }

    /**
     * Shows "Game mode" for three seconds after an automatic switch, with an
     * Undo that pins the other mode.
     *
     * An automatic switch is never something that happened without a way back.
     */
    private fun showModeChip(confirmed: SessionModeFfi) {
        if (!::modeChip.isInitialized) return
        modeChipJob?.cancel()
        modeChip.text = getString(
            if (confirmed == SessionModeFfi.GAME) R.string.mode_chip_game else R.string.mode_chip_desk,
        )
        modeChip.visibility = View.VISIBLE
        modeChipJob = lifecycleScope.launch {
            delay(3_000)
            modeChip.visibility = View.GONE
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
        if (!pointerCapture.request()) return
        // The window answers through the listener below; a refusal arrives as a
        // release with no capture in between.
        surfaceView.requestPointerCapture()
        updatePointerButton()
    }

    private fun releasePointerCapture(why: String) {
        if (!pointerCapture.release(why)) return
        surfaceView.releasePointerCapture()
        client?.sendRelative(0, 0, 0)
        updatePointerButton()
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

    private fun updatePointerButton() {
        if (!::pointerButton.isInitialized) return
        pointerButton.setBackgroundColor(
            getColor(if (pointerCapture.isCaptured) R.color.overlay_on else R.color.overlay_off),
        )
        pointerButton.contentDescription = getString(
            if (pointerCapture.isCaptured) {
                R.string.pointer_capture_on_description
            } else {
                R.string.pointer_capture_description
            },
        )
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
        updateEditPadButton()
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
            touchPad.visibility = View.VISIBLE
            Toast.makeText(this, R.string.touch_edit_hint, Toast.LENGTH_LONG).show()
        } else {
            updateTouchPadVisibility()
        }
        updateEditPadButton()
    }

    /** Hides or shows the on-screen gamepad for this and later sessions. */
    private fun toggleTouchPadSetting() {
        if (editingPad) return
        TouchPadSetting.set(this, !TouchPadSetting.isOn(this))
        updateTouchPadVisibility()
        updateEditPadButton()
    }

    /** Shows the editor's buttons only when there is a pad to arrange. */
    private fun updateEditPadButton() {
        if (!::editPadButton.isInitialized) return
        val padOn = TouchPadSetting.isOn(this)
        // Offered whenever the stream has a layout, even when the pad is off,
        // so a pad that was put away can always be brought back.
        val landscape = resources.configuration.orientation ==
            android.content.res.Configuration.ORIENTATION_LANDSCAPE
        hidePadButton.visibility =
            if (touchLayout != null && !editingPad && landscape) View.VISIBLE else View.GONE
        hidePadButton.text = getString(
            if (padOn) R.string.touch_pad_hide_symbol else R.string.touch_pad_show_symbol,
        )
        hidePadButton.contentDescription = getString(
            if (padOn) R.string.touch_pad_hide else R.string.touch_pad_show,
        )
        val offered = padOn && touchLayout != null
        editPadButton.visibility = if (offered) View.VISIBLE else View.GONE
        editPadButton.text = getString(
            if (editingPad) R.string.touch_edit_done_symbol else R.string.touch_edit_symbol,
        )
        editPadButton.contentDescription = getString(
            if (editingPad) R.string.touch_edit_done else R.string.touch_edit,
        )
        resetPadButton.visibility = if (editingPad) View.VISIBLE else View.GONE
    }

    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        updateTouchPadVisibility()
        updateEditPadButton()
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
            landscape &&
            TouchPadSetting.isOn(this) &&
            active.physicalCount == 0 &&
            touchPad.hasLayout
        if (wanted) {
            if (active?.attachTouchPad() != null) {
                touchPad.visibility = View.VISIBLE
            }
        } else {
            touchPad.releaseAll()
            touchPad.visibility = View.GONE
            active?.detachTouchPad()
        }
    }

    private fun updatePairingButton() {
        if (!::pairingButton.isInitialized) {
            return
        }
        pairingButton.text = getString(
            if (pairingCode != null) R.string.pairing_on else R.string.pairing_symbol,
        )
        pairingButton.setBackgroundColor(
            getColor(if (pairingCode != null) R.color.overlay_on else R.color.overlay_off),
        )
    }

    private fun restartSession() {
        stopSession()
        startSession()
    }

    private fun updateQualityButton() {
        if (!::qualityButton.isInitialized) {
            return
        }
        qualityButton.text = if (quality.automaticQuality) {
            getString(R.string.quality_auto_button, quality.intent.label)
        } else {
            getString(R.string.quality_button, quality.height)
        }
        qualityButton.contentDescription = getString(R.string.quality_description, quality.summary)
    }

    /** Applies a host/playout/display frame-rate change without reconnecting. */
    private fun applyLiveFps(fps: Int) {
        currentHostFps = fps
        playbackClock?.setFrameRate(fps)
        telemetry?.updateFps(fps)
        applySurfaceCadence(fps)
        lastVideoSize?.takeIf { developer }?.let { size ->
            statusView.text = getString(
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
        val cadence = DisplayRefresh.cadence(fps, currentDisplayHz())
        if (Build.VERSION.SDK_INT >= 35) {
            runCatching { surfaceView.requestedFrameRate = cadence }
                .onFailure { Log.w("Oyna", "requestedFrameRate failed", it) }
        }
        val active = surface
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
     * up to the active refresh rate. A 60 Hz phone gets 30/60, a 90 Hz phone
     * gets 90, and a 144 Hz phone gets 144 instead of a fixed 120 ceiling.
     */
    private fun displayFrameRates(): List<Int> {
        val native = runCatching {
            display?.supportedModes?.map { it.refreshRate.roundToInt() }.orEmpty()
        }.getOrDefault(emptyList())
        val rates = DisplayRefresh.rates(currentDisplayHz(), native, quality.fps)
        // The policy never asks for frames the decoder cannot keep up with.
        return DecodeRate.offered(rates, decoderCeiling())
    }

    /**
     * The highest rate this device's decoder has been measured at, or `null`
     * when it has not been measured.
     *
     * Unmeasured is not a limit: a device we have not measured must not be
     * blocked from streaming at all, and the first session is how it gets
     * measured.
     */
    private fun decoderCeiling(): Int? {
        val budget = decodeBudget ?: return null
        val size = lastVideoSize ?: return null
        return budget.ceiling(
            DecodeBudgetStore.codecOf(size.codec),
            size.width.toUInt(),
            size.height.toUInt(),
        )?.toInt()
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
        val budget = decodeBudget ?: return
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
            updateQualityButton()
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
        updateQualityButton()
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

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(32.dp, 8.dp, 32.dp, 8.dp)
        }
        fun addLabel(text: String) {
            column.addView(
                TextView(this).apply {
                    this.text = text
                    textSize = 13f
                    setPadding(0, 14.dp, 0, 4.dp)
                },
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ),
            )
        }
        fun addRow(view: View) {
            column.addView(
                view,
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ),
            )
        }
        fun spinner(labels: List<String>, selected: Int): Spinner = Spinner(this).apply {
            adapter = ArrayAdapter(
                this@MainActivity,
                android.R.layout.simple_spinner_item,
                labels,
            ).apply {
                setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item)
            }
            setSelection(selected.coerceIn(0, labels.lastIndex))
        }

        val automatic = CheckBox(this).apply {
            isChecked = quality.automaticQuality
            text = getString(R.string.quality_automatic)
        }
        addRow(automatic)
        addLabel(getString(R.string.quality_profile))
        val intentValues = StreamIntent.entries
        val profileSpinner = spinner(
            intentValues.map { it.label },
            intentValues.indexOf(quality.intent),
        )
        addRow(profileSpinner)

        addLabel(getString(R.string.quality_resolution))
        val resolutionSpinner = spinner(resolutionLabels, resolutionIndex)
        addRow(resolutionSpinner)
        addLabel(getString(R.string.quality_fps_display, currentDisplayHz()))
        val fpsSpinner = spinner(fpsLabels, fpsValues.indexOf(selectedFps))
        addRow(fpsSpinner)
        addLabel(getString(R.string.quality_bitrate))
        val bitrateField = EditText(this).apply {
            setText(quality.bitrateKbps.toString())
            inputType = InputType.TYPE_CLASS_NUMBER
            isSingleLine = true
            textSize = 14f
            selectAll()
        }
        addRow(bitrateField)
        addLabel(getString(R.string.quality_cq))
        val qualitySpinner = spinner(qualityLabels, qualityValues.indexOf(quality.qualityPercent))
        addRow(qualitySpinner)
        val jitterValues = (listOf(70, 150, 300) + quality.maxJitterMs).distinct().sorted()
        fun jitterLabel(value: Int): String = when (value) {
            70 -> getString(R.string.quality_jitter_low)
            150 -> getString(R.string.quality_jitter_balanced)
            300 -> getString(R.string.quality_jitter_smooth)
            else -> getString(R.string.quality_jitter_value, value)
        }
        addLabel(getString(R.string.quality_jitter))
        val jitterSpinner = spinner(
            jitterValues.map(::jitterLabel),
            jitterValues.indexOf(quality.maxJitterMs),
        )
        addRow(jitterSpinner)
        addLabel(getString(R.string.quality_codec))
        val codecSpinner = spinner(codecLabels, codecOptions.indexOf(quality.codec).coerceAtLeast(0))
        addRow(codecSpinner)
        fun setManualEnabled(enabled: Boolean) {
            resolutionSpinner.isEnabled = enabled
            fpsSpinner.isEnabled = enabled
            bitrateField.isEnabled = enabled
            qualitySpinner.isEnabled = enabled
            codecSpinner.isEnabled = enabled
            profileSpinner.isEnabled = !enabled
        }
        setManualEnabled(!automatic.isChecked)
        automatic.setOnCheckedChangeListener { _, checked -> setManualEnabled(!checked) }
        addLabel(getString(R.string.quality_help))
        addRow(
            TextView(this).apply {
                setTextColor(0xFFB0B0B0.toInt())
                textSize = 12f
                this.text = getString(R.string.quality_note)
            },
        )

        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.quality_title)
            .setView(ScrollView(this).apply {
                isFillViewport = true
                addView(column)
            })
            .setPositiveButton(R.string.quality_apply, null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val automaticMode = automatic.isChecked
                val selectedIntent = intentValues[profileSpinner.selectedItemPosition]
                val bitrate = bitrateField.text.toString().toIntOrNull()
                if (!automaticMode &&
                    (bitrate == null ||
                        bitrate !in StreamQuality.MIN_BITRATE_KBPS..StreamQuality.MAX_BITRATE_KBPS)
                ) {
                    bitrateField.error = getString(
                        R.string.quality_invalid_bitrate,
                        StreamQuality.MIN_BITRATE_KBPS,
                        StreamQuality.MAX_BITRATE_KBPS,
                    )
                    return@setOnClickListener
                }
                val resolution = resolutions[resolutionSpinner.selectedItemPosition]
                val selectedCodec = codecOptions[codecSpinner.selectedItemPosition]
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
                    return@setOnClickListener
                }
                val updated = if (automaticMode) {
                    quality.copy(automaticQuality = true, intent = selectedIntent)
                } else {
                    StreamQuality(
                        width = resolution.width,
                        height = resolution.height,
                        fps = fpsValues[fpsSpinner.selectedItemPosition],
                        bitrateKbps = bitrate ?: quality.bitrateKbps,
                        qualityPercent = qualityValues[qualitySpinner.selectedItemPosition],
                        codec = selectedCodec,
                        maxJitterMs = jitterValues[jitterSpinner.selectedItemPosition],
                        automaticQuality = false,
                        intent = selectedIntent,
                    ).normalized()
                }
                val previous = quality
                val modeChanged = updated.automaticQuality != previous.automaticQuality ||
                    updated.intent != previous.intent
                quality = updated
                StreamQuality.save(this@MainActivity, updated)
                updateQualityButton()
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
            }
        }
        dialog.show()
    }

    private fun showPairing() {
        val input = EditText(this).apply {
            setText(pairingCode.orEmpty())
            hint = getString(R.string.pairing_hint)
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
            isSingleLine = true
            textSize = 13f
            setPadding(32.dp, 12.dp, 32.dp, 12.dp)
        }
        var dialog: AlertDialog? = null
        val pairButton = Button(this).apply {
            text = getString(R.string.add_title, deviceName)
            setOnClickListener {
                dialog?.dismiss()
                pairThisDevice()
            }
        }
        val layout = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(32.dp, 12.dp, 32.dp, 12.dp)
            addView(input)
            addView(pairButton)
        }
        val created = AlertDialog.Builder(this)
            .setTitle(R.string.pairing_title)
            .setMessage(R.string.pairing_help)
            .setView(layout)
            .setPositiveButton(R.string.pairing_apply, null)
            .setNeutralButton(R.string.pairing_clear, null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()
        dialog = created
        created.setOnShowListener {
            created.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val code = input.text.toString().trim()
                if (PairingKey.parse(code) == null) {
                    Toast.makeText(
                        this@MainActivity,
                        getString(R.string.pairing_invalid),
                        Toast.LENGTH_SHORT,
                    ).show()
                    return@setOnClickListener
                }
                pairingCode = code
                updatePairingButton()
                created.dismiss()
                Log.i("Oyna", "pinned TLS pairing enabled")
                restartSession()
            }
            if (pairingCode == null) {
                created.getButton(AlertDialog.BUTTON_NEUTRAL).visibility = View.GONE
            } else {
                created.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener {
                    pairingCode = null
                    updatePairingButton()
                    created.dismiss()
                    Log.i("Oyna", "pinned TLS pairing cleared")
                    restartSession()
                }
            }
        }
        created.show()
    }

    /** Plain words for where the session is (§3, F8). Technical text only with details on. */
    private fun showPhase(stream: StreamClient, phase: StreamClient.Phase) {
        if (client !== stream) return
        root.removeCallbacks(hideStatus)
        statusView.visibility = View.VISIBLE
        if (phase != StreamClient.Phase.RECONNECTING) root.removeCallbacks(showUnreachable)
        when (phase) {
            StreamClient.Phase.CONNECTING -> if (!developer) statusView.text = getString(R.string.session_opening, deviceName)
            StreamClient.Phase.LIVE -> {
                if (!developer) statusView.text = deviceName
                root.postDelayed(hideStatus, 2_000)
            }
            StreamClient.Phase.RECONNECTING -> {
                // F8: after 30 s say so plainly; the session stays open and keeps trying.
                if (!developer) statusView.text = getString(R.string.session_reconnecting)
                root.removeCallbacks(showUnreachable)
                root.postDelayed(showUnreachable, 30_000)
            }
            StreamClient.Phase.NEEDS_ADD -> {
                if (!developer) statusView.text = getString(R.string.session_needs_add, deviceName)
                if (!addAttempted) {
                    addAttempted = true
                    addThisDevice(stream)
                }
            }
            // A typed failure (an old version) already says what happened and what to do.
            StreamClient.Phase.ENDED -> if (!developer && stream.failure.value == null) {
                statusView.text = getString(R.string.session_ended)
            }
        }
    }

    /**
     * F2: both screens show the same six digits and emblems. The other device
     * must be waiting to add one (its person chose Add a device).
     */
    private fun addThisDevice(stream: StreamClient) {
        lifecycleScope.launch {
            statusView.visibility = View.VISIBLE
            statusView.text = getString(R.string.add_waiting, deviceName)
            val result = runCatching { stream.pairDevice { comparison -> askPairingComparison(comparison) } }
            result.exceptionOrNull()?.let { Log.e("Oyna", "device pairing failed", it) }
            val outcome = result.getOrNull()
            val pairResult = outcome?.result
            pairingSheet?.finish(pairResult == PairResult.TRUSTED, once = pairResult == PairResult.ONCE)
            pairingSheet = null
            if (client !== stream) return@launch
            when {
                pairResult == PairResult.TRUSTED || pairResult == PairResult.ONCE -> {
                    val authenticatedName = outcome.peerName?.trim()?.takeIf { it.isNotEmpty() }
                    if (authenticatedName != null) {
                        deviceName = authenticatedName
                    }
                    if (pairResult == PairResult.TRUSTED) {
                        RememberedDevices(this@MainActivity).remember(
                            RememberedDevices.Entry(
                                name = deviceName,
                                host = host,
                                port = port,
                                serviceName = serviceName,
                            ),
                        )
                    }
                    statusView.text = getString(R.string.session_opening, deviceName)
                    restartSession()
                }
                else -> {
                    val message = if (result.isFailure) {
                        getString(R.string.add_failed, deviceName)
                    } else {
                        getString(R.string.add_cancelled, deviceName)
                    }
                    statusView.text = message
                    AlertDialog.Builder(this@MainActivity)
                        .setTitle(getString(R.string.add_title, deviceName))
                        .setMessage(message)
                        .setPositiveButton(android.R.string.ok) { _, _ -> finish() }
                        .setCancelable(false)
                        .show()
                }
            }
        }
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
            pairingSheet = PairingSheet(this@MainActivity, comparison, deviceName) { answer.complete(it) }.also { it.show() }
            answer.await()
        }

    private fun handleTouch(view: View, event: MotionEvent): Boolean {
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
            swallowUntilUp = false
            relativeDown = false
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
        if (swallowUntilUp) {
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                swallowUntilUp = false
            }
            return true
        }
        if (action == MotionEvent.ACTION_POINTER_DOWN && event.pointerCount >= 2) {
            scrolling = true
            scrollAccum = 0f
            scrollLastY = averageY(event)
            if (relativeMode) {
                if (relativeDown) {
                    active.sendRelative(0, 0, 0)
                    relativeDown = false
                }
            } else {
                val point = mapTouch(view, event.getX(0), event.getY(0))
                active.sendPointer(point.first, point.second, 0, 2)
            }
            return true
        }
        if (scrolling) {
            if (action == MotionEvent.ACTION_MOVE && event.pointerCount >= 2) {
                val currentY = averageY(event)
                scrollAccum += currentY - scrollLastY
                scrollLastY = currentY
                val point = mapTouch(view, event.getX(0), event.getY(0))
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
            } else if (action == MotionEvent.ACTION_POINTER_UP) {
                scrolling = false
                swallowUntilUp = true
                relativeDown = false
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                scrolling = false
                swallowUntilUp = false
                relativeDown = false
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
        // coordinates are window-relative; the touch listener is view-local.
        val mouseX = event.getX(0) - surfaceView.left
        val mouseY = event.getY(0) - surfaceView.top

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
        val viewWidth = max(1, view.width)
        val viewHeight = max(1, view.height)
        val videoW = max(1, streamWidth)
        val videoH = max(1, streamHeight)
        val inputW = max(1, inputWidth)
        val inputH = max(1, inputHeight)
        val videoAspect = videoW.toFloat() / videoH
        val viewAspect = viewWidth.toFloat() / viewHeight
        val contentWidth: Float
        val contentHeight: Float
        val left: Float
        val top: Float
        if (viewAspect > videoAspect) {
            contentHeight = viewHeight.toFloat()
            contentWidth = contentHeight * videoAspect
            left = (viewWidth - contentWidth) / 2f
            top = 0f
        } else {
            contentWidth = viewWidth.toFloat()
            contentHeight = contentWidth / videoAspect
            left = 0f
            top = (viewHeight - contentHeight) / 2f
        }
        val normalizedX = ((x - left) / contentWidth).coerceIn(0f, 1f)
        val normalizedY = ((y - top) / contentHeight).coerceIn(0f, 1f)
        val fbX = (normalizedX * (inputW - 1)).roundToInt().coerceIn(0, inputW - 1)
        val fbY = (normalizedY * (inputH - 1)).roundToInt().coerceIn(0, inputH - 1)
        lastPointerX = fbX
        lastPointerY = fbY
        pointerKnown = true
        return fbX to fbY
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

    private fun toggleRelativeMode() {
        relativeMode = !relativeMode
        relativeDown = false
        scrolling = false
        swallowUntilUp = false
        relativeButton.text = getString(
            if (relativeMode) R.string.relative_mode_on else R.string.relative_mode,
        )
        relativeButton.setBackgroundColor(
            getColor(if (relativeMode) R.color.overlay_on else R.color.overlay_off),
        )
        hideKeyboard()
        client?.sendRelative(0, 0, 0)
    }

    private fun toggleKeyboard() {
        if (keyboardInput.hasFocus()) {
            hideKeyboard()
            return
        }
        keyboardInput.requestFocus()
        keyboardInput.postDelayed({
            WindowCompat.getInsetsController(window, keyboardInput)
                .show(WindowInsetsCompat.Type.ime())
        }, 100)
    }

    private fun toggleAudio() {
        val stream = client ?: return
        if (!stream.features.value.audio) {
            return
        }
        val enabled = !stream.audioEnabled.value
        stream.setAudio(enabled)
        audioPlayer?.setEnabled(enabled)
        updateAudioButton()
    }

    private fun updateAudioButton() {
        val enabled = client?.audioEnabled?.value == true
        audioButton.text = getString(if (enabled) R.string.audio_on else R.string.audio_off)
        audioButton.contentDescription = getString(
            if (enabled) R.string.audio_on_description else R.string.audio_off_description,
        )
        audioButton.setBackgroundColor(
            getColor(if (enabled) R.color.overlay_on else R.color.overlay_off),
        )
    }

    private fun showClipboard() {
        val stream = client ?: return
        if (!stream.features.value.clipboard) {
            return
        }
        AlertDialog.Builder(this)
            .setTitle(R.string.clipboard_title)
            .setMessage(R.string.clipboard_help)
            .setPositiveButton(R.string.clipboard_send) { _, _ ->
                val manager = getSystemService(ClipboardManager::class.java)
                val text = manager?.primaryClip?.takeIf { it.itemCount > 0 }
                    ?.getItemAt(0)?.coerceToText(this)?.toString()
                if (text.isNullOrEmpty()) {
                    Toast.makeText(this, R.string.clipboard_empty, Toast.LENGTH_SHORT).show()
                } else {
                    stream.sendClipboard(text)
                    Toast.makeText(this, R.string.clipboard_sent, Toast.LENGTH_SHORT).show()
                }
            }
            .setNeutralButton(R.string.clipboard_fetch) { _, _ ->
                clipboardFetchPending = true
                stream.requestClipboard()
                Toast.makeText(this, R.string.clipboard_requested, Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton(R.string.close, null)
            .show()
    }

    private fun onHostClipboard(text: String) {
        val manager = getSystemService(ClipboardManager::class.java)
        manager?.setPrimaryClip(ClipData.newPlainText(getString(R.string.app_name), text))
        clipboardFetchPending = false
        Log.i("Oyna", "clipboard copied to device chars=${text.length}")
        Toast.makeText(this, R.string.clipboard_received, Toast.LENGTH_SHORT).show()
    }

    private fun showDisplays() {
        val stream = client ?: return
        val displays = stream.features.value.displays
        if (displays.size <= 1) {
            return
        }
        AlertDialog.Builder(this)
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
        WindowCompat.getInsetsController(window, keyboardInput)
            .hide(WindowInsetsCompat.Type.ime())
        keyboardInput.clearFocus()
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

    private fun keysymFor(event: KeyEvent): Int {
        val unicode = event.getUnicodeChar(event.metaState)
        if (unicode > 0) {
            return unicode
        }
        return when (event.keyCode) {
            KeyEvent.KEYCODE_ENTER -> 0xFF0D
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

    override fun onResume() {
        super.onResume()
        hideSystemBars()
        if (surfaceReady) {
            startSession()
        }
    }

    override fun onPause() {
        hideKeyboard()
        stopSession()
        super.onPause()
    }

    override fun onDestroy() {
        runCatching {
            getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(networkCallback)
        }
        networkKey = null
        root.removeCallbacks(hideStatus)
        root.removeCallbacks(showUnreachable)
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
            updatePointerButton()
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
                target.sendKey(true, keysym)
                target.sendKey(false, keysym)
                index += Character.charCount(codePoint)
            }
        }
    }

    /** 16:9 SurfaceView that letterboxes inside the activity. */
    private class AspectSurfaceView(context: Context) : SurfaceView(context) {
        init {
            isFocusable = true
            isFocusableInTouchMode = true
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            var width = MeasureSpec.getSize(widthMeasureSpec)
            var height = MeasureSpec.getSize(heightMeasureSpec)
            if (width * 9 > height * 16) {
                width = height * 16 / 9
            } else {
                height = width * 9 / 16
            }
            setMeasuredDimension(max(1, width), max(1, height))
        }

        override fun performClick(): Boolean {
            super.performClick()
            return true
        }
    }

    /** 16:9 TextureView that letterboxes inside the activity. */
    private class AspectTextureView(context: Context) : TextureView(context) {
        init {
            isFocusable = true
            isFocusableInTouchMode = true
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            var width = MeasureSpec.getSize(widthMeasureSpec)
            var height = MeasureSpec.getSize(heightMeasureSpec)
            if (width * 9 > height * 16) {
                width = height * 16 / 9
            } else {
                height = width * 9 / 16
            }
            setMeasuredDimension(max(1, width), max(1, height))
        }

        override fun performClick(): Boolean {
            super.performClick()
            return true
        }
    }

    companion object {
        private const val DEFAULT_HOST = "192.168.1.5"
        private const val DEFAULT_PORT = 5901
        private const val RELATIVE_SENSITIVITY = 1.75f
        private const val GAMEPAD_SENSITIVITY = 14f
        /**
         * Jitter buffer ceiling. It bounds added latency; outages longer than
         * this (e.g. Bluetooth coexistence slices) show as a brief hitch.
         */
        private const val COEX_STALL_MS = 150
        private const val COEX_WINDOW_SECONDS = 8
        private const val COEX_STALLED_SECONDS = 5
    }
}
