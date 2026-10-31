package oyna.abugeek.mobile

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import android.provider.Settings
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.Toast
import com.google.android.material.button.MaterialButton as Button
import com.google.android.material.checkbox.MaterialCheckBox as CheckBox
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import java.net.Inet4Address
import java.net.NetworkInterface
import java.security.MessageDigest
import java.security.SecureRandom
import kotlin.math.roundToInt

/**
 * Share this phone's screen. Asks for the system's screen-capture consent, then
 * hands the grant to [ScreenHostService]. Settings apply to the next connection.
 */
class HostActivity : Activity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    private lateinit var requirePairing: CheckBox
    private lateinit var pairingGroup: LinearLayout
    private lateinit var rotateCode: Button
    private lateinit var shareAction: Button
    private val uiHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private val statusPoll = object : Runnable {
        override fun run() {
            val sharing = ScreenHostService.isSharing
            shareAction.text = getString(if (sharing) R.string.console_stop else R.string.console_start)
            pairingGroup.visibility = if (sharing) android.view.View.VISIBLE else android.view.View.GONE
            rotateCode.isEnabled = !sharing
            requirePairing.isEnabled = !sharing
            uiHandler.postDelayed(this, 1000)
        }
    }
    private lateinit var status: TextView
    private lateinit var codeView: TextView
    private lateinit var accessibilityView: TextView
    private val preferences by lazy { getSharedPreferences(PREFS, Context.MODE_PRIVATE) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        DeviceCore.skipUnlockForRig =
            (applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0 &&
                intent.getBooleanExtra("skipUnlock", false)
        fun label(text: String, size: Float = 14f, color: Int = ConsoleStyle.muted(this)) = TextView(this).apply {
            this.text = text
            ConsoleStyle.type(this, size >= 20f)
            setTextColor(color)
            setPadding(0, 8.dp, 0, 8.dp)
        }
        fun option(text: String, key: String, default: Boolean) = CheckBox(this).apply {
            this.text = text
            setTextColor(ConsoleStyle.text(context))
            isChecked = preferences.getBoolean(key, default)
            setOnCheckedChangeListener { control, checked ->
                if (key == KEY_REQUIRE_PAIRING && ScreenHostService.isSharing) {
                    control.isChecked = preferences.getBoolean(key, true)
                    return@setOnCheckedChangeListener
                }
                preferences.edit().putBoolean(key, checked).apply()
                if (key == KEY_REQUIRE_PAIRING) refreshCode()
            }
        }
        fun button(text: String, onClick: () -> Unit) = Button(this).apply {
            this.text = text
            ConsoleStyle.button(this)
            setOnClickListener { onClick() }
        }

        status = label(getString(R.string.console_share_intro))
        codeView = label("", 12f, ConsoleStyle.accent(this)).apply { setTextIsSelectable(true) }
        accessibilityView = label("")

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.START
            setPadding(24.dp, 40.dp, 24.dp, 24.dp)
            addView(label(getString(R.string.console_share_title), 28f, ConsoleStyle.text(context)))
            addView(status)
            requirePairing = option(getString(R.string.console_require_code), KEY_REQUIRE_PAIRING, true)
            requirePairing.isEnabled = !ScreenHostService.isSharing
            addView(requirePairing)
            addView(option(getString(R.string.console_consent), KEY_ASK_CONSENT, true))
            addView(option(getString(R.string.console_view_only), KEY_VIEW_ONLY, true))
            addView(option("Room mode: a shared panel with its own trust list", KEY_ROOM_MODE, false))
            addView(button("Set room admin PIN") { setRoomPin() })
            addView(button("Clear room pairings") { clearRoomPairings() })
            pairingGroup = LinearLayout(this@HostActivity).apply {
                orientation = LinearLayout.VERTICAL
                visibility = android.view.View.GONE
                addView(label(getString(R.string.console_pairing)))
                addView(codeView)
                addView(button(getString(R.string.console_copy)) { copyCode() })
            }
            addView(pairingGroup)
            rotateCode = button(getString(R.string.console_new_code)) {
                if (preferences.getBoolean(KEY_REQUIRE_PAIRING, true)) {
                    val core = runCatching {
                        if (preferences.getBoolean(KEY_ROOM_MODE, false)) {
                            DeviceCore.getRoom(this@HostActivity)
                        } else {
                            DeviceCore.get(this@HostActivity)
                        }
                    }.getOrNull()
                    if (core != null) {
                        runCatching { core.openPairingOffer() }
                            .onSuccess { status.text = "Pairing offer open until $it" }
                            .onFailure { status.text = "Could not open an offer: $it" }
                    }
                } else {
                    PairingStore(this@HostActivity).rotateToken()
                }
                refreshCode()
            }
            addView(rotateCode)
            addView(accessibilityView)
            addView(button(getString(R.string.console_enable_control)) { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) })
            shareAction = button(getString(R.string.console_start)) {
                if (ScreenHostService.isSharing) {
                    startService(Intent(this@HostActivity, ScreenHostService::class.java).setAction(ScreenHostService.ACTION_STOP))
                    status.text = getString(R.string.console_sharing_stopped)
                } else requestCapture()
            }.apply { ConsoleStyle.button(this, true) }
            addView(shareAction, matchWidth(16.dp))
        }
        setContentView(ScrollView(this).apply {
            isFillViewport = true
            setBackgroundColor(ConsoleStyle.canvas(context))
            addView(column)
        })
        ConsoleStyle.insets(this, findViewById(android.R.id.content))
        requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS, Manifest.permission.RECORD_AUDIO), 1)
        if (intent.getBooleanExtra("autostart", false)) requestCapture()
    }

    override fun onResume() {
        super.onResume()
        uiHandler.post(statusPoll)
        refreshCode()
        val enabled = Settings.Secure.getString(contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES)
            ?.contains("$packageName/${RemoteInputService::class.java.name}") == true
        accessibilityView.text = if (enabled) "Touch control is enabled." else "Touch control is off: viewers can only watch."
    }

    override fun onPause() {
        uiHandler.removeCallbacks(statusPoll)
        super.onPause()
    }

    private fun matchWidth(topMargin: Int) = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT,
    ).apply { this.topMargin = topMargin }

    private fun refreshCode() {
        codeView.text = if (preferences.getBoolean(KEY_REQUIRE_PAIRING, true)) {
            "Pairing uses a code both screens compare. Press \"New pairing offer\" before adding a device."
        } else {
            "Pairing is off."
        }
    }

    private fun copyCode() {
        val code = PairingStore(this).pairingCode
        getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("OrchardPane pairing code", code))
        status.text = "Pairing code copied."
    }

    private fun requestCapture() {
        val manager = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        @Suppress("DEPRECATION")
        startActivityForResult(manager.createScreenCaptureIntent(), REQUEST_CAPTURE)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_CAPTURE) return
        if (resultCode != RESULT_OK || data == null) {
            status.text = getString(R.string.console_permission_denied)
            return
        }
        startForegroundService(
            Intent(this, ScreenHostService::class.java)
                .putExtra(ScreenHostService.EXTRA_RESULT_CODE, resultCode)
                .putExtra(ScreenHostService.EXTRA_RESULT_DATA, data),
        )
        status.text = "Sharing on ${localAddress() ?: "this device"}:5901"
    }

    private fun setRoomPin() {
        askPin(if (roomPinSet()) "Change room admin PIN" else "Set room admin PIN") { pin ->
            val salt = ByteArray(16).also { SecureRandom().nextBytes(it) }
            preferences.edit()
                .putString(KEY_ROOM_PIN_SALT, salt.toHex())
                .putString(KEY_ROOM_PIN_HASH, hashPin(pin, salt))
                .apply()
            Toast.makeText(this, "Room admin PIN saved.", Toast.LENGTH_SHORT).show()
        }
    }

    private fun clearRoomPairings() {
        if (!roomPinSet()) {
            Toast.makeText(this, "Set the room admin PIN first.", Toast.LENGTH_SHORT).show()
            return
        }
        askPin("Room admin PIN") { pin ->
            val salt = preferences.getString(KEY_ROOM_PIN_SALT, null) ?: return@askPin
            val expected = preferences.getString(KEY_ROOM_PIN_HASH, null)
            if (expected == null || hashPin(pin, salt.hexToBytes()) != expected) {
                Toast.makeText(this, "Wrong room admin PIN.", Toast.LENGTH_SHORT).show()
                return@askPin
            }
            runCatching { DeviceCore.getRoom(this).clearRoomDevices() }
                .onSuccess { removed ->
                    Toast.makeText(this, "Cleared $removed room pairing(s).", Toast.LENGTH_SHORT).show()
                }
                .onFailure {
                    Toast.makeText(this, "Could not clear room pairings: $it", Toast.LENGTH_LONG).show()
                }
        }
    }

    private fun askPin(title: String, onPin: (String) -> Unit) {
        val field = EditText(this).apply {
            inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
            hint = "4-8 digits"
        }
        AlertDialog.Builder(this)
            .setTitle(title)
            .setView(field)
            .setPositiveButton("OK") { _, _ ->
                val pin = field.text.toString().trim()
                if (pin.length in 4..8) onPin(pin) else
                    Toast.makeText(this, "PIN must be 4-8 digits.", Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun roomPinSet(): Boolean = preferences.contains(KEY_ROOM_PIN_HASH)

    private fun hashPin(pin: String, salt: ByteArray): String =
        MessageDigest.getInstance("SHA-256")
            .digest(salt + pin.toByteArray(Charsets.UTF_8))
            .toHex()

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }

    private fun String.hexToBytes(): ByteArray =
        chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    private fun localAddress(): String? =
        NetworkInterface.getNetworkInterfaces().asSequence()
            .filter { it.isUp && !it.isLoopback }
            .flatMap { it.inetAddresses.asSequence() }
            .filterIsInstance<Inet4Address>()
            .map { it.hostAddress }
            .firstOrNull()

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (grantResults.any { it != PackageManager.PERMISSION_GRANTED }) {
            status.text = "Without notification permission viewer requests cannot be shown, so they are refused. " +
                "Without microphone permission audio is unavailable."
        }
    }

    companion object {
        const val PREFS = "orchard_host"
        const val KEY_REQUIRE_PAIRING = "requirePairing"
        const val KEY_ASK_CONSENT = "askConsent"
        const val KEY_VIEW_ONLY = "viewOnly"
        const val KEY_ROOM_MODE = "roomMode"
        const val KEY_ROOM_PIN_SALT = "roomPinSalt"
        const val KEY_ROOM_PIN_HASH = "roomPinHash"
        private const val REQUEST_CAPTURE = 7
    }
}
