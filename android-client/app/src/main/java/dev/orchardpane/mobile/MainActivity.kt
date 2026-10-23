package dev.orchardpane.mobile

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.app.AlertDialog
import android.graphics.Color
import android.graphics.SurfaceTexture
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.util.Log
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.view.WindowManager
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.enableEdgeToEdge
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * Full-screen Compose-free Android presenter: a TextureView, a MediaCodec
 * decoder, and an IME bridge for remote text input.
 */
class MainActivity : ComponentActivity() {
    private lateinit var root: FrameLayout
    private lateinit var surfaceView: AspectTextureView
    private lateinit var statusView: TextView
    private lateinit var relativeButton: Button
    private lateinit var keyboardButton: Button
    private lateinit var pairingButton: Button
    private lateinit var audioButton: Button
    private lateinit var clipboardButton: Button
    private lateinit var displayButton: Button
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

    private var host = DEFAULT_HOST
    private var port = DEFAULT_PORT
    private var udp = true
    private var forceH264 = false
    private var pairingCode: String? = null
    private var client: StreamClient? = null
    private var decoder: VideoDecoder? = null
    private var sessionJob: Job? = null
    private var sessionStarted = false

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
    private var mouseLastX = 0f
    private var mouseLastY = 0f

    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        host = intent.getStringExtra("host")?.trim()?.takeIf { it.isNotEmpty() } ?: DEFAULT_HOST
        port = intent.getIntExtra("port", DEFAULT_PORT).takeIf { it in 1..65535 } ?: DEFAULT_PORT
        val emulator = Build.FINGERPRINT.contains("generic", ignoreCase = true) ||
            Build.MODEL.contains("sdk_gphone", ignoreCase = true) ||
            Build.MODEL.contains("emulator", ignoreCase = true)
        udp = intent.getBooleanExtra("udp", !emulator)
        forceH264 = intent.getBooleanExtra("h264", false)
        pairingCode = (intent.getStringExtra("pairing") ?: intent.getStringExtra("pairingCode"))
            ?.trim()
            ?.takeIf { it.isNotEmpty() }

