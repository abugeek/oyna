package oyna.abugeek.mobile

import android.content.Intent
import android.util.Log
import android.view.HapticFeedbackConstants
import android.widget.Toast
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import uniffi.oyna_viewer_ffi.RightSideModeFfi

class SettingsSheet(
    private val activity: ConnectActivity,
    private val showTrustedDevices: () -> Unit,
) {
    private var versionTaps = 0
    private var developer by mutableStateOf(DeveloperMode.isOn(activity))
    private var name by mutableStateOf(DeviceCore.deviceName(activity))

    @Composable
    private fun Item(title: String, detail: String? = null, click: (() -> Unit)? = null) {
        val target = if (click == null) Modifier else Modifier.clickable(onClick = click)
        Column(Modifier.fillMaxWidth().then(target).heightIn(min = 48.dp), verticalArrangement = Arrangement.Center) {
            Text(title)
            detail?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
        }
    }

    @Composable
    private fun Toggle(label: Int, initial: Boolean, detail: (Boolean) -> Int, update: (Boolean) -> Unit) {
        var checked by remember { mutableStateOf(initial) }
        Option(stringResource(label), checked, stringResource(detail(checked))) {
            update(it)
            checked = it
        }
    }

    @Composable
    fun Screen() = Form {
        LaunchedEffect(Unit) { name = DeviceCore.deviceName(activity) }
        Section(R.string.settings_name)
        Item(name, stringResource(R.string.settings_name_detail)) { activity.editName { name = it } }
        Section(R.string.settings_language)
        Item(AppLanguage.label(activity)) { pickLanguage() }
        Section(R.string.trusted_title)
        Item(stringResource(R.string.settings_trusted_open), click = showTrustedDevices)
        Section(R.string.settings_controllers)
        Toggle(R.string.settings_touch_pad, TouchPadSetting.isOn(activity), { R.string.settings_touch_pad_detail }) {
            TouchPadSetting.set(activity, it)
        }
        val modes = listOf(RightSideModeFfi.RIGHT_STICK, RightSideModeFfi.RELATIVE_MOUSE)
        val choices = arrayOf(
            activity.getString(R.string.settings_touch_right_side_stick),
            activity.getString(R.string.settings_touch_right_side_mouse),
        )
        val modeTitle = activity.getString(R.string.settings_touch_right_side)
        fun selectedMode() = modes.indexOf(TouchPadLayoutStore.rightSide(activity)).coerceAtLeast(0)
        var selected by remember { mutableIntStateOf(selectedMode()) }
        Item(modeTitle, choices[selected]) {
            OynaDialog(activity).setTitle(modeTitle).setSingleChoiceItems(choices, selected) { _, index ->
                TouchPadLayoutStore.setRightSide(activity, modes[index])
                selected = index
            }.setNegativeButton(android.R.string.cancel, null).show()
        }
        Toggle(R.string.settings_touch_larger, TouchPadLayoutStore.scale(activity) > 100,
            { if (it) R.string.settings_touch_larger_on else R.string.settings_touch_larger_off }) {
            TouchPadLayoutStore.setScale(activity, if (it) 150 else 100)
        }
        Toggle(R.string.settings_controller_mouse, ControllerMouseMode.isOn(activity),
            { R.string.settings_controller_mouse_detail }) { ControllerMouseMode.set(activity, it) }
        Section(R.string.settings_help)
        Item(stringResource(R.string.settings_get_to_know)) { showGetToKnowOyna() }
        Item(stringResource(R.string.settings_replay_onboarding)) {
            activity.startActivity(Intent(activity, OnboardingActivity::class.java).putExtra(OnboardingActivity.EXTRA_REPLAY, true))
        }
        Item(stringResource(R.string.settings_touch_help))
        if (developer) {
            Section(R.string.settings_developer)
            Item(stringResource(R.string.settings_open_address)) { openByAddress() }
            Item(stringResource(R.string.settings_sharing_options)) {
                activity.startActivity(Intent(activity, HostActivity::class.java))
            }
            Item(stringResource(R.string.settings_developer_off)) {
                developer = false
                DeveloperMode.set(activity, false)
            }
        }
        Section(R.string.settings_about)
        Item(stringResource(R.string.settings_version), versionName()) {
            if (++versionTaps >= 5) {
                versionTaps = 0
                activity.window.decorView.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                developer = !developer
                DeveloperMode.set(activity, developer)
            }
        }
        TextButton({ confirmForgetEverything() }) {
            Text(stringResource(R.string.forget_everything), color = MaterialTheme.colorScheme.error)
        }
    }

    private fun versionName(): String =
        runCatching { activity.packageManager.getPackageInfo(activity.packageName, 0).versionName }.getOrNull() ?: "?"

    /** Shared by the empty device list and technical settings. */
    fun openByAddress() {
        val prefs = activity.getSharedPreferences(RememberedDevices.PREFS, android.content.Context.MODE_PRIVATE)
        val host = FormField(prefs.getString(RememberedDevices.KEY_HOST, "").orEmpty())
        val port = FormField(prefs.getInt(RememberedDevices.KEY_PORT, RememberedDevices.DEFAULT_PORT).toString())
        val code = FormField()
        var getHelp by mutableStateOf(false)
        val created = OynaDialog(activity).setTitle(R.string.settings_open_address)
            .content {
                host.Input(stringResource(R.string.console_address_hint))
                port.Input(stringResource(R.string.console_port), numeric = true)
                code.Input(stringResource(R.string.console_pairing), secret = true)
                Text(stringResource(R.string.console_pairing_hint))
                Option(stringResource(R.string.console_one_off), getHelp) { getHelp = it }
            }
            .setNegativeButton(android.R.string.cancel, null)
        created.validate(R.string.console_connect) {
            host.error = null
            port.error = null
            var address = host.value.trim()
            var number = port.value.trim().toIntOrNull()
            var pairing = code.value.trim()
            if (address.startsWith("oyna://")) {
                val invite = android.net.Uri.parse(address)
                if (!invite.isHierarchical || invite.host.isNullOrBlank()) {
                    host.error = activity.getString(R.string.console_address_error)
                    return@validate
                }
                address = invite.host.orEmpty()
                if (invite.port != -1) number = invite.port
                invite.getQueryParameter("code")?.let { pairing = it }
            }
            when {
                address.isEmpty() || address.any { it.isWhitespace() } -> host.error = activity.getString(R.string.console_address_error)
                number == null || number !in 1..65535 -> port.error = activity.getString(R.string.console_port_error)
                else -> {
                    prefs.edit().putString(RememberedDevices.KEY_HOST, address).putInt(RememberedDevices.KEY_PORT, number).apply()
                    val launch = Intent(activity, MainActivity::class.java)
                        .putExtra("host", address)
                        .putExtra("port", number)
                        .putExtra("name", address)
                    if (pairing.isNotEmpty()) launch.putExtra("pairing", pairing)
                    if (getHelp) launch.putExtra("oneOff", true)
                    created.dismiss()
                    activity.startActivity(launch)
                }
            }
        }.show()
    }

    private fun showGetToKnowOyna() {
        OynaDialog(activity).setTitle(R.string.settings_get_to_know).content {
            val sections = listOf(
                R.string.onboarding_conn_once_title to R.string.get_to_know_once,
                R.string.onboarding_conn_saved_title to R.string.get_to_know_saved,
                R.string.onboarding_conn_mine_title to R.string.get_to_know_mine,
                R.string.get_to_know_sharing_title to R.string.get_to_know_sharing,
            )
            for ((titleRes, detailRes) in sections) {
                Section(titleRes)
                Text(stringResource(detailRes))
            }
        }.setPositiveButton(R.string.close, null).show()
    }

    private fun pickLanguage() {
        val codes = AppLanguage.CODES
        val labels = codes.map { AppLanguage.labelFor(activity, it) }.toTypedArray()
        val current = AppLanguage.get(activity)
        val checked = codes.indexOf(current).coerceAtLeast(0)
        OynaDialog(activity)
            .setTitle(R.string.settings_language)
            .setSingleChoiceItems(labels, checked) { picker, which ->
                val chosen = codes[which]
                picker.dismiss()
                if (chosen != current) {
                    AppLanguage.set(activity, chosen)
                    activity.recreate()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun confirmForgetEverything() {
        OynaDialog(activity)
            .setTitle(R.string.forget_everything)
            .setMessage(R.string.forget_everything_confirm)
            .setNegativeButton(android.R.string.cancel, null)
            .setPositiveButton(R.string.forget_everything_confirm_button) { _, _ -> forgetEverything() }
            .show()
    }

    /**
     * Runs the wipe off the UI thread: the presence prompt blocks its caller
     * while it waits for a finger, and blocking the UI thread there would be an
     * ANR underneath the system dialog.
     */
    private fun forgetEverything() {
        Thread({
            val erased = runCatching { DeviceCore.forgetEverything(activity) }
                .onFailure { Log.w("OynaSettings", "forget everything failed", it) }
                .getOrDefault(false)
            activity.runOnUiThread {
                Toast.makeText(
                    activity,
                    if (erased) R.string.forget_everything_done else R.string.forget_everything_cancelled,
                    Toast.LENGTH_LONG,
                ).show()
                if (erased) {
                    activity.recreate()
                }
            }
        }, "oyna-forget").start()
    }
}

object AppLanguage {
    private const val PREFS = "oyna_settings"
    private const val KEY = "app_language"
    val CODES = listOf("", "en", "ru", "uz", "es")

    fun get(context: android.content.Context): String =
        context.getSharedPreferences(PREFS, android.content.Context.MODE_PRIVATE).getString(KEY, "") ?: ""

    fun set(context: android.content.Context, code: String) {
        context.getSharedPreferences(PREFS, android.content.Context.MODE_PRIVATE)
            .edit()
            .putString(KEY, code)
            .apply()
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.TIRAMISU) {
            val locales = if (code.isEmpty()) {
                android.os.LocaleList.getEmptyLocaleList()
            } else {
                android.os.LocaleList.forLanguageTags(code)
            }
            context.getSystemService(android.app.LocaleManager::class.java)?.applicationLocales = locales
        }
    }

    fun label(context: android.content.Context): String = labelFor(context, get(context))

    fun labelFor(context: android.content.Context, code: String): String = when (code) {
        "en" -> "English"
        "ru" -> "Русский"
        "uz" -> "O'zbekcha"
        "es" -> "Español"
        else -> context.getString(R.string.language_system)
    }

    fun wrap(base: android.content.Context): android.content.Context {
        val code = get(base)
        if (code.isEmpty()) return base
        val locale = java.util.Locale.forLanguageTag(code)
        java.util.Locale.setDefault(locale)
        val config = android.content.res.Configuration(base.resources.configuration)
        config.setLocale(locale)
        return base.createConfigurationContext(config)
    }
}

internal fun ConnectActivity.editName(saved: (String) -> Unit) {
    val field = FormField(DeviceCore.deviceName(this))
    val dialog = OynaDialog(this).setTitle(R.string.device_name_edit_title)
        .content { field.Input(stringResource(R.string.onboarding_name_hint)) }
        .setNegativeButton(android.R.string.cancel, null)
    dialog.validate(android.R.string.ok) {
        val next = field.value.trim()
        if (next.isEmpty()) field.error = getString(R.string.onboarding_name_error)
        else updateDeviceName(next) { ok ->
            if (ok) {
                saved(next)
                dialog.dismiss()
            } else field.error = getString(R.string.onboarding_name_error)
        }
    }.show()
}
