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
 * Five-step native onboarding flow matching `docs/onboarding/steps.json`:
 * `welcome`, `name`, `role`, `permissions`, `pair_first`.
 */
class OnboardingActivity : ComponentActivity() {
    private enum class Step(val id: String) {
        WELCOME("welcome"),
        NAME("name"),
        ROLE("role"),
        PERMISSIONS("permissions"),
        PAIR_FIRST("pair_first"),
    }

    private val steps = Step.entries
    private var stepIndex by mutableIntStateOf(0)
    private var isReplay = false
    private var core: Core? = null
    private var draftName by mutableStateOf("")
    private var selectedRole by mutableStateOf(OnboardingPrefs.ROLE_BOTH)
    private var offerStatusText by mutableStateOf<String?>(null)

    private var permissionRevision by mutableIntStateOf(0)

    private val notificationPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            permissionRevision++
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        isReplay = intent.getBooleanExtra(EXTRA_REPLAY, false)
        stepIndex = savedInstanceState?.getInt(KEY_STEP)
            ?: intent.getIntExtra(EXTRA_START_STEP, 0).coerceIn(0, steps.lastIndex)
        selectedRole = savedInstanceState?.getString(KEY_ROLE) ?: OnboardingPrefs.role(this)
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
                                Step.ROLE -> RoleStep()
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
        outState.putString(KEY_ROLE, selectedRole)
    }

    @Composable
    private fun NameStep() {
        Heading(getString(R.string.onboarding_name_title))
        Text(getString(R.string.onboarding_name_body))
        Info(getString(R.string.onboarding_name_preview_label), draftName.trim().ifEmpty { DeviceCore.guessDeviceName(this) })
        var invalid by remember { mutableStateOf(false) }
        var saving by remember { mutableStateOf(false) }
        val scope = rememberCoroutineScope()
        OutlinedTextField(draftName, { draftName = it; invalid = false }, Modifier.fillMaxWidth(),
            enabled = !saving, singleLine = true, isError = invalid, label = { Text(getString(R.string.onboarding_name_hint)) })
        if (invalid) Text(getString(R.string.onboarding_name_error), color = MaterialTheme.colorScheme.error)
        Action(R.string.onboarding_continue, true, !saving) {
            val cleaned = draftName.trim()
            if (cleaned.isEmpty()) invalid = true
            else if (!saving) {
                saving = true
                scope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching { (core ?: DeviceCore.get(this@OnboardingActivity)).setDeviceName(cleaned) }
                    }
                    saving = false
                    invalid = result.isFailure
                    if (!invalid) {
                        draftName = cleaned
                        stepIndex = Step.ROLE.ordinal
                    }
                }
            }
        }
    }

    @Composable
    private fun RoleStep() {
        Heading(getString(R.string.onboarding_role_title))
        Text(getString(R.string.onboarding_role_body))
        val options = listOf(
            Triple(OnboardingPrefs.ROLE_BOTH, R.string.onboarding_role_both_title, R.string.onboarding_role_both_body),
            Triple(OnboardingPrefs.ROLE_VIEW, R.string.onboarding_role_view_title, R.string.onboarding_role_view_body),
            Triple(OnboardingPrefs.ROLE_SHARE, R.string.onboarding_role_share_title, R.string.onboarding_role_share_body),
        )
        options.forEach { (role, title, body) ->
            Row(Modifier.fillMaxWidth().clickable {
                selectedRole = role
                OnboardingPrefs.setRole(this, role)
            }.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selectedRole == role, null, Modifier.padding(end = 16.dp))
                Column {
                    Text(getString(title), style = MaterialTheme.typography.titleMedium)
                    Text(getString(body))
                }
            }
        }
        Action(R.string.onboarding_continue, true) {
            OnboardingPrefs.setRole(this, selectedRole)
            stepIndex = Step.PERMISSIONS.ordinal
        }
    }

    @Composable
    private fun Info(title: String, reason: String, granted: Boolean = false, actionLabel: String? = null, onAction: () -> Unit = {}) {
        Card(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(if (granted) "$title ✓" else title, style = MaterialTheme.typography.titleMedium)
                Text(reason)
                if (actionLabel != null) OutlinedButton(onAction) { Text(actionLabel) }
            }
        }
    }

    @Composable
    private fun PermissionsStep() {
        Heading(getString(R.string.onboarding_permissions_title))
        Text(getString(R.string.onboarding_permissions_subtitle))
        val wantsShare = selectedRole == OnboardingPrefs.ROLE_SHARE || selectedRole == OnboardingPrefs.ROLE_BOTH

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

        if (wantsShare) {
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
        Info(deviceLabel, offerStatusText ?: getString(R.string.onboarding_pair_first_hint))
        Action(R.string.onboarding_pair_find_nearby, true) { finishOnboarding() }
        Action(R.string.onboarding_pair_open_offer) {
            lifecycleScope.launch {
                val ok = withContext(Dispatchers.IO) {
                    runCatching {
                        val active = core ?: DeviceCore.get(this@OnboardingActivity).also { core = it }
                        active.openPairingOffer()
                    }.onFailure { Log.w(TAG, "could not open pairing offer", it) }.isSuccess
                }
                offerStatusText = if (ok) {
                    getString(R.string.this_device_add_ready, deviceLabel)
                } else {
                    getString(R.string.this_device_add_failed)
                }
            }
        }
        TextButton({ finishOnboarding() }) { Text(getString(R.string.onboarding_skip)) }
    }

    private fun finishOnboarding() {
        OnboardingPrefs.markDone(this)
        setResult(RESULT_OK)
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
        private const val KEY_ROLE = "role"
        const val EXTRA_REPLAY = "replay"
        const val EXTRA_START_STEP = "startStep"
        const val STEP_PERMISSIONS = 3
    }
}
