package oyna.abugeek.mobile

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.media.MediaCodec
import android.media.MediaFormat
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Bundle
import android.text.InputType
import android.util.Log
import android.view.Gravity
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import com.google.android.material.button.MaterialButton as Button
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.Platform
import uniffi.oyna_core_ffi.RoomCasterInfo
import uniffi.oyna_core_ffi.RoomPanelConfig
import uniffi.oyna_core_ffi.RoomPanelSession
import uniffi.oyna_core_ffi.RoomPanelState
import java.io.InputStream
import java.io.OutputStream
import java.io.PushbackInputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.roundToInt

/**
 * Android Room Panel Activity (Phase 2 D2 / D3 / D4).
 *
 * Runs the Oyna viewer for conference rooms and classrooms:
 * - Full-screen idle card: Room Name ("Room 204"), "Cast from Oyna on your laptop",
 *   and background dial-and-serve listening on port 5901.
 * - Admin PIN lock protecting room settings and clearing paired laptops.
 * - Hardware video decoding via MediaCodec on [SurfaceView] with zero-copy presentation.
 * - Multi-touch and stylus touch-back injection back to the casting laptop.
 * - Second-caster handshake (D4): prompts panel before switching active cast.
 * - Honest state corner label showing active caster identity.
 */
class RoomPanelActivity : Activity(), SurfaceHolder.Callback {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private var listenJob: Job? = null

    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()
    private val Float.dp: Float
        get() = this * resources.displayMetrics.density

    private lateinit var root: FrameLayout
    private lateinit var surfaceView: SurfaceView
    private lateinit var idleCard: LinearLayout
    private lateinit var roomNameText: TextView
    private lateinit var idleSubtitle: TextView
    private lateinit var statusBadge: TextView
    private lateinit var casterCornerBadge: TextView
    private lateinit var switchBanner: LinearLayout
    private lateinit var switchPromptText: TextView
    private lateinit var pauseWatermark: TextView
    private lateinit var disconnectButton: Button

    private lateinit var core: Core
    private lateinit var panelSession: RoomPanelSession

    private var activeSocket: Socket? = null
    private var activeInput: InputStream? = null
    private var socketOut: OutputStream? = null
    private var pendingSocket: Socket? = null
    private var pendingInput: InputStream? = null
    private var pendingSocketOut: OutputStream? = null

    private var streamReaderJob: Job? = null
    private var broadcastJob: Job? = null
    private var broadcastSocket: DatagramSocket? = null
    private var nsdManager: NsdManager? = null
    private var nsdListener: NsdManager.RegistrationListener? = null

    @Volatile
    private var surface: Surface? = null

    private val codecLock = Any()
    private var videoCodec: MediaCodec? = null
    private var streamWidth = 1920
    private var streamHeight = 1080
    private var cachedSps: ByteArray? = null
    private var cachedPps: ByteArray? = null
    private var pendingKeyframe: ByteArray? = null
    private var pendingPtsUs: Long = 0L
    private var roomPairingSheet: PairingSheet? = null

    @Volatile
    private var isPaused = false

    private val prefs by lazy { getSharedPreferences(PREFS_ROOM, Context.MODE_PRIVATE) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)

        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        hideSystemUi()

        val savedRoomName = prefs.getString(KEY_ROOM_NAME, getString(R.string.room_panel_default_name)) ?: "Room 204"
        core = DeviceCore.getRoom(this, savedRoomName)

        val config = RoomPanelConfig(
            roomName = savedRoomName,
            port = DEFAULT_ROOM_PORT.toUShort(),
            width = 1920u,
            height = 1080u,
            fps = 60u,
            requirePinForPairing = prefs.getBoolean(KEY_REQUIRE_PIN, false),
        )
        panelSession = RoomPanelSession(core, config)

