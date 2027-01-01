package oyna.abugeek.mobile

import android.content.Intent
import android.util.Log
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

class SettingsSheet(private val activity: ConnectActivity) {
    private var developer by mutableStateOf(DeveloperMode.isOn(activity))
    private var name by mutableStateOf(DeviceCore.deviceName(activity))

    @Composable
    private fun Toggle(label: Int, initial: Boolean, detail: (Boolean) -> Int, update: (Boolean) -> Unit) {
        var checked by remember { mutableStateOf(initial) }
        Option(stringResource(label), checked, stringResource(detail(checked))) {
            update(it)
            checked = it
        }
    }

    /** A row that shows the current choice and opens the list to change it. */
    @Composable
    private fun Choice(title: Int, labels: List<String>, initial: Int, unset: String = "", choose: (Int) -> Unit) {
        var selected by remember { mutableIntStateOf(initial) }
        RowItem(stringResource(title), value = labels.getOrElse(selected) { unset }) {
            OynaDialog(activity).setTitle(title).setSingleChoiceItems(labels.toTypedArray(), selected) { _, index ->
                choose(index)
                selected = index
            }.setNegativeButton(android.R.string.cancel, null).show()
        }
    }

    @Composable
    fun Screen() = Form {
        LaunchedEffect(Unit) { name = DeviceCore.deviceName(activity) }
        Section(R.string.settings_general)
        RowGroup {
            RowItem(stringResource(R.string.settings_name), value = name) { activity.editName { name = it } }
            RowItem(stringResource(R.string.settings_language), value = AppLanguage.label(activity)) { pickLanguage() }
        }
        Section(R.string.settings_in_session)
        RowGroup {
            val quality = remember { StreamQuality.load(activity) }
            Choice(R.string.settings_picture,
                StreamIntent.entries.map { stringResource(R.string.quality_auto_button, stringResource(it.title)) },
                if (quality.automaticQuality) quality.intent.ordinal else -1,
                unset = stringResource(R.string.quality_custom)) {
                StreamQuality.save(activity, StreamQuality.load(activity)
                    .copy(automaticQuality = true, intent = StreamIntent.entries[it]))
            }
            Choice(R.string.settings_sound, AudioOutputRoute.entries.map { stringResource(it.label) },
                AudioOutputRoute.load(activity).ordinal) { AudioOutputRoute.save(activity, AudioOutputRoute.entries[it]) }
            Choice(R.string.touch_mode, TouchMode.entries.map { stringResource(it.label) },
                TouchMode.load(activity).ordinal) { TouchMode.save(activity, TouchMode.entries[it]) }
            RowItem(stringResource(R.string.settings_controllers)) { showControllers() }
            Toggle(R.string.settings_clipboard_sync, ClipboardSyncSetting.isOn(activity),
                { if (it) R.string.settings_clipboard_sync_on else R.string.settings_clipboard_sync_off }) {
                ClipboardSyncSetting.set(activity, it)
            }
        }
        Section(R.string.settings_privacy)
        RowGroup {
            RowItem(stringResource(R.string.settings_stored)) { showStored() }
            RowItem(stringResource(R.string.forget_everything), danger = true) { confirmForgetEverything() }
        }
        Section(R.string.settings_help)
        RowGroup {
            RowItem(stringResource(R.string.settings_get_to_know)) { showGetToKnowOyna() }
            RowItem(stringResource(R.string.settings_replay_onboarding)) {
                activity.startActivity(Intent(activity, OnboardingActivity::class.java).putExtra(OnboardingActivity.EXTRA_REPLAY, true))
            }
            RowItem(stringResource(R.string.settings_report)) { sendReport() }
        }
        Section(R.string.settings_about)
        RowGroup {
            RowItem(stringResource(R.string.settings_version), value = versionName())
            RowSwitch(stringResource(R.string.settings_show_developer), developer) {
                developer = it
                DeveloperMode.set(activity, it)
            }
            if (developer) RowItem(stringResource(R.string.settings_sharing_options)) {
                activity.startActivity(Intent(activity, HostActivity::class.java))
            }
        }
    }

    private fun showControllers() {
        OynaDialog(activity).setTitle(R.string.settings_controllers).content {
            Toggle(R.string.settings_touch_pad, TouchPadSetting.isOn(activity), { R.string.settings_touch_pad_detail }) {
                TouchPadSetting.set(activity, it)
            }
            Toggle(R.string.settings_touch_larger, TouchPadLayoutStore.scale(activity) > 100,
                { if (it) R.string.settings_touch_larger_on else R.string.settings_touch_larger_off }) {
                TouchPadLayoutStore.setScale(activity, if (it) 150 else 100)
            }
            Toggle(R.string.settings_controller_mouse, ControllerMouseMode.isOn(activity),
                { R.string.settings_controller_mouse_detail }) { ControllerMouseMode.set(activity, it) }
            val modes = listOf(RightSideModeFfi.RIGHT_STICK, RightSideModeFfi.RELATIVE_MOUSE)
            Choice(R.string.settings_touch_right_side, listOf(
                stringResource(R.string.settings_touch_right_side_stick),
                stringResource(R.string.settings_touch_right_side_mouse),
            ), modes.indexOf(TouchPadLayoutStore.rightSide(activity)).coerceAtLeast(0)) {
                TouchPadLayoutStore.setRightSide(activity, modes[it])
            }
        }.setPositiveButton(R.string.close, null).show()
    }

