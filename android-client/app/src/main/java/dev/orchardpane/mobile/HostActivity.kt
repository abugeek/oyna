package dev.orchardpane.mobile

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import android.provider.Settings
import android.view.Gravity
import android.view.ViewGroup
import android.widget.Button
import android.widget.CheckBox
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import java.net.Inet4Address
import java.net.NetworkInterface
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Share this phone's screen. Asks for the system's screen-capture consent, then
 * hands the grant to [ScreenHostService]. Settings apply to the next connection.
 */
class HostActivity : Activity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    private lateinit var status: TextView
    private lateinit var codeView: TextView
    private lateinit var accessibilityView: TextView
    private val preferences by lazy { getSharedPreferences(PREFS, Context.MODE_PRIVATE) }
    private var uiScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DebugStrictMode.install(this)
        uiScope.cancel()
        uiScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        fun label(text: String, size: Float = 14f, color: Int = 0xFF9CA3AF.toInt()) = TextView(this).apply {
            this.text = text
            textSize = size
            setTextColor(color)
            setPadding(0, 8.dp, 0, 8.dp)
        }
        fun option(text: String, key: String, default: Boolean) = CheckBox(this).apply {
            this.text = text
            setTextColor(Color.WHITE)
            isChecked = preferences.getBoolean(key, default)
            setOnCheckedChangeListener { _, checked -> preferences.edit().putBoolean(key, checked).apply() }
        }
        fun button(text: String, onClick: () -> Unit) = Button(this).apply {
            this.text = text
            setOnClickListener { onClick() }
        }

        status = label("Viewers on your network can watch this screen once you start sharing.")
        codeView = label("", 12f, 0xFF93C5FD.toInt()).apply { setTextIsSelectable(true) }
        accessibilityView = label("")

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(24.dp, 40.dp, 24.dp, 24.dp)
            addView(label("Share this screen", 22f, Color.WHITE))
            addView(status)
            addView(option("Require a pairing code (encrypted)", KEY_REQUIRE_PAIRING, true))
            addView(option("Ask me before each viewer connects", KEY_ASK_CONSENT, true))
            addView(option("Watch only (block touch control)", KEY_VIEW_ONLY, false))
            addView(label("Pairing code"))
            addView(codeView)
            addView(button("Copy pairing code") { copyCode() })
            addView(button("New pairing code") {
                uiScope.launch {
                    withContext(Dispatchers.IO) {
                        PairingStore(this@HostActivity).rotateToken()
                    }
                    refreshCode()
                }
            })
            addView(accessibilityView)
            addView(button("Enable touch control") { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) })
            addView(button("Start sharing") { requestCapture() }, matchWidth(16.dp))
            addView(button("Stop sharing") {
                val stopIntent = Intent(this@HostActivity, ScreenHostService::class.java)
                    .setAction(ScreenHostService.ACTION_STOP)
                startService(stopIntent)
                status.text = "Sharing stopped."
            })
        }
        setContentView(ScrollView(this).apply {
            isFillViewport = true
            setBackgroundColor(0xFF111827.toInt())
            addView(column)
        })
        requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS, Manifest.permission.RECORD_AUDIO), 1)
        if (intent.getBooleanExtra("autostart", false)) requestCapture()
    }

    override fun onResume() {
        super.onResume()
        refreshCode()
        val enabled = Settings.Secure.getString(contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES)
            ?.contains("$packageName/${RemoteInputService::class.java.name}") == true
        accessibilityView.text = if (enabled) {
            "Touch control is enabled."
        } else {
            "Touch control is off: viewers can only watch."
        }
    }

    override fun onDestroy() {
        uiScope.cancel()
        super.onDestroy()
    }

    private fun matchWidth(topMargin: Int) = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT,
    ).apply { this.topMargin = topMargin }

    private fun refreshCode() {
        if (!preferences.getBoolean(KEY_REQUIRE_PAIRING, true)) {
            codeView.text = "Pairing is off."
            return
        }
        uiScope.launch {
            val code = withContext(Dispatchers.IO) {
                PairingStore(this@HostActivity).pairingCode
            }
            codeView.text = code
        }
    }

    private fun copyCode() {
        uiScope.launch {
            val code = withContext(Dispatchers.IO) {
                PairingStore(this@HostActivity).pairingCode
            }
            getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(ClipData.newPlainText("OrchardPane pairing code", code))
            status.text = "Pairing code copied."
        }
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
            status.text = "Screen capture was not allowed."
            return
        }
        startForegroundService(
            Intent(this, ScreenHostService::class.java)
                .putExtra(ScreenHostService.EXTRA_RESULT_CODE, resultCode)
                .putExtra(ScreenHostService.EXTRA_RESULT_DATA, data),
        )
        uiScope.launch {
            val addr = withContext(Dispatchers.IO) { localAddress() }
            status.text = "Sharing on ${addr ?: "this device"}:5901"
        }
    }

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
        private const val REQUEST_CAPTURE = 7
    }
}
