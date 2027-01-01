package oyna.abugeek.mobile

import android.content.Context
import android.hardware.input.InputManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import uniffi.oyna_viewer_ffi.PadKindFfi
import uniffi.oyna_viewer_ffi.PadSessionHandle
import uniffi.oyna_viewer_ffi.RawPadReport
import uniffi.oyna_viewer_ffi.RumbleLevel

/**
 * The protocol's button bits, in the pad's own layout.
 *
 * These are the wire's bits, not Android's: this file reads `KeyEvent` and
 * `MotionEvent` and fills these in, and the shared mapper turns them into what
 * the host injects. Keeping the raw values here means a report crosses the FFI
 * without a translation table in between.
 */
object PadButtons {
    const val DPAD_UP = 0x0001
    const val DPAD_DOWN = 0x0002
    const val DPAD_LEFT = 0x0004
    const val DPAD_RIGHT = 0x0008
    const val START = 0x0010
    const val BACK = 0x0020
    const val LEFT_THUMB = 0x0040
    const val RIGHT_THUMB = 0x0080
    const val LEFT_SHOULDER = 0x0100
    const val RIGHT_SHOULDER = 0x0200
    const val A = 0x1000
    const val B = 0x2000
    const val X = 0x4000
    const val Y = 0x8000
    const val GUIDE = 1 shl 16
    const val SHARE = 1 shl 17

    /**
     * The face-button bits for a pad whose bottom, right, left and top buttons
     * are pressed, in the pad's own layout.
     *
     * Android labels the face buttons by *position*, the way Apple does:
     * `KEYCODE_BUTTON_A` is always the bottom button, whichever pad it is. The
     * protocol wants the pad's own labels, because the mapper swaps a Switch
     * pad's A and B back to Xbox positions. A Switch pad's bottom button is B,
     * so it is reported as B and the mapper turns it into A; doing the swap
     * here instead would be a second place the rule lives, and the one that
     * would drift.
     */
    fun faceButtons(
        bottom: Boolean,
        right: Boolean,
        left: Boolean,
        top: Boolean,
        kind: PadKindFfi,
    ): Int {
        val bottomBit: Int
        val rightBit: Int
        val leftBit: Int
        val topBit: Int
        when (kind) {
            PadKindFfi.SWITCH -> {
                bottomBit = B
                rightBit = A
                leftBit = Y
                topBit = X
            }
            else -> {
                bottomBit = A
                rightBit = B
                leftBit = X
                topBit = Y
            }
        }
        var buttons = 0
        if (bottom) buttons = buttons or bottomBit
        if (right) buttons = buttons or rightBit
        if (left) buttons = buttons or leftBit
        if (top) buttons = buttons or topBit
        return buttons
    }
}

/**
 * One reading from a physical pad, in the units the shared mapper expects.
 *
 * Sticks are `-1...1` with Y up, triggers `0...1`, and the buttons are in the
 * pad's own layout — the mapper applies the Nintendo A/B swap, so this must
 * not.
 */
data class GamepadReading(
    val buttons: Int = 0,
    val leftTrigger: Float = 0f,
    val rightTrigger: Float = 0f,
    val leftStickX: Float = 0f,
    val leftStickY: Float = 0f,
    val rightStickX: Float = 0f,
    val rightStickY: Float = 0f,
)

/**
 * Hands out the viewer-local pad indices the wire carries.
 *
 * The index is this viewer's own, 0-7; the host maps it to a player slot. A pad
 * that goes away frees its index, so a person who unplugs one controller and
 * plugs in another does not run out after eight.
 */
class PadIndexAllocator {
    private val used = mutableSetOf<Int>()

    /** The lowest free index, or `null` when all eight are taken. */
    fun allocate(): Int? {
        for (index in 0 until LIMIT) {
            if (used.add(index)) return index
        }
        return null
    }

    /** Frees an index. Returns whether it was in use. */
    fun release(index: Int): Boolean = used.remove(index)

    /** How many indices are in use. */
    val count: Int get() = used.size

    companion object {
        /** The most pads one viewer may attach. */
        const val LIMIT = 8
    }
}

internal fun gamepadPointerActive(x: Float, y: Float): Boolean =
    kotlin.math.abs(x) > 0.18f || kotlin.math.abs(y) > 0.18f

internal fun gamepadScrollActive(scroll: Float): Boolean = kotlin.math.abs(scroll) > 0.25f