    /** Everything this app keeps on the phone. [DeviceCore.forgetEverything] deletes the same list. */
    private fun showStored() {
        OynaDialog(activity).setTitle(R.string.settings_stored).setMessage(R.string.stored_subtitle).content {
            listOf(
                R.string.stored_identity to R.string.stored_identity_detail,
                R.string.trusted_title to R.string.stored_devices_detail,
                R.string.stored_opened to R.string.stored_opened_detail,
                R.string.host_history_title to R.string.stored_history_detail,
                R.string.settings_title to R.string.stored_settings_detail,
            ).forEach { (title, detail) ->
                Section(title)
                Text(stringResource(detail))
            }
        }.setPositiveButton(R.string.close, null).show()
    }

    /** Opens the share sheet with what helps to answer a problem; no names, addresses or keys. */
    private fun sendReport() {
        val report = "Oyna ${versionName()}\n" +
            "Android ${android.os.Build.VERSION.RELEASE} (${android.os.Build.VERSION.SDK_INT})\n" +
            "${android.os.Build.MANUFACTURER} ${android.os.Build.MODEL}\n" +
            "Picture: ${StreamQuality.load(activity).summary}\n"
        activity.startActivity(Intent.createChooser(
            Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, report),
            activity.getString(R.string.settings_report),
        ))
    }

    private fun versionName(): String =
        runCatching { activity.packageManager.getPackageInfo(activity.packageName, 0).versionName }.getOrNull() ?: "?"

    /** Another person's device, for one visit: view only until they allow more, and nothing is saved. */
    fun helpOnce(nearby: List<Pair<String, () -> Unit>>) = openByAddress(oneOff = true, nearby)

    fun openByAddress(oneOff: Boolean = false, nearby: List<Pair<String, () -> Unit>> = emptyList()) {
        val prefs = activity.getSharedPreferences(RememberedDevices.PREFS, android.content.Context.MODE_PRIVATE)
        val host = FormField(prefs.getString(RememberedDevices.KEY_HOST, "").orEmpty())
        val port = FormField(prefs.getInt(RememberedDevices.KEY_PORT, RememberedDevices.DEFAULT_PORT).toString())
        val code = FormField()
        val created = OynaDialog(activity).setTitle(if (oneOff) R.string.add_help_once else R.string.settings_open_address)
        if (oneOff) created.setMessage(R.string.add_help_once_detail)
        created
            .content {
                if (nearby.isNotEmpty()) {
                    Section(R.string.devices_nearby)
                    RowGroup { nearby.forEach { (name, open) -> RowItem(name) { created.dismiss(); open() } } }
                    Section(R.string.settings_open_address)
                }
                host.Input(stringResource(R.string.console_address_hint))
                port.Input(stringResource(R.string.console_port), numeric = true)
                if (!oneOff) {
                    code.Input(stringResource(R.string.console_pairing), secret = true)
                    Text(stringResource(R.string.console_pairing_hint))
                }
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
                address.isEmpty() || address.any { it.isWhitespace() || it == '/' } -> host.error = activity.getString(R.string.console_address_error)
                number == null || number !in 1..65535 -> port.error = activity.getString(R.string.console_port_error)
                else -> {
                    prefs.edit().putString(RememberedDevices.KEY_HOST, address).putInt(RememberedDevices.KEY_PORT, number).apply()
                    val launch = Intent(activity, MainActivity::class.java)
                        .putExtra("host", address)
                        .putExtra("port", number)
                        .putExtra("name", address)
                    if (pairing.isNotEmpty()) launch.putExtra("pairing", pairing)
                    if (oneOff) launch.putExtra("oneOff", true)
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
                R.string.session_gestures to R.string.session_gesture_guide,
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
            val result = runCatching { DeviceCore.forgetEverything(activity) }
                .onFailure { Log.w("OynaSettings", "forget everything failed", it) }
            val partial = result.exceptionOrNull() is IncompleteWipe
            val erased = result.getOrDefault(false)
            activity.runOnUiThread {
                Toast.makeText(
                    activity,
                    when {
                        erased -> R.string.forget_everything_done
                        partial -> R.string.forget_everything_partial
                        else -> R.string.forget_everything_cancelled
                    },
                    Toast.LENGTH_LONG,
                ).show()
                if (erased || partial) {
                    // It still knows the old identity.
                    PhoneDrop.stop()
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