        buildUi()
        startBackgroundListener()
        advertiseMdns(savedRoomName)
        startBroadcastResponder()
    }

    private fun hideSystemUi() {
        window.decorView.systemUiVisibility = (
            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                or View.SYSTEM_UI_FLAG_FULLSCREEN
                or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
        )
    }

    private fun buildUi() {
        root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#040711"))
        }

        // 1. Hardware video surface (D2)
        surfaceView = SurfaceView(this).apply {
            holder.addCallback(this@RoomPanelActivity)
            setOnTouchListener { _, event -> handleTouchInput(event) }
            visibility = View.GONE
        }
        root.addView(surfaceView, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))

        // 2. Full-screen Idle Card (D3)
        idleCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setPadding(40.dp, 40.dp, 40.dp, 40.dp)

            // Emblem
            addView(ImageView(this@RoomPanelActivity).apply {
                setImageResource(R.drawable.ic_console_mark)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, LinearLayout.LayoutParams(64.dp, 64.dp).apply { bottomMargin = 20.dp })

            // Room Name
            roomNameText = TextView(this@RoomPanelActivity).apply {
                text = panelSession.roomName()
                textSize = 38f
                setTypeface(null, Typeface.BOLD)
                setTextColor(Color.WHITE)
                gravity = Gravity.CENTER
                setOnLongClickListener {
                    promptAdminPin()
                    true
                }
            }
            addView(roomNameText)

            // Idle Subtitle
            idleSubtitle = TextView(this@RoomPanelActivity).apply {
                text = getString(R.string.room_panel_idle_subtitle)
                textSize = 18f
                setTextColor(Color.parseColor("#94a3b8"))
                setPadding(0, 10.dp, 0, 24.dp)
                gravity = Gravity.CENTER
            }
            addView(idleSubtitle)

            // Ready / Listening Status Pill
            statusBadge = TextView(this@RoomPanelActivity).apply {
                text = getString(R.string.room_panel_listening_status, DEFAULT_ROOM_PORT)
                textSize = 13f
                setTextColor(Color.parseColor("#38bdf8"))
                background = GradientDrawable().apply {
                    setColor(Color.parseColor("#0f172a"))
                    cornerRadius = 20f.dp
                    setStroke(1.dp, Color.parseColor("#1e293b"))
                }
                setPadding(16.dp, 8.dp, 16.dp, 8.dp)
            }
            addView(statusBadge)
        }
        root.addView(idleCard, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))

        // Admin Lock icon button in top-right
        val adminLockBtn = Button(this).apply {
            text = getString(R.string.room_panel_admin_lock)
            ConsoleStyle.button(this)
            textSize = 12f
            setOnClickListener { promptAdminPin() }
        }
        root.addView(adminLockBtn, FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            gravity = Gravity.TOP or Gravity.END
            topMargin = 20.dp
            marginEnd = 24.dp
        })

        // 3. Corner Honest State Label (D4)
        casterCornerBadge = TextView(this).apply {
            textSize = 12f
            setTextColor(Color.parseColor("#e2e8f0"))
            background = GradientDrawable().apply {
                setColor(Color.parseColor("#cc0f172a"))
                cornerRadius = 14f.dp
                setStroke(1.dp, Color.parseColor("#334155"))
            }
            setPadding(12.dp, 6.dp, 12.dp, 6.dp)
            visibility = View.GONE
        }
        root.addView(casterCornerBadge, FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            gravity = Gravity.TOP or Gravity.START
            topMargin = 20.dp
            marginStart = 24.dp
        })

        // Disconnect Cast button (top-right when casting)
        disconnectButton = Button(this).apply {
            text = getString(R.string.room_panel_disconnect)
            ConsoleStyle.button(this)
            textSize = 11f
            visibility = View.GONE
            setOnClickListener { disconnectActiveCast() }
        }
        root.addView(disconnectButton, FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            gravity = Gravity.TOP or Gravity.END
            topMargin = 20.dp
            marginEnd = 24.dp
        })

        // 4. Second Caster Switch Banner (D4)
        switchBanner = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = GradientDrawable().apply {
                setColor(Color.parseColor("#f10f172a"))
                cornerRadius = 16f.dp
                setStroke(1.dp, Color.parseColor("#38bdf8"))
            }
            setPadding(20.dp, 12.dp, 20.dp, 12.dp)
            visibility = View.GONE

            switchPromptText = TextView(this@RoomPanelActivity).apply {
                textSize = 14f
                setTextColor(Color.WHITE)
            }
            addView(switchPromptText, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))

            addView(Button(this@RoomPanelActivity).apply {
                text = getString(R.string.room_panel_accept)
                ConsoleStyle.button(this, primary = true)
                textSize = 12f
                setOnClickListener { handleSwitchConfirmation(accept = true) }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                marginEnd = 8.dp
            })

            addView(Button(this@RoomPanelActivity).apply {
                text = getString(R.string.room_panel_decline)
                ConsoleStyle.button(this)
                textSize = 12f
                setOnClickListener { handleSwitchConfirmation(accept = false) }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        }
        root.addView(switchBanner, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            gravity = Gravity.TOP
            topMargin = 70.dp
            marginStart = 40.dp
            marginEnd = 40.dp
        })

        // 5. Calm Paused Watermark (D5)
        pauseWatermark = TextView(this).apply {
            text = getString(R.string.room_panel_paused)
            textSize = 24f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.parseColor("#a0ffffff"))
            gravity = Gravity.CENTER
            setBackgroundColor(Color.parseColor("#80000000"))
            visibility = View.GONE
        }
        root.addView(pauseWatermark, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))

        setContentView(root)
    }

    // --- Admin Lock & Settings (D3) ---

    private fun promptAdminPin() {
        val input = EditText(this).apply {
            inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
            hint = "4-digit PIN"
            setPadding(20.dp, 16.dp, 20.dp, 16.dp)
        }
        AlertDialog.Builder(this)
            .setTitle(R.string.room_panel_admin_pin_prompt)
            .setView(input)
            .setPositiveButton(android.R.string.ok) { _, _ ->
                val entered = input.text.toString()
                if (panelSession.verifyAdminPin(entered)) {
                    showAdminSettingsDialog(entered)
                } else {
                    Toast.makeText(this, R.string.room_panel_admin_pin_wrong, Toast.LENGTH_SHORT).show()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun showAdminSettingsDialog(adminPin: String) {
        val view = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(24.dp, 16.dp, 24.dp, 16.dp)

            // Rename
            val nameField = EditText(this@RoomPanelActivity).apply {
                setText(panelSession.roomName())
                hint = getString(R.string.room_panel_rename)
                setSingleLine()
            }
            addView(TextView(this@RoomPanelActivity).apply { text = getString(R.string.room_panel_rename); setTextColor(ConsoleStyle.muted(context)) })
            addView(nameField)

            // Clear Pairings
            addView(Button(this@RoomPanelActivity).apply {
                text = getString(R.string.room_panel_clear_pairings)
                ConsoleStyle.button(this)
                setOnClickListener {
                    AlertDialog.Builder(this@RoomPanelActivity)
                        .setTitle(R.string.room_panel_clear_pairings)
                        .setMessage(R.string.room_panel_clear_pairings_confirm)
                        .setPositiveButton(R.string.room_panel_clear_pairings) { _, _ ->
                            try {
                                val cleared = panelSession.clearRoomPairings(adminPin)
                                Toast.makeText(this@RoomPanelActivity, getString(R.string.room_panel_clear_pairings_done) + " ($cleared)", Toast.LENGTH_SHORT).show()
                            } catch (e: Exception) {
                                Log.e(TAG, "clear room pairings failed", e)
                            }
                        }
                        .setNegativeButton(android.R.string.cancel, null)
                        .show()
                }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 16.dp })

            // Change PIN
            addView(Button(this@RoomPanelActivity).apply {
                text = getString(R.string.room_panel_change_pin)
                ConsoleStyle.button(this)
                setOnClickListener { promptChangeAdminPin(adminPin) }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 8.dp })
        }

        AlertDialog.Builder(this)
            .setTitle(R.string.room_panel_admin_settings)
            .setView(view)
            .setPositiveButton(android.R.string.ok) { _, _ ->
                val nameEdit = (view.getChildAt(1) as? EditText)?.text?.toString()?.trim()
                if (!nameEdit.isNullOrEmpty()) {
                    panelSession.setRoomName(nameEdit)
                    prefs.edit().putString(KEY_ROOM_NAME, nameEdit).apply()
                    roomNameText.text = nameEdit
                    advertiseMdns(nameEdit)
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun promptChangeAdminPin(oldPin: String) {
        val newPinInput = EditText(this).apply {
            inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
            hint = "New 4-digit PIN"
            setPadding(20.dp, 16.dp, 20.dp, 16.dp)
        }
        AlertDialog.Builder(this)
            .setTitle(R.string.room_panel_change_pin)
            .setView(newPinInput)
            .setPositiveButton(android.R.string.ok) { _, _ ->
                val newPin = newPinInput.text.toString().trim()
                if (newPin.length >= 4) {
                    try {
                        core.changeAdminPin(oldPin, newPin)
                        Toast.makeText(this, "PIN updated", Toast.LENGTH_SHORT).show()
                    } catch (e: Exception) {
                        Toast.makeText(this, "Failed to update PIN: ${e.message}", Toast.LENGTH_SHORT).show()
                    }
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    // --- Background Dial-and-Serve Listener (D1 / D2 / D3) ---

    private fun startBackgroundListener() {
        listenJob?.cancel()
        listenJob = scope.launch(Dispatchers.IO) {
            try {
                val serverSocket = ServerSocket(DEFAULT_ROOM_PORT)
                Log.i(TAG, "Room panel listening on port $DEFAULT_ROOM_PORT")
                while (isActive) {
                    val client = serverSocket.accept()
                    Log.i(TAG, "Incoming cast dial-out from ${client.inetAddress.hostAddress}")
                    handleIncomingConnection(client)
                }
            } catch (e: Exception) {
                if (isActive) {
                    Log.w(TAG, "Server socket closed: ${e.message}")
                }
            }
        }
    }

    private suspend fun handleIncomingConnection(socket: Socket) {
        withContext(Dispatchers.IO) {
            try {
                socket.tcpNoDelay = true
                val rawInput = socket.getInputStream()
                val firstByte = rawInput.read()
                if (firstByte < 0) {
                    socket.close()
                    return@withContext
                }
                val pbi = PushbackInputStream(rawInput, 1)
                pbi.unread(firstByte)

                val (input: InputStream, output: OutputStream, peerKey: ByteArray) = if (firstByte == 0x16) {
                    // TLS ClientHello: the caster's dial_and_serve connects and
                    // writes its TLS ClientHello before anything else, so this
                    // socket is the server side of that mutual TLS handshake.
                    val session = CoreTls.accept(core, socket, pbi)
                    if (session.isPairing()) {
                        Log.i(TAG, "pairing comparison from ${socket.inetAddress.hostAddress}")
                        var outcome = PairOutcome(PairResult.DECLINED)
                        try {
                            outcome = CoreTls.pairAccept(
                                core,
                                socket,
                                session,
                                uniffi.oyna_core_ffi.DeviceKind.ROOM,
                            ) { comparison ->
                                askRoomPairingComparison(comparison)
                            }
                            Log.i(TAG, "room pairing finished: ${outcome.result.name.lowercase()}")
                        } catch (error: Exception) {
                            Log.w(TAG, "room pairing failed: ${error.message}")
                        } finally {
                            withContext(Dispatchers.Main) {
                                roomPairingSheet?.finish(
                                    outcome.result == PairResult.TRUSTED,
                                    once = outcome.result == PairResult.ONCE,
                                )
                                roomPairingSheet = null
                            }
                            runCatching { socket.close() }
                        }
                        return@withContext
                    }
                    val key = session.peerPublicKey()
                    if (key == null) {
                        // Mutual TLS always carries a device certificate; a
                        // session without one has no identity to admit, so
                        // refuse rather than substitute a zeroed key.
                        Log.w(TAG, "cast connection rejected: TLS session has no peer certificate")
                        socket.close()
                        return@withContext
                    }
                    Triple(TlsInput(socket, session), TlsOutput(socket, session), key)
                } else {
                    // A caster that does not open with a TLS ClientHello has no
                    // device identity: a host never serves plaintext (the CLI
                    // --allow-plaintext-loopback rig flag is bound to
                    // 127.0.0.1), so refuse rather than admit an anonymous one.
                    Log.w(TAG, "cast connection rejected: first byte 0x%02x is not a TLS ClientHello".format(firstByte))
                    socket.close()
                    return@withContext
                }

                // OYN1 reverse role handshake read:
                // Verify laptop identity and cast permissions.
                val remoteName = socket.inetAddress.hostName ?: "Laptop"
                val caster = RoomCasterInfo(
                    name = remoteName,
                    publicKey = peerKey,
                    deviceId = ByteArray(8) { 0 },
                    platform = Platform.UNKNOWN,
                )

                val admitted = panelSession.onCastRequested(caster)
                withContext(Dispatchers.Main) {
                    if (admitted) {
                        transitionToCasting(caster, socket, input, output)
                    } else {
                        // Supersede any unconfirmed pending connection
                        runCatching { pendingSocket?.close() }
                        pendingSocket = socket
                        pendingInput = input
                        pendingSocketOut = output
                        // Second caster handshake (D4)
                        showSwitchPrompt(caster)
                    }
                }
            } catch (e: Exception) {
                Log.e(TAG, "Cast handshake error", e)
                runCatching { socket.close() }
            }
        }
    }

    private fun transitionToCasting(caster: RoomCasterInfo, socket: Socket, input: InputStream, out: OutputStream) {
        releaseRoomVideoDecoder(clearParameterSets = true)
        activeSocket = socket
        activeInput = input
        socketOut = out
        idleCard.visibility = View.GONE
        surfaceView.visibility = View.VISIBLE
        casterCornerBadge.apply {
            text = getString(R.string.room_panel_casting_from, caster.name)
            visibility = View.VISIBLE
        }
        disconnectButton.visibility = View.VISIBLE
        switchBanner.visibility = View.GONE
        isPaused = false
        pauseWatermark.visibility = View.GONE
        advertiseMdns()

        // Send OYN1 Hello to the caster so it starts transmitting video frames
        scope.launch(Dispatchers.IO) {
            try {
                out.write(createHelloPacket())
                out.flush()
                Log.i(TAG, "Sent OYN1 Hello to caster")
            } catch (e: Exception) {
                Log.w(TAG, "Failed to send Hello: ${e.message}")
            }
        }

        startStreamReader(socket, input, out)
    }

    private fun createHelloPacket(width: Int = 1920, height: Int = 1080, fps: Int = 60): ByteArray {
        val payload = ByteArray(14)
        // version = 1 (u16)
        payload[0] = 0
        payload[1] = 1
        // codec = 0 (H264)
        payload[2] = 0
        // HELLO_FLAG_ROLE_REVERSE (0x08): the panel sends this hello first on
        // the caster's dial-out connection (phase-2-reverse-dial-out-casting.md,
        // crates/protocol/src/capabilities.rs); without it the hello reads as a
        // normal viewer-initiated one.
        payload[3] = 0x08
        // width (u16)
        payload[4] = (width shr 8).toByte()
        payload[5] = (width and 0xff).toByte()
        // height (u16)
        payload[6] = (height shr 8).toByte()
        payload[7] = (height and 0xff).toByte()
        // fps (u16)
        payload[8] = (fps shr 8).toByte()
        payload[9] = (fps and 0xff).toByte()
        // bitrate_kbps = 10000 (u32)
        val bitrate = 10000
        payload[10] = (bitrate shr 24).toByte()
        payload[11] = (bitrate shr 16).toByte()
        payload[12] = (bitrate shr 8).toByte()
        payload[13] = (bitrate and 0xff).toByte()
        return oyn1Packet(1, payload) // kind 1 = TYPE_HELLO
    }

    private fun showSwitchPrompt(pending: RoomCasterInfo) {
        val currentName = panelSession.activeCaster()?.name ?: "Current"
        switchPromptText.text = getString(R.string.room_panel_second_caster_message, pending.name, currentName)
        switchBanner.visibility = View.VISIBLE
    }

    private fun handleSwitchConfirmation(accept: Boolean) {
        val switched = panelSession.confirmCastSwitch(accept)
        switchBanner.visibility = View.GONE
        if (accept && switched != null) {
            // Close previous active caster so its host receives clean notification (D4)
            runCatching { activeSocket?.close() }
            val nextSocket = pendingSocket
            val nextInput = pendingInput
            val nextOut = pendingSocketOut
            pendingSocket = null
            pendingInput = null
            pendingSocketOut = null

            if (nextSocket != null && nextInput != null && nextOut != null) {
                transitionToCasting(switched, nextSocket, nextInput, nextOut)
            } else {
                casterCornerBadge.text = getString(R.string.room_panel_casting_from, switched.name)
            }
        } else {
            // Decline second caster
            runCatching { pendingSocket?.close() }
            pendingSocket = null
            pendingInput = null
            pendingSocketOut = null
        }
    }

    private fun disconnectActiveCast() {
        streamReaderJob?.cancel()
        streamReaderJob = null
        releaseRoomVideoDecoder(clearParameterSets = true)
        runCatching { activeSocket?.close() }
        runCatching { pendingSocket?.close() }
        activeSocket = null
        activeInput = null
        socketOut = null
        pendingSocket = null
        pendingInput = null
        pendingSocketOut = null
        panelSession.endCast()

        surfaceView.visibility = View.GONE
        casterCornerBadge.visibility = View.GONE
        disconnectButton.visibility = View.GONE
        switchBanner.visibility = View.GONE
        pauseWatermark.visibility = View.GONE
        idleCard.visibility = View.VISIBLE
        advertiseMdns()
    }

    private suspend fun askRoomPairingComparison(comparison: PairingComparison): PairingChoice =
        withContext(Dispatchers.Main) {
            val answer = CompletableDeferred<PairingChoice>()
            roomPairingSheet = PairingSheet(this@RoomPanelActivity, comparison, null) { choice ->
                answer.complete(choice)
            }.also { it.show() }
            answer.await()
        }

    private fun releaseRoomVideoDecoder(clearParameterSets: Boolean) {
        synchronized(codecLock) {
            releaseRoomVideoDecoderLocked(clearParameterSets)
        }
    }

    private fun releaseRoomVideoDecoderLocked(clearParameterSets: Boolean) {
        val current = videoCodec
        videoCodec = null
        if (current != null) {
            runCatching { current.stop() }.onFailure { Log.w(TAG, "room decoder stop failed: ${it.message}") }
            runCatching { current.release() }.onFailure { Log.w(TAG, "room decoder release failed: ${it.message}") }
        }
        if (clearParameterSets) {
            cachedSps = null
            cachedPps = null
            pendingKeyframe = null
            pendingPtsUs = 0L
        }
    }

    private fun decodeRoomVideoFrame(ptsUs: Long, keyframe: Boolean, annexB: ByteArray) {
        if (annexB.isEmpty()) return
        synchronized(codecLock) {
            VideoDecoder.findParameterSet(annexB, 7, false)?.let { cachedSps = it }
            VideoDecoder.findParameterSet(annexB, 8, false)?.let { cachedPps = it }
            if (keyframe) {
                pendingKeyframe = annexB
                pendingPtsUs = ptsUs
            }

            val activeSurface = surface ?: return
            if (videoCodec == null) {
                val sps = cachedSps ?: return
                val pps = cachedPps ?: return
                val startFrame = if (keyframe) annexB else pendingKeyframe ?: return
                val startPts = if (keyframe) ptsUs else pendingPtsUs
                val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, streamWidth, streamHeight).apply {
                    setByteBuffer("csd-0", ByteBuffer.wrap(sps))
                    setByteBuffer("csd-1", ByteBuffer.wrap(pps))
                    setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 * 1024 * 1024)
                    setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                }
                val codec = try {
                    MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC).apply {
                        configure(format, activeSurface, null, 0)
                        start()
                    }
                } catch (error: Exception) {
                    Log.w(TAG, "failed to configure room H.264 decoder: ${error.message}")
                    return
                }
                videoCodec = codec
                Log.i(TAG, "room H.264 decoder configured ${streamWidth}x$streamHeight")
                if (!keyframe) {
                    feedRoomVideoBufferLocked(codec, startPts, keyframe = true, data = startFrame)
                    pendingKeyframe = null
                }
            }

            val codec = videoCodec ?: return
            if (keyframe) {
                pendingKeyframe = null
            }
            feedRoomVideoBufferLocked(codec, ptsUs, keyframe, annexB)
        }
    }

    private fun feedRoomVideoBufferLocked(codec: MediaCodec, ptsUs: Long, keyframe: Boolean, data: ByteArray) {
        try {
            val inIndex = codec.dequeueInputBuffer(10_000L)
            if (inIndex >= 0) {
                val inputBuffer = codec.getInputBuffer(inIndex)
                if (inputBuffer != null && data.size <= inputBuffer.capacity()) {
                    inputBuffer.clear()
                    inputBuffer.put(data)
                    val flags = if (keyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                    codec.queueInputBuffer(inIndex, 0, data.size, ptsUs, flags)
                } else {
                    codec.queueInputBuffer(inIndex, 0, 0, 0L, 0)
                }
            }
            val info = MediaCodec.BufferInfo()
            var outIndex = codec.dequeueOutputBuffer(info, 0L)
            while (outIndex >= 0 || outIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                if (outIndex >= 0) {
                    codec.releaseOutputBuffer(outIndex, true)
                } else {
                    val outFormat = codec.outputFormat
                    Log.i(
                        TAG,
                        "room decoder output ${outFormat.getInteger(MediaFormat.KEY_WIDTH)}x" +
                            outFormat.getInteger(MediaFormat.KEY_HEIGHT),
                    )
                }
                outIndex = codec.dequeueOutputBuffer(info, 0L)
            }
        } catch (error: Exception) {
            Log.w(TAG, "room video decode error: ${error.message}")
            releaseRoomVideoDecoderLocked(clearParameterSets = false)
        }
    }

    // --- mDNS & UDP Broadcast Discovery (Phase 2 D3 / D6) ---

    private fun advertiseMdns(roomName: String = panelSession.roomName()) {
        stopMdns()
        val manager = getSystemService(NsdManager::class.java) ?: return
        val isBusy = activeSocket != null
        val info = NsdServiceInfo().apply {
            serviceName = roomName
            serviceType = "_oyna._tcp"
            port = DEFAULT_ROOM_PORT
            setAttribute("name", roomName)
            setAttribute("role", "room")
            setAttribute("state", if (isBusy) "busy" else "ready")
            setAttribute("port", DEFAULT_ROOM_PORT.toString())
            setAttribute("ver", "1")
            setAttribute("path", "oynastream")
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(regInfo: NsdServiceInfo) {
                Log.i(TAG, "mDNS room advertised \"${regInfo.serviceName}\" on _oyna._tcp")
            }
            override fun onRegistrationFailed(regInfo: NsdServiceInfo, errorCode: Int) {
                Log.w(TAG, "mDNS room advertising failed: $errorCode")
            }
            override fun onServiceUnregistered(regInfo: NsdServiceInfo) = Unit
            override fun onUnregistrationFailed(regInfo: NsdServiceInfo, errorCode: Int) = Unit
        }
        nsdManager = manager
        nsdListener = listener
        try {
            manager.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (e: Exception) {
            Log.w(TAG, "registerService error: ${e.message}")
        }
    }

    private fun stopMdns() {
        val manager = nsdManager ?: return
        val listener = nsdListener ?: return
        nsdListener = null
        try {
            manager.unregisterService(listener)
        } catch (e: Exception) {
            Log.d(TAG, "unregisterService error: ${e.message}")
        }
    }

    private fun startBroadcastResponder() {
        broadcastJob?.cancel()
        runCatching { broadcastSocket?.close() }
        broadcastJob = scope.launch(Dispatchers.IO) {
            try {
                val socket = DatagramSocket(null).apply {
                    reuseAddress = true
                    bind(InetSocketAddress(DISCOVERY_PORT))
                }
                broadcastSocket = socket
                Log.i(TAG, "Room panel UDP broadcast responder listening on port $DISCOVERY_PORT")
                val buf = ByteArray(512)
                val probeMagic = "OYNA_PROBE_V1".toByteArray(Charsets.US_ASCII)

                while (isActive && !socket.isClosed) {
                    val packet = DatagramPacket(buf, buf.size)
                    try {
                        socket.receive(packet)
                    } catch (e: Exception) {
                        if (!isActive || socket.isClosed) break
                        continue
                    }
                    if (packet.length == probeMagic.size &&
                        buf.copyOfRange(0, probeMagic.size).contentEquals(probeMagic)
                    ) {
                        val state = if (activeSocket != null) "busy" else "ready"
                        val json = """{"role":"room","state":"$state","port":$DEFAULT_ROOM_PORT,"ver":"1"}"""
                        val respBytes = "OYNA_RESP_V1:$json".toByteArray(Charsets.UTF_8)
                        val reply = DatagramPacket(respBytes, respBytes.size, packet.address, packet.port)
                        try {
                            socket.send(reply)
                        } catch (e: Exception) {
                            Log.d(TAG, "Failed to send probe response: ${e.message}")
                        }
                    }
                }
            } catch (e: Exception) {
                if (isActive) {
                    Log.w(TAG, "Broadcast responder socket error on port $DISCOVERY_PORT: ${e.message}")
                }
            }
        }
    }

    // --- Stream Reader Loop & OYN1 Framing (Phase 2 D5) ---

    private fun startStreamReader(socket: Socket, input: InputStream, out: OutputStream) {
        streamReaderJob?.cancel()
        streamReaderJob = scope.launch(Dispatchers.IO) {
            val headerBuf = ByteArray(16)
            try {
                while (isActive && !socket.isClosed) {
                    readFully(input, headerBuf, 16)
                    if (headerBuf[0] != 'O'.code.toByte() ||
                        headerBuf[1] != 'Y'.code.toByte() ||
                        headerBuf[2] != 'N'.code.toByte() ||
                        headerBuf[3] != '1'.code.toByte()
                    ) {
                        Log.w(TAG, "Invalid OYN1 magic received from host: ${headerBuf[0].toInt() and 0xff}")
                        break
                    }
                    val kind = headerBuf[4].toInt() and 0xff
                    val payloadLen = ((headerBuf[12].toInt() and 0xff) shl 24) or
                        ((headerBuf[13].toInt() and 0xff) shl 16) or
                        ((headerBuf[14].toInt() and 0xff) shl 8) or
                        (headerBuf[15].toInt() and 0xff)
                    if (payloadLen < 0 || payloadLen > 16 * 1024 * 1024) {
                        Log.w(TAG, "Payload len out of bounds: $payloadLen")
                        break
                    }
                    val payload = ByteArray(payloadLen)
                    if (payloadLen > 0) {
                        readFully(input, payload, payloadLen)
                    }

                    when (kind) {
                        2 -> { // TYPE_ACK
                            if (payload.size >= 9 && (payload[0].toInt() and 0xff) == 0) {
                                val width = ((payload[2].toInt() and 0xff) shl 8) or (payload[3].toInt() and 0xff)
                                val height = ((payload[4].toInt() and 0xff) shl 8) or (payload[5].toInt() and 0xff)
                                if (width > 0 && height > 0) {
                                    streamWidth = width
                                    streamHeight = height
                                }
                            }
                            Log.i(TAG, "Received OYN1 HelloAck from host (${streamWidth}x$streamHeight)")
                        }
                        3 -> { // TYPE_VIDEO
                            if (payload.size > 12) {
                                val ptsUs = ByteBuffer.wrap(payload, 0, 8).order(ByteOrder.BIG_ENDIAN).long
                                val keyframe = (payload[8].toInt() and 1) != 0
                                val annexB = payload.copyOfRange(12, payload.size)
                                decodeRoomVideoFrame(ptsUs, keyframe, annexB)
                            }
                        }
                        6 -> { // TYPE_CONTROL
                            if (payload.size >= 5) {
                                val cmd = payload[0].toInt() and 0xff
                                val value = ((payload[1].toInt() and 0xff) shl 24) or
                                    ((payload[2].toInt() and 0xff) shl 16) or
                                    ((payload[3].toInt() and 0xff) shl 8) or
                                    (payload[4].toInt() and 0xff)
                                if (cmd == 24) { // CONTROL_PAUSE
                                    val paused = value != 0
                                    isPaused = paused
                                    withContext(Dispatchers.Main) {
                                        pauseWatermark.visibility = if (isPaused) View.VISIBLE else View.GONE
                                    }
                                    Log.i(TAG, "Stream pause state changed: paused=$paused")
                                }
                            }
                        }
                        7 -> { // TYPE_PING -> respond with TYPE_PONG (8)
                            val pong = oyn1Packet(8, payload)
                            out.write(pong)
                            out.flush()
                        }
                    }
                }
            } catch (e: Exception) {
                if (isActive && !socket.isClosed) {
                    Log.i(TAG, "Stream reader ended: ${e.message}")
                }
            } finally {
                withContext(Dispatchers.Main) {
                    if (activeSocket === socket) {
                        disconnectActiveCast()
                    }
                }
            }
        }
    }

    private fun readFully(input: InputStream, buffer: ByteArray, length: Int) {
        var offset = 0
        while (offset < length) {
            val count = input.read(buffer, offset, length - offset)
            if (count < 0) throw java.io.EOFException("Premature EOF reading stream")
            offset += count
        }
    }

    private fun oyn1Packet(kind: Byte, payload: ByteArray): ByteArray {
        val packet = ByteArray(16 + payload.size)
        packet[0] = 'O'.code.toByte()
        packet[1] = 'Y'.code.toByte()
        packet[2] = 'N'.code.toByte()
        packet[3] = '1'.code.toByte()
        packet[4] = kind
        packet[5] = 0 // flags
        packet[6] = 0 // reserved
        packet[7] = 0
        packet[8] = 0 // seq
        packet[9] = 0
        packet[10] = 0
        packet[11] = 0
        val len = payload.size
        packet[12] = (len shr 24).toByte()
        packet[13] = (len shr 16).toByte()
        packet[14] = (len shr 8).toByte()
        packet[15] = (len and 0xff).toByte()
        System.arraycopy(payload, 0, packet, 16, len)
        return packet
    }

    // --- Multi-Touch and Stylus Pen Input Forwarding (D5) ---

    private fun handleTouchInput(event: MotionEvent): Boolean {
        if (socketOut == null) return false
        val action = event.actionMasked
        val pointerIndex = event.actionIndex
        val pointerId = event.getPointerId(pointerIndex)

        val xNorm = (event.getX(pointerIndex) / surfaceView.width).coerceIn(0f, 1f)
        val yNorm = (event.getY(pointerIndex) / surfaceView.height).coerceIn(0f, 1f)
        val pressure = event.getPressure(pointerIndex).coerceIn(0f, 1f)
        val toolType = event.getToolType(pointerIndex)
        val isStylus = toolType == MotionEvent.TOOL_TYPE_STYLUS || toolType == MotionEvent.TOOL_TYPE_ERASER

        val xInt = (xNorm * 65535).toInt()
        val yInt = (yNorm * 65535).toInt()
        val pressInt = (pressure * 1024).toInt().coerceIn(0, 65535)

        // Dispatch capability-gated TOUCH_BACK message to laptop
        scope.launch(Dispatchers.IO) {
            try {
                val out = socketOut ?: return@launch
                if (isStylus) {
                    val penAction: Byte = when (action) {
                        MotionEvent.ACTION_DOWN -> 0
                        MotionEvent.ACTION_MOVE -> 1
                        MotionEvent.ACTION_UP -> 2
                        MotionEvent.ACTION_HOVER_MOVE -> 3
                        else -> 1
                    }
                    var buttons: Byte = 0
                    if ((event.buttonState and MotionEvent.BUTTON_SECONDARY) != 0) buttons = (buttons.toInt() or 0x01).toByte()
                    if (toolType == MotionEvent.TOOL_TYPE_ERASER) buttons = (buttons.toInt() or 0x02).toByte()

                    // TYPE_PEN (35), 12-byte payload, 16-byte OYN1 header
                    val payload = ByteArray(12)
                    payload[0] = (xInt shr 8).toByte()
                    payload[1] = (xInt and 0xff).toByte()
                    payload[2] = (yInt shr 8).toByte()
                    payload[3] = (yInt and 0xff).toByte()
                    payload[4] = (pressInt shr 8).toByte()
                    payload[5] = (pressInt and 0xff).toByte()
                    payload[6] = 0 // tilt_x
                    payload[7] = 0 // tilt_y
                    payload[8] = buttons
                    payload[9] = penAction
                    payload[10] = 0 // reserved
                    payload[11] = 0
                    out.write(oyn1Packet(35, payload))
                    out.flush()
                } else {
                    val touchAction: Byte = when (action) {
                        MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> 0
                        MotionEvent.ACTION_MOVE -> 1
                        MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> 2
                        MotionEvent.ACTION_CANCEL -> 3
                        else -> 1
                    }
                    // TYPE_TOUCH (34), 16-byte payload, 16-byte OYN1 header
                    val payload = ByteArray(16)
                    // touch_id (u32)
                    payload[0] = (pointerId shr 24).toByte()
                    payload[1] = (pointerId shr 16).toByte()
                    payload[2] = (pointerId shr 8).toByte()
                    payload[3] = (pointerId and 0xff).toByte()
                    // x, y (u16)
                    payload[4] = (xInt shr 8).toByte()
                    payload[5] = (xInt and 0xff).toByte()
                    payload[6] = (yInt shr 8).toByte()
                    payload[7] = (yInt and 0xff).toByte()
                    payload[8] = touchAction
                    payload[9] = 0 // reserved
                    // pressure (u16)
                    payload[10] = (pressInt shr 8).toByte()
                    payload[11] = (pressInt and 0xff).toByte()
                    // major_axis, minor_axis (u16)
                    payload[12] = 0
                    payload[13] = 10
                    payload[14] = 0
                    payload[15] = 10
                    out.write(oyn1Packet(34, payload))
                    out.flush()
                }
            } catch (e: Exception) {
                Log.d(TAG, "Touch dispatch err: ${e.message}")
            }
        }
        return true
    }

    // --- SurfaceHolder.Callback ---

    override fun surfaceCreated(holder: SurfaceHolder) {
        surface = holder.surface
        val pending = synchronized(codecLock) {
            if (videoCodec == null && cachedSps != null && cachedPps != null) {
                pendingKeyframe?.let { it to pendingPtsUs }
            } else {
                null
            }
        }
        if (pending != null) {
            scope.launch(Dispatchers.IO) {
                decodeRoomVideoFrame(pending.second, keyframe = true, annexB = pending.first)
            }
        }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        surface = holder.surface
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        surface = null
        releaseRoomVideoDecoder(clearParameterSets = false)
    }

    override fun onDestroy() {
        super.onDestroy()
        roomPairingSheet?.finish(false, once = false)
        roomPairingSheet = null
        listenJob?.cancel()
        broadcastJob?.cancel()
        runCatching { broadcastSocket?.close() }
        broadcastSocket = null
        stopMdns()
        disconnectActiveCast()
    }

    companion object {
        private const val TAG = "RoomPanel"
        private const val DEFAULT_ROOM_PORT = 5901
        private const val DISCOVERY_PORT = 5902
        private const val PREFS_ROOM = "oyna_room_panel"
        private const val KEY_ROOM_NAME = "room_name"
        private const val KEY_REQUIRE_PIN = "require_pin_pairing"
    }
}