/**
 * The physical pads connected to this device, wired to the shared mapping.
 *
 * This is the only part of controller input that is Android-specific: it reads
 * `InputDevice`, fills a [GamepadReading], and hands the report to the Rust
 * [PadSessionHandle], which decides when a snapshot goes out and what the wire
 * bytes are. Nothing here reimplements the deadzone, the Nintendo swap or the
 * keep-alive.
 *
 * Main-thread bound: `InputDevice` events arrive on the main thread and the
 * vibrator is cheap enough to drive from there.
 */
class ControllerInput(
    /** Called with each complete OYN1 frame to write to the session. */
    private val send: (ByteArray) -> Unit,
    /**
     * Called when the first pad attaches, which is the `ControllerConnected`
     * game-mode source (plan 02 M4). A second pad changes nothing, so the mode
     * does not flap.
     */
    private val onFirstPad: (() -> Unit)? = null,
    /**
     * Called when a physical pad attaches or detaches.
     *
     * The on-screen gamepad hides while a real one is in hand and comes back
     * when it goes, which is the plan's rule; this is what tells it.
     */
    private val onPadsChanged: (() -> Unit)? = null,
) {
    private val session = PadSessionHandle()
    private val allocator = PadIndexAllocator()
    private val handler = Handler(Looper.getMainLooper())

    /** Device id to viewer-local pad index. */
    private val pads = mutableMapOf<Int, Int>()
    private val devices = mutableMapOf<Int, InputDevice>()
    private val kinds = mutableMapOf<Int, PadKindFfi>()
    private val readings = mutableMapOf<Int, GamepadReading>()
    private val vibrators = mutableMapOf<Int, Vibrator>()

    private var inputManager: InputManager? = null
    private var started = false

    /** The phone's own vibrator, for the on-screen gamepad's rumble. */
    private var deviceVibrator: Vibrator? = null

    /** The on-screen gamepad's viewer-local index, when it is attached. */
    private var touchPad: Int? = null

    private val listener = object : InputManager.InputDeviceListener {
        override fun onInputDeviceAdded(deviceId: Int) {
            inputManager?.getInputDevice(deviceId)?.let { attach(it) }
        }

        override fun onInputDeviceRemoved(deviceId: Int) {
            detach(deviceId)
        }

        override fun onInputDeviceChanged(deviceId: Int) {
            // A pad that changes layout mid-session is re-read rather than
            // re-attached: the host already knows the index.
            inputManager?.getInputDevice(deviceId)?.let { device ->
                if (pads.containsKey(deviceId)) {
                    kinds[deviceId] = kindOf(device)
                }
            }
        }
    }

    // The input listener stays registered for hot-plug. Calling due() and
    // expireRumble() through UniFFI every 10 ms is expensive even for zero pads.
    private val pump = object : Runnable {
        override fun run() {
            if (!started || allocator.count == 0) return
            flush()
            schedulePump()
        }
    }

    private fun schedulePump() {
        if (started && allocator.count > 0 && !handler.hasCallbacks(pump)) {
            handler.postDelayed(pump, PUMP_INTERVAL_MS)
        }
    }

    /** How many pads are attached. */
    val attachedCount: Int get() = session.count().toInt()

    /** How many physical pads are attached, which is what hides the overlay. */
    val physicalCount: Int get() = pads.size

    // MARK: The on-screen gamepad

    /**
     * Attaches the on-screen gamepad as a pad of kind `touch`.
     *
     * It is a pad like any other: the same mapper, the same scheduler, the same
     * wire frames. Returns its viewer-local index, or `null` when all eight are
     * taken or the host refused the name.
     */
    fun attachTouchPad(name: String = "On-screen gamepad"): Int? {
        touchPad?.let { return it }
        val pad = allocator.allocate() ?: return null
        val frame = session.attach(pad.toUByte(), PadKindFfi.TOUCH, name)
        if (frame == null) {
            allocator.release(pad)
            return null
        }
        touchPad = pad
        schedulePump()
        send(frame)
        Log.i(TAG, "attached the on-screen gamepad as pad $pad")
        if (session.count().toInt() == 1) {
            onFirstPad?.invoke()
        }
        return pad
    }

    /** Forgets the on-screen gamepad. */
    fun detachTouchPad() {
        val pad = touchPad ?: return
        touchPad = null
        allocator.release(pad)
        session.detach(pad.toUByte())?.let(send)
        Log.i(TAG, "detached the on-screen gamepad")
    }

    /**
     * Applies one reading from the on-screen gamepad.
     *
     * The overlay computes the reading from its pointers; this only hands it to
     * the shared mapping, so the deadzone and the wire format are the same as a
     * physical pad's.
     */
    fun updateTouchPad(reading: GamepadReading) {
        val pad = touchPad ?: return
        session.update(
            RawPadReport(
                pad = pad.toUByte(),
                kind = PadKindFfi.TOUCH,
                buttons = reading.buttons.toUInt(),
                leftTrigger = reading.leftTrigger,
                rightTrigger = reading.rightTrigger,
                leftStickX = reading.leftStickX,
                leftStickY = reading.leftStickY,
                rightStickX = reading.rightStickX,
                rightStickY = reading.rightStickY,
            ),
        )
        flush()
    }

    /** Starts watching for controllers, and attaches the ones already there. */
    fun start(context: Context) {
        if (started) return
        started = true
        val manager = context.getSystemService(Context.INPUT_SERVICE) as? InputManager
        inputManager = manager
        deviceVibrator = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (context.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)
                ?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        }?.takeIf { it.hasVibrator() }
        manager?.registerInputDeviceListener(listener, handler)
        manager?.inputDeviceIds?.forEach { id ->
            manager.getInputDevice(id)?.let { attach(it) }
        }
        schedulePump()
    }

    /** Stops watching, detaches every pad and stops the motors. */
    fun stop() {
        if (!started) return
        started = false
        handler.removeCallbacks(pump)
        inputManager?.unregisterInputDeviceListener(listener)
        inputManager = null
        deviceVibrator?.cancel()
        deviceVibrator = null
        for ((deviceId, pad) in pads.toList()) {
            allocator.release(pad)
            session.detach(pad.toUByte())?.let(send)
            vibrators.remove(deviceId)?.cancel()
        }
        detachTouchPad()
        pads.clear()
        devices.clear()
        kinds.clear()
        readings.clear()
        vibrators.clear()
    }

    /**
     * Applies one rumble command from the host.
     *
     * The ttl is the host's promise to repeat; a command that never arrives
     * again stops the motors when it passes, so a dropout does not leave a pad
     * buzzing.
     */
    fun applyRumble(pad: Int, low: Int, high: Int, ttlMs: Int) {
        val level = session.rumble(
            pad = pad.toUByte(),
            low = low.coerceIn(0, 0xFFFF).toUShort(),
            high = high.coerceIn(0, 0xFFFF).toUShort(),
            ttlMs = ttlMs.coerceIn(0, 0xFFFF).toUShort(),
            nowMs = nowMs(),
        ) ?: return
        drive(level)
    }

    /**
     * Shows the host's player slot on the controller's own LEDs.
     *
     * Android exposes no player-LED API, so this only records the assignment:
     * the pad keeps whatever light its firmware chose. The refusal case is
     * still worth logging, because it is the only signal a person gets that the
     * fifth controller did not get in.
     */
    fun applyAssign(pad: Int, slot: Int, reason: Int) {
        if (slot == SLOT_REFUSED) {
            Log.i(TAG, "pad $pad refused a player slot (reason $reason)")
        } else {
            Log.i(TAG, "pad $pad is player slot $slot")
        }
    }

    // MARK: Events

    /**
     * Reads one motion event. Returns whether it was a pad event.
     *
     * Sticks and triggers arrive here; buttons arrive through [onKeyEvent]. The
     * reading is accumulated per device so a stick move does not clear a held
     * button.
     */
    fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (!isPad(event.device)) return false
        if (event.actionMasked != MotionEvent.ACTION_MOVE) return false
        val deviceId = event.deviceId
        val pad = pads[deviceId] ?: return false
        val kind = kinds[deviceId] ?: PadKindFfi.GENERIC
        val current = readings[deviceId] ?: GamepadReading()

        // Android's Y axes point down; the mapper wants Y up.
        val leftX = deadzone(event.getAxisValue(MotionEvent.AXIS_X))
        val leftY = -deadzone(event.getAxisValue(MotionEvent.AXIS_Y))
        val rightX = deadzone(event.getAxisValue(MotionEvent.AXIS_Z))
        val rightY = -deadzone(event.getAxisValue(MotionEvent.AXIS_RZ))

        var buttons = current.buttons
        val hatX = event.getAxisValue(MotionEvent.AXIS_HAT_X)
        val hatY = event.getAxisValue(MotionEvent.AXIS_HAT_Y)
        buttons = buttons and DPAD_MASK.inv()
        if (hatY <= -0.5f) buttons = buttons or PadButtons.DPAD_UP
        if (hatY >= 0.5f) buttons = buttons or PadButtons.DPAD_DOWN
        if (hatX <= -0.5f) buttons = buttons or PadButtons.DPAD_LEFT
        if (hatX >= 0.5f) buttons = buttons or PadButtons.DPAD_RIGHT

        readings[deviceId] = current.copy(
            buttons = buttons,
            leftTrigger = trigger(event, MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_BRAKE),
            rightTrigger = trigger(event, MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_GAS),
            leftStickX = leftX,
            leftStickY = leftY,
            rightStickX = rightX,
            rightStickY = rightY,
        )
        report(deviceId, pad, kind)
        return true
    }

    /**
     * Reads one key event. Returns whether it was a pad button.
     *
     * A key that is not a pad button is left alone so the activity's own
     * shortcuts still work.
     */
    fun onKeyEvent(event: KeyEvent, down: Boolean): Boolean {
        if (!isPad(event.device)) return false
        val deviceId = event.deviceId
        val pad = pads[deviceId] ?: return false
        val kind = kinds[deviceId] ?: PadKindFfi.GENERIC
        val current = readings[deviceId] ?: GamepadReading()

        val bit = buttonBit(event.keyCode, kind)
        if (bit == 0) return false
        if (down && event.repeatCount > 0) return true

        val buttons = if (down) current.buttons or bit else current.buttons and bit.inv()
        readings[deviceId] = current.copy(buttons = buttons)
        report(deviceId, pad, kind)
        return true
    }

    // MARK: Attach and detach

    private fun attach(device: InputDevice) {
        if (!isPad(device)) return
        val deviceId = device.id
        if (pads.containsKey(deviceId)) return
        val pad = allocator.allocate() ?: return
        val kind = kindOf(device)
        val name = device.name ?: "controller"
        val frame = session.attach(pad.toUByte(), kind, name)
        if (frame == null) {
            allocator.release(pad)
            return
        }
        pads[deviceId] = pad
        schedulePump()
        devices[deviceId] = device
        kinds[deviceId] = kind
        readings[deviceId] = GamepadReading()
        vibratorFor(device)?.let { vibrators[deviceId] = it }
        send(frame)
        Log.i(TAG, "attached pad $pad (${device.name}) as $kind")
        if (session.count().toInt() == 1) {
            onFirstPad?.invoke()
        }
        onPadsChanged?.invoke()
    }

    private fun detach(deviceId: Int) {
        val pad = pads.remove(deviceId) ?: return
        devices.remove(deviceId)
        kinds.remove(deviceId)
        readings.remove(deviceId)
        vibrators.remove(deviceId)?.cancel()
        allocator.release(pad)
        session.detach(pad.toUByte())?.let(send)
        Log.i(TAG, "detached pad $pad")
        onPadsChanged?.invoke()
    }

    // MARK: Reports and the pump

    private fun report(deviceId: Int, pad: Int, kind: PadKindFfi) {
        val reading = readings[deviceId] ?: return
        session.update(
            RawPadReport(
                pad = pad.toUByte(),
                kind = kind,
                buttons = reading.buttons.toUInt(),
                leftTrigger = reading.leftTrigger,
                rightTrigger = reading.rightTrigger,
                leftStickX = reading.leftStickX,
                leftStickY = reading.leftStickY,
                rightStickX = reading.rightStickX,
                rightStickY = reading.rightStickY,
            ),
        )
        // A change is due after the coalesce window, so the pump is what
        // actually sends it; asking here only shortens the wait when the pump
        // is between ticks.
        flush()
    }

    /** Sends whatever the scheduler says is due. */
    private fun flush() {
        val now = nowMs()
        for (frame in session.due(now)) {
            send(frame)
        }
        for (level in session.expireRumble(now)) {
            drive(level)
        }
    }

    private fun drive(level: RumbleLevel) {
        // The on-screen gamepad has no device, so its rumble goes to the phone's
        // own vibrator: a person playing with touch only still feels the hit.
        val vibrator = if (level.pad.toInt() == touchPad) {
            deviceVibrator
        } else {
            val deviceId = pads.entries.firstOrNull { it.value == level.pad.toInt() }?.key
            deviceId?.let { vibrators[it] }
        } ?: return
        // Android exposes one motor per pad, so the two the host sends are
        // folded into one: the larger of them is what a person feels.
        val amplitude = maxOf(level.low.toInt(), level.high.toInt())
        if (amplitude == 0) {
            vibrator.cancel()
            return
        }
        val scaled = (amplitude * 255 / 0xFFFF).coerceIn(1, 255)
        vibrator.vibrate(
            VibrationEffect.createOneShot(RUMBLE_SLICE_MS, scaled),
        )
    }

    // MARK: Reading the platform

    private fun isPad(device: InputDevice?): Boolean {
        if (device == null) return false
        val sources = device.sources
        return sources and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD ||
            sources and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK
    }

    /**
     * What the person is holding, from the device's own name.
     *
     * Android does not report a layout, so the name is the only signal. A pad
     * that is not recognised is `GENERIC`, which the mapper treats as Xbox
     * positions — the same guess every other platform makes.
     */
    private fun kindOf(device: InputDevice): PadKindFfi {
        val name = (device.name ?: "").lowercase()
        return when {
            name.contains("switch") || name.contains("joy-con") || name.contains("joycon") ||
                name.contains("nintendo") || name.contains("pro controller") -> PadKindFfi.SWITCH
            name.contains("dualsense") || name.contains("dualshock") ||
                name.contains("playstation") || name.contains("wireless controller") ||
                name.contains("ps5") || name.contains("ps4") -> PadKindFfi.PLAY_STATION
            name.contains("xbox") || name.contains("xinput") -> PadKindFfi.XBOX
            else -> PadKindFfi.GENERIC
        }
    }

    private fun vibratorFor(device: InputDevice): Vibrator? {
        val vibrator = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            device.vibratorManager.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            device.vibrator
        }
        return if (vibrator?.hasVibrator() == true) vibrator else null
    }

    /**
     * A trigger axis as `0...1`.
     *
     * Modern pads report `AXIS_LTRIGGER`/`AXIS_RTRIGGER` as `0...1`; older ones
     * put the triggers on `AXIS_Z`/`AXIS_RZ` as `-1...1`, so the fallback is
     * rescaled rather than clamped.
     */
    private fun trigger(event: MotionEvent, axis: Int, fallback: Int): Float {
        val ranges = event.device?.motionRanges
        val hasAxis = ranges?.any { it.axis == axis } == true
        if (hasAxis) {
            return event.getAxisValue(axis).coerceIn(0f, 1f)
        }
        val raw = event.getAxisValue(fallback)
        return ((raw + 1f) / 2f).coerceIn(0f, 1f)
    }

    private fun deadzone(value: Float): Float =
        if (kotlin.math.abs(value) < STICK_DEADZONE) 0f else value.coerceIn(-1f, 1f)

    private fun buttonBit(keyCode: Int, kind: PadKindFfi): Int = when (keyCode) {
        KeyEvent.KEYCODE_BUTTON_A -> PadButtons.faceButtons(true, false, false, false, kind)
        KeyEvent.KEYCODE_BUTTON_B -> PadButtons.faceButtons(false, true, false, false, kind)
        KeyEvent.KEYCODE_BUTTON_X -> PadButtons.faceButtons(false, false, true, false, kind)
        KeyEvent.KEYCODE_BUTTON_Y -> PadButtons.faceButtons(false, false, false, true, kind)
        KeyEvent.KEYCODE_BUTTON_L1 -> PadButtons.LEFT_SHOULDER
        KeyEvent.KEYCODE_BUTTON_R1 -> PadButtons.RIGHT_SHOULDER
        KeyEvent.KEYCODE_BUTTON_THUMBL -> PadButtons.LEFT_THUMB
        KeyEvent.KEYCODE_BUTTON_THUMBR -> PadButtons.RIGHT_THUMB
        KeyEvent.KEYCODE_BUTTON_START -> PadButtons.START
        KeyEvent.KEYCODE_BUTTON_SELECT -> PadButtons.BACK
        KeyEvent.KEYCODE_BUTTON_MODE -> PadButtons.GUIDE
        KeyEvent.KEYCODE_DPAD_UP -> PadButtons.DPAD_UP
        KeyEvent.KEYCODE_DPAD_DOWN -> PadButtons.DPAD_DOWN
        KeyEvent.KEYCODE_DPAD_LEFT -> PadButtons.DPAD_LEFT
        KeyEvent.KEYCODE_DPAD_RIGHT -> PadButtons.DPAD_RIGHT
        else -> 0
    }

    private fun nowMs(): ULong = SystemClock.uptimeMillis().toULong()

    companion object {
        private const val TAG = "OynaPads"

        /** Ticks faster than the 50 ms keep-alive so a change is not held back. */
        private const val PUMP_INTERVAL_MS = 10L

        /** How long one rumble slice runs before the next command refreshes it. */
        private const val RUMBLE_SLICE_MS = 60L

        /** All four slots are in use (OYN1 type 40). */
        private const val SLOT_REFUSED = 255

        private const val DPAD_MASK =
            PadButtons.DPAD_UP or PadButtons.DPAD_DOWN or
                PadButtons.DPAD_LEFT or PadButtons.DPAD_RIGHT

        /**
         * The mapper applies its own deadzone; this only drops the noise a
         * drifting stick reports at rest so a still pad does not look like it
         * changed.
         */
        private const val STICK_DEADZONE = 0.08f
    }
}
