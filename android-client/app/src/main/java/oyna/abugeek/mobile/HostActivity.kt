package oyna.abugeek.mobile

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import android.provider.Settings
import androidx.activity.compose.setContent
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.*
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * Share this phone's screen. Asks for the system's screen-capture consent, then
 * hands the grant to [ScreenHostService]. Settings apply to the next connection.
 */
class HostActivity : androidx.activity.ComponentActivity() {
    private var status by mutableStateOf("")
    private var accessibility by mutableStateOf("")
    private var sharing by mutableStateOf(false)
    private val preferences by lazy { getSharedPreferences(PREFS, Context.MODE_PRIVATE) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        DeviceCore.skipUnlockForRig =
            (applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0 &&
                intent.getBooleanExtra("skipUnlock", false)
        status = getString(R.string.console_share_intro)
        setContent {
            OynaComposeTheme {
                LaunchedEffect(Unit) {
                    while (true) {
                        sharing = ScreenHostService.isSharing
                        kotlinx.coroutines.delay(1000)
                    }
                }
                Box(Modifier.safeDrawingPadding()) {
                    Form {
                        Heading(getString(R.string.console_share_title))
                        Text(status)
                        Preference(R.string.console_require_code, KEY_REQUIRE_PAIRING, true)
                        Preference(R.string.console_consent, KEY_ASK_CONSENT, true)
                        Preference(R.string.console_view_only, KEY_VIEW_ONLY, false)
                        Preference(R.string.quick_marks, KEY_MARKS, true)
                        if (sharing) {
                            Section(R.string.console_pairing)
                            Text(if (preferences.getBoolean(KEY_REQUIRE_PAIRING, true))
                                "Pairing uses a code both screens compare. Press \"New pairing offer\" before adding a device."
                                else "Pairing is off.")
                        }
                        Action(R.string.console_new_code, enabled = !sharing) {
                            if (preferences.getBoolean(KEY_REQUIRE_PAIRING, true)) {
                                runCatching { DeviceCore.get(this@HostActivity).openPairingOffer() }
                                    .onSuccess { status = "Pairing offer open until $it" }
                                    .onFailure { status = "Could not open an offer: $it" }
                            } else {
                                // Nothing checks a code with pairing off, so say so instead of pretending.
                                status = getString(R.string.console_pairing_off_no_offer)
                            }
                        }
                        Text(accessibility)
                        Action(R.string.console_enable_control) { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) }
                        if (!sharing && android.os.Build.VERSION.SDK_INT >= 34) {
                            Action(R.string.sharebox_android) { requestCapture(true) }
                        }
                        Action(if (sharing) R.string.console_stop else R.string.console_start, true) {
                            if (ScreenHostService.isSharing) {
                                startService(Intent(this@HostActivity, ScreenHostService::class.java).setAction(ScreenHostService.ACTION_STOP))
                                status = getString(R.string.console_sharing_stopped)
                            } else requestCapture()
                        }
                    }
                }
            }
        }
        requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS, Manifest.permission.RECORD_AUDIO), 1)
        if (intent.getBooleanExtra("autostart", false)) requestCapture()
    }

    override fun onResume() {
        super.onResume()
        sharing = ScreenHostService.isSharing
        val enabled = Settings.Secure.getString(contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES)
            ?.contains("$packageName/${RemoteInputService::class.java.name}") == true
        accessibility = if (enabled) "Touch control is enabled." else "Touch control is off: viewers can only watch."
    }

    @Composable
    private fun Preference(label: Int, key: String, default: Boolean) {
        var checked by remember { mutableStateOf(preferences.getBoolean(key, default)) }
        Option(getString(label), checked, enabled = key != KEY_REQUIRE_PAIRING || !sharing) {
            if (key != KEY_REQUIRE_PAIRING || !ScreenHostService.isSharing) {
                preferences.edit().putBoolean(key, it).apply()
                checked = it
            }
        }
    }

    private fun requestCapture(scoped: Boolean = false) {
        val manager = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val prompt = if (!scoped && android.os.Build.VERSION.SDK_INT >= 34) manager.createScreenCaptureIntent(
            android.media.projection.MediaProjectionConfig.createConfigForDefaultDisplay()
        ) else manager.createScreenCaptureIntent()
        @Suppress("DEPRECATION")
        startActivityForResult(prompt, if (scoped) REQUEST_APP else REQUEST_CAPTURE)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_CAPTURE && requestCode != REQUEST_APP) return
        if (resultCode != RESULT_OK || data == null) {
            status = getString(R.string.console_permission_denied)
            return
        }
        startForegroundService(
            Intent(this, ScreenHostService::class.java)
                .putExtra("systemSelection", requestCode == REQUEST_APP)
                .putExtra(ScreenHostService.EXTRA_RESULT_CODE, resultCode)
                .putExtra(ScreenHostService.EXTRA_RESULT_DATA, data),
        )
        status = "Sharing on ${localAddress() ?: "this device"}:5901"
    }

    private fun localAddress(): String? =
        NetworkInterface.getNetworkInterfaces().asSequence()
            .filter { it.isUp && !it.isLoopback }
            .flatMap { it.inetAddresses.asSequence() }
            .filterIsInstance<Inet4Address>()
            .map { it.hostAddress }
            .firstOrNull()

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (grantResults.any { it != PackageManager.PERMISSION_GRANTED }) {
            status = "Without notification permission viewer requests cannot be shown, so they are refused. " +
                "Without microphone permission audio is unavailable."
        }
    }

    companion object {
        private const val REQUEST_APP = 4707
        const val PREFS = "oyna_host"
        const val KEY_REQUIRE_PAIRING = "requirePairing"
        const val KEY_ASK_CONSENT = "askConsent"
        const val KEY_MARKS = "controllerMarks"
        const val KEY_VIEW_ONLY = "viewOnly"
        private const val REQUEST_CAPTURE = 7
    }
}