        root = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
            isFocusableInTouchMode = true
        }

        surfaceView = AspectTextureView(this)
        root.addView(
            surfaceView,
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
            text = getString(R.string.status_connecting, host, port)
        }
        root.addView(
            statusView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP or Gravity.START,
            ).apply { setMargins(20.dp, 20.dp, 20.dp, 20.dp) },
        )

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
        relativeButton = actionButton(
            getString(R.string.relative_mode),
            getString(R.string.relative_mode_description),
        ) { toggleRelativeMode() }
        keyboardButton = actionButton(
            getString(R.string.keyboard_symbol),
            getString(R.string.keyboard_description),
        ) { toggleKeyboard() }.apply {
            textSize = 18f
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
        val topRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
        }
        topRow.addView(
            pairingButton,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = 8.dp },
        )
        topRow.addView(
            relativeButton,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = 8.dp },
        )
        topRow.addView(keyboardButton)
        val featureRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
        }
        featureRow.addView(
            audioButton,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = 8.dp },
        )
        featureRow.addView(
            clipboardButton,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = 8.dp },
        )
        featureRow.addView(displayButton)
        val toolbar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.END
        }
        toolbar.addView(topRow)
        toolbar.addView(
            featureRow,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = 6.dp },
        )
        root.addView(
            toolbar,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP or Gravity.END,
            ).apply { setMargins(20.dp, 20.dp, 20.dp, 20.dp) },
        )

        setContentView(root)
        updatePairingButton()
        hideSystemBars()
        root.requestFocus()

        surfaceView.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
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

            override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit
        }

        surfaceView.setOnTouchListener { view, event -> handleTouch(view, event) }
    }

    private fun actionButton(label: String, description: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            textSize = 14f
            setTextColor(Color.WHITE)
            contentDescription = description
            setBackgroundColor(0x99000000.toInt())
            minWidth = 0
            minHeight = 0
            setPadding(20.dp, 10.dp, 20.dp, 10.dp)
            isFocusable = false
            setOnClickListener { onClick() }
        }

    private fun startSession() {
        val currentSurface = surface
        if (!surfaceReady || currentSurface == null || sessionStarted) {
            return
        }
        sessionStarted = true
        val stream = StreamClient(host, port, udp, forceH264, pairingCode)
        val clock = PlaybackClock()
        val videoDecoder = VideoDecoder(clock)
        val player = AudioPlayer(clock).also { it.start() }
        client = stream
        decoder = videoDecoder
        audioPlayer = player
        clipboardFetchPending = false
        audioButton.visibility = View.GONE
        clipboardButton.visibility = View.GONE
        displayButton.visibility = View.GONE
        sessionJob = lifecycleScope.launch {
            launch {
                stream.status.collect { status ->
                    statusView.text = getString(R.string.status_generic, status)
                }
            }
            launch {
                stream.videoSize.filterNotNull().collect { size ->
                    streamWidth = size.width
                    streamHeight = size.height
                    statusView.text = getString(
                        R.string.status_stream,
                        size.codec,
                        size.width,
                        size.height,
                        size.fps,
                        size.transport,
                    )
                    val activeSurface = surface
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
                    clipboardButton.visibility = if (features.clipboard) View.VISIBLE else View.GONE
                    displayButton.visibility = if (features.displays.size > 1) View.VISIBLE else View.GONE
                    player.setEnabled(features.audio && stream.audioEnabled.value)
                    updateAudioButton()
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
        stream.start()
    }

    private fun stopSession() {
        sessionStarted = false
        relativeDown = false
        sessionJob?.cancel()
        sessionJob = null
        client?.stop()
        client = null
        decoder?.stop()
        decoder = null
        audioPlayer?.stop()
        audioPlayer = null
    }

    private fun updatePairingButton() {
        if (!::pairingButton.isInitialized) {
            return
        }
        pairingButton.text = getString(
            if (pairingCode != null) R.string.pairing_on else R.string.pairing_symbol,
        )
        pairingButton.setBackgroundColor(
            if (pairingCode != null) 0xCC1F6F3F.toInt() else 0x99000000.toInt(),
        )
    }

    private fun restartSession() {
        stopSession()
        startSession()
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
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.pairing_title)
            .setMessage(R.string.pairing_help)
            .setView(input)
            .setPositiveButton(R.string.pairing_apply, null)
            .setNeutralButton(R.string.pairing_clear, null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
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
                dialog.dismiss()
                Log.i("OrchardMobile", "pinned TLS pairing enabled")
                restartSession()
            }
            if (pairingCode == null) {
                dialog.getButton(AlertDialog.BUTTON_NEUTRAL).visibility = View.GONE
            } else {
                dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener {
                    pairingCode = null
                    updatePairingButton()
                    dialog.dismiss()
                    Log.i("OrchardMobile", "pinned TLS pairing cleared")
                    restartSession()
                }
            }
        }
        dialog.show()
    }

    private fun handleTouch(view: View, event: MotionEvent): Boolean {
        val active = client ?: return true
        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) {
            return handleMouse(active, event)
        }
        if (streamWidth <= 0 || streamHeight <= 0) {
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

    private fun handleMouse(active: StreamClient, event: MotionEvent): Boolean {
        val point = mapTouch(surfaceView, event.getX(0), event.getY(0))
        val buttons = hostButtonMask(event.buttonState)
        val action = event.actionMasked
        when (action) {
            MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_MOVE -> {
                if (relativeMode) {
                    val dx = event.getX(0) - mouseLastX
                    val dy = event.getY(0) - mouseLastY
                    mouseLastX = event.getX(0)
                    mouseLastY = event.getY(0)
                    if (dx != 0f || dy != 0f || buttons != 0) {
                        active.sendRelative(
                            (dx * RELATIVE_SENSITIVITY).roundToInt(),
                            (dy * RELATIVE_SENSITIVITY).roundToInt(),
                            buttons,
                        )
                    }
                } else {
                    active.sendPointer(point.first, point.second, buttons, 0)
                }
            }
            MotionEvent.ACTION_BUTTON_PRESS -> {
                active.sendPointer(point.first, point.second, buttons, 1)
            }
            MotionEvent.ACTION_BUTTON_RELEASE -> {
                active.sendPointer(point.first, point.second, buttons, 2)
            }
            MotionEvent.ACTION_SCROLL -> {
                val vertical = (event.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120f).roundToInt()
                val horizontal = (event.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120f).roundToInt()
                if (vertical != 0 || horizontal != 0) {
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
                mouseLastX = event.getX(0)
                mouseLastY = event.getY(0)
                if (buttons != 0) {
                    active.sendPointer(point.first, point.second, buttons, 1)
                }
            }
            MotionEvent.ACTION_UP -> {
                if (buttons != 0) {
                    active.sendPointer(point.first, point.second, 0, 2)
                }
            }
            else -> return false
        }
        return true
    }

    private fun hostButtonMask(state: Int): Int {
        var mask = 0
        if (state and MotionEvent.BUTTON_PRIMARY != 0) mask = mask or 1
        if (state and MotionEvent.BUTTON_TERTIARY != 0) mask = mask or 2
        if (state and MotionEvent.BUTTON_SECONDARY != 0) mask = mask or 4
        return mask
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        val active = client
        if (active != null && event.source and InputDevice.SOURCE_MOUSE == InputDevice.SOURCE_MOUSE) {
            if (handleMouse(active, event)) {
                return true
            }
        }
        if (active != null &&
            event.source and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK &&
            event.actionMasked == MotionEvent.ACTION_MOVE
        ) {
            val x = event.getAxisValue(MotionEvent.AXIS_X)
            val y = event.getAxisValue(MotionEvent.AXIS_Y)
            if (abs(x) > 0.18f || abs(y) > 0.18f) {
                active.sendRelative(
                    (x * GAMEPAD_SENSITIVITY).roundToInt(),
                    (y * GAMEPAD_SENSITIVITY).roundToInt(),
                    0,
                )
            }
            val scroll = event.getAxisValue(MotionEvent.AXIS_RY)
            if (abs(scroll) > 0.25f) {
                active.sendRelative(0, 0, 0, scrollY = (scroll * 120f).roundToInt())
            }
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
        val active = client ?: return true
        val x = lastPointerX.takeIf { it > 0 } ?: streamWidth / 2
        val y = lastPointerY.takeIf { it > 0 } ?: streamHeight / 2
        active.sendPointer(x, y, if (down) button else 0, if (down) 1 else 2)
        return true
    }
    private fun mapTouch(view: View, x: Float, y: Float): Pair<Int, Int> {
        val clampedX = x.coerceIn(0f, max(0f, view.width - 1f))
        val clampedY = y.coerceIn(0f, max(0f, view.height - 1f))
        val fbX = (clampedX / max(1, view.width) * streamWidth).roundToInt()
        val fbY = (clampedY / max(1, view.height) * streamHeight).roundToInt()
        lastPointerX = fbX
        lastPointerY = fbY
        return fbX to fbY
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
            if (relativeMode) 0xCC1B5E20.toInt() else 0x99000000.toInt(),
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
            if (enabled) 0xCC1B5E20.toInt() else 0x99000000.toInt(),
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
        Log.i("OrchardMobile", "clipboard copied to device chars=${text.length}")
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
        if (handleGamepadButton(event, true)) {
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
        if (handleGamepadButton(event, false)) {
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
        stopSession()
        super.onDestroy()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            hideSystemBars()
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
    }
}


