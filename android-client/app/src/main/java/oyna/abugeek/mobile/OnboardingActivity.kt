package oyna.abugeek.mobile

import android.Manifest
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.Core

/**
 * Four-step native onboarding flow matching `docs/onboarding/steps.json`:
 * `welcome`, `name`, `permissions`, `pair_first`.
 */
class OnboardingActivity : ComponentActivity() {
    private enum class Step(val id: String) {
        WELCOME("welcome"),
        NAME("name"),
        PERMISSIONS("permissions"),
        PAIR_FIRST("pair_first"),
    }

    private val steps = Step.entries
    private var stepIndex by mutableIntStateOf(0)
    private var isReplay = false
    private var core: Core? = null
    private var draftName by mutableStateOf("")

    private var permissionRevision by mutableIntStateOf(0)

    private val notificationPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            permissionRevision++
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        isReplay = intent.getBooleanExtra(EXTRA_REPLAY, false)
        stepIndex = (savedInstanceState?.getInt(KEY_STEP) ?: intent.getIntExtra(EXTRA_START_STEP, 0))
            .coerceIn(0, steps.lastIndex)
        draftName = savedInstanceState?.getString(KEY_NAME) ?: DeviceCore.deviceName(this)

        setContent {
            OynaComposeTheme {
                Column(Modifier.fillMaxSize().safeDrawingPadding(), horizontalAlignment = Alignment.CenterHorizontally) {
                    LinearProgressIndicator(progress = { (stepIndex + 1f) / steps.size },
                        modifier = Modifier.padding(top = 20.dp).width(184.dp))
                    val progress = getString(R.string.onboarding_step_progress, stepIndex + 1, steps.size)
                    Text(progress, Modifier.padding(top = 8.dp).semantics { paneTitle = progress })
                    key(stepIndex) {
                        Form {
                            when (steps[stepIndex]) {
                                Step.WELCOME -> {
                                    Image(painterResource(R.drawable.ic_console_mark), null,
                                        Modifier.align(Alignment.CenterHorizontally).padding(top = 40.dp).size(96.dp))
                                    Heading(getString(R.string.onboarding_welcome_title))
                                    Text(getString(R.string.onboarding_welcome_body))
                                    Action(R.string.onboarding_continue, true) { stepIndex = Step.NAME.ordinal }
                                }
                                Step.NAME -> NameStep()
                                Step.PERMISSIONS -> key(permissionRevision) { PermissionsStep() }
                                Step.PAIR_FIRST -> PairFirst()
                            }
                            if (stepIndex > 0 || isReplay) {
                                TextButton({ onBackPressedDispatcher.onBackPressed() }) { Text(getString(R.string.pair_back)) }
                            }
                        }
                    }
                }
            }
        }

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (stepIndex > 0) {
                    stepIndex--
                } else if (isReplay) {
                    finish()
                } else {
                    // First run, first step: Back leaves the app as everywhere
                    // else, and setup picks up here next time.
                    moveTaskToBack(true)
                }
            }
        })

        val initialName = draftName
        lifecycleScope.launch {
            val loaded = withContext(Dispatchers.IO) {
                runCatching { DeviceCore.get(this@OnboardingActivity) }
                    .onFailure { Log.w(TAG, "could not open device core during onboarding", it) }
                    .getOrNull()
            }
            core = loaded
            if (savedInstanceState == null && draftName == initialName && loaded != null && loaded.hasChosenName()) {
                draftName = loaded.deviceName()
            }
        }
    }

    override fun onResume() {
        super.onResume()
        DeviceCore.attach(this)
        if (steps[stepIndex] == Step.PERMISSIONS) {
            permissionRevision++
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(KEY_STEP, stepIndex)
        outState.putString(KEY_NAME, draftName)
    }

    @Composable
    private fun NameStep() {
        Heading(getString(R.string.onboarding_name_title))
        Text(getString(R.string.onboarding_name_body))
        Info(getString(R.string.onboarding_name_preview_label), draftName.trim().ifEmpty { DeviceCore.guessDeviceName(this) })
        var error by remember { mutableStateOf<Int?>(null) }
        var saving by remember { mutableStateOf(false) }
        val scope = rememberCoroutineScope()
        OutlinedTextField(draftName, { draftName = it; error = null }, Modifier.fillMaxWidth(),
            enabled = !saving, singleLine = true, isError = error != null, label = { Text(getString(R.string.onboarding_name_hint)) })
        error?.let { Text(getString(it), color = MaterialTheme.colorScheme.error) }
        Action(R.string.onboarding_continue, true, !saving) {
            val cleaned = draftName.trim()
            if (cleaned.isEmpty()) error = R.string.onboarding_name_error
            else if (!saving) {
                saving = true
                scope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching { (core ?: DeviceCore.get(this@OnboardingActivity)).setDeviceName(cleaned) }
                    }
                    saving = false
                    error = if (result.isFailure) R.string.onboarding_name_failed else null
                    if (error == null) {
                        draftName = cleaned
                        stepIndex = Step.PERMISSIONS.ordinal
                    }
                }
            }
        }
    }

    @Composable
    private fun Info(title: String, reason: String, granted: Boolean = false, actionLabel: String? = null, onAction: () -> Unit = {}) {
        Card(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(title, style = MaterialTheme.typography.titleMedium)
                // A word, not a bare tick, so it reads the same to everyone.
                if (granted) Text("✓ " + getString(R.string.onboarding_perm_done),
                    color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.labelLarge)
                Text(reason)
                if (actionLabel != null) OutlinedButton(onAction) { Text(actionLabel) }
            }
        }
    }

    @Composable
    private fun PermissionsStep() {
        Heading(getString(R.string.onboarding_permissions_title))
        Text(getString(R.string.onboarding_permissions_subtitle))

        val notifGranted = OnboardingPrefs.isNotificationsGranted(this)
        Info(
            title = getString(R.string.onboarding_perm_notifications_title),
            reason = getString(R.string.onboarding_perm_notifications_reason),
            granted = notifGranted,
            actionLabel = if (notifGranted) null else getString(R.string.onboarding_perm_allow),
        ) {
            if (Build.VERSION.SDK_INT >= 33) {
                notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            } else {
                startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
            }
        }

        val wifiReady = isNetworkAvailable()
        Info(
            title = getString(R.string.onboarding_perm_network_title),
            reason = getString(R.string.onboarding_perm_network_reason),
            granted = wifiReady,
            actionLabel = if (wifiReady) null else getString(R.string.onboarding_perm_open_settings),
        ) {
            startActivity(Intent(Settings.ACTION_WIFI_SETTINGS))
        }

        val batteryGranted = OnboardingPrefs.isBatteryExemptionGranted(this)
        Info(
            title = getString(R.string.onboarding_perm_battery_title),
            reason = getString(R.string.onboarding_perm_battery_reason),
            granted = batteryGranted,
            actionLabel = if (batteryGranted) null else getString(R.string.onboarding_perm_open_settings),
        ) {
            runCatching {
                startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
            }.onFailure { error ->
                Log.w(TAG, "battery optimization settings unavailable", error)
            }
        }

        Info(
            getString(R.string.onboarding_perm_capture_title),
            getString(R.string.onboarding_perm_capture_reason),
        )

        val accessGranted = OnboardingPrefs.isAccessibilityGranted(this)
        Info(
            title = getString(R.string.onboarding_perm_accessibility_title),
            reason = getString(R.string.onboarding_perm_accessibility_reason),
            granted = accessGranted,
            actionLabel = if (accessGranted) null else getString(R.string.onboarding_perm_open_settings),
        ) {
            startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
        }

        Action(R.string.onboarding_continue, true) {
            OnboardingPrefs.setPermissionsBannerDismissed(this, false)
            stepIndex = Step.PAIR_FIRST.ordinal
        }
    }

    @Composable
    private fun PairFirst() {
        Heading(getString(R.string.onboarding_pair_first_title))
        Text(getString(R.string.onboarding_pair_first_body))
        val deviceLabel = draftName.ifBlank { DeviceCore.deviceName(this) }
        Info(deviceLabel, getString(R.string.onboarding_pair_first_hint))
        // Devices already looks nearby on its own, so this opens it; the second
        // way in is the camera, for a computer that shows a code.
        Action(R.string.onboarding_pair_find_nearby, true) { finishOnboarding() }
        Action(R.string.onboarding_pair_scan) { finishOnboarding(scan = true) }
    }

    private fun finishOnboarding(scan: Boolean = false) {
        OnboardingPrefs.markDone(this)
        // Opened from recent apps there may be no home screen behind this one.
        if (scan) {
            startActivity(
                Intent(this, ConnectActivity::class.java)
                    .setAction(ConnectActivity.ACTION_SCAN_QR)
                    .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            )
        } else if (isTaskRoot) startActivity(Intent(this, ConnectActivity::class.java))
        finish()
    }

    private fun isNetworkAvailable(): Boolean {
        val cm = getSystemService(ConnectivityManager::class.java) ?: return false
        val network = cm.activeNetwork ?: return false
        val caps = cm.getNetworkCapabilities(network) ?: return false
        return caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
    }

    companion object {
        private const val TAG = "OynaOnboarding"
        private const val KEY_STEP = "step"
        private const val KEY_NAME = "name"
        const val EXTRA_REPLAY = "replay"
        const val EXTRA_START_STEP = "startStep"
        const val STEP_PERMISSIONS = 2
    }
}
