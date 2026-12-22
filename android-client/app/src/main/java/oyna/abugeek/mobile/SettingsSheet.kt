package oyna.abugeek.mobile

import android.content.Intent
import android.text.InputType
import android.util.Log
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.core.widget.TextViewCompat
import com.google.android.material.R as MaterialR
import com.google.android.material.bottomsheet.BottomSheetBehavior
import com.google.android.material.bottomsheet.BottomSheetDialog
import com.google.android.material.checkbox.MaterialCheckBox
import uniffi.oyna_viewer_ffi.RightSideModeFfi
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.textfield.TextInputEditText
import com.google.android.material.textfield.TextInputLayout
import kotlin.math.roundToInt

/**
 * Settings (§4): name, trusted devices, help, about. It is the third place in
 * the navigation bar ([view]); [show] keeps the bottom-sheet form.
 * Quality, codec and addresses are chosen automatically; their knobs appear
 * only with technical details on (tap the version five times, N6).
 */
class SettingsSheet(
    private val activity: ConnectActivity,
    private val showTrustedDevices: () -> Unit,
) {
    private val Int.dp: Int
        get() = (this * activity.resources.displayMetrics.density).roundToInt()

    private val dialog = BottomSheetDialog(activity)
    private var page: android.widget.FrameLayout? = null
    private var versionTaps = 0

    /** Settings as a place: the same rows as the sheet, under the page header. */
    fun view(): View {
        val frame = page ?: android.widget.FrameLayout(activity).also { page = it }
        render()
        return frame
    }

    fun show() {
        render()
        dialog.behavior.state = BottomSheetBehavior.STATE_EXPANDED
        dialog.behavior.skipCollapsed = true
        dialog.show()
    }

    private fun render() {
        val developer = DeveloperMode.isOn(activity)
        val column = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(24.dp, 8.dp, 24.dp, 32.dp)
        }
        if (page == null) column.addView(TextView(activity).apply {
            text = activity.getString(R.string.settings_title)
            TextViewCompat.setTextAppearance(this, R.style.TextAppearance_Oyna_HeadlineSmall)
            setTextColor(ConsoleStyle.text(context))
            setPadding(0, 8.dp, 0, 8.dp)
            isAccessibilityHeading = true
        })

        section(column, R.string.settings_name)
        column.addView(row(DeviceCore.deviceName(activity), activity.getString(R.string.settings_name_detail)) {
            editDeviceName()
        })

        section(column, R.string.settings_language)
        column.addView(row(AppLanguage.label(activity), null) {
            pickLanguage()
        })

        section(column, R.string.trusted_title)
        column.addView(row(activity.getString(R.string.settings_trusted_open), null) {
            dialog.dismiss()
            showTrustedDevices()
        })

        section(column, R.string.settings_controllers)
        column.addView(
            toggleRow(
                activity.getString(R.string.settings_touch_pad),
                activity.getString(R.string.settings_touch_pad_detail),
                TouchPadSetting.isOn(activity),
            ) {
                TouchPadSetting.set(activity, !TouchPadSetting.isOn(activity))
                render()
            },
        )
        column.addView(
            row(
                activity.getString(R.string.settings_touch_right_side),
                activity.getString(
                    if (TouchPadLayoutStore.rightSide(activity) == RightSideModeFfi.RELATIVE_MOUSE) {
                        R.string.settings_touch_right_side_mouse
                    } else {
                        R.string.settings_touch_right_side_stick
                    },
                ),
            ) {
                val next = if (TouchPadLayoutStore.rightSide(activity) == RightSideModeFfi.RELATIVE_MOUSE) {
                    RightSideModeFfi.RIGHT_STICK
                } else {
                    RightSideModeFfi.RELATIVE_MOUSE
                }
                TouchPadLayoutStore.setRightSide(activity, next)
                render()
            },
        )
        column.addView(
            toggleRow(
                activity.getString(R.string.settings_touch_larger),
                activity.getString(
                    if (TouchPadLayoutStore.scale(activity) > 100) {
                        R.string.settings_touch_larger_on
                    } else {
                        R.string.settings_touch_larger_off
                    },
                ),
                TouchPadLayoutStore.scale(activity) > 100,
            ) {
                TouchPadLayoutStore.setScale(
                    activity,
                    if (TouchPadLayoutStore.scale(activity) > 100) 100 else 150,
                )
                render()
            },
        )
        column.addView(
            toggleRow(
                activity.getString(R.string.settings_controller_mouse),
                activity.getString(R.string.settings_controller_mouse_detail),
                ControllerMouseMode.isOn(activity),
            ) {
                ControllerMouseMode.set(activity, !ControllerMouseMode.isOn(activity))
                render()
            },
        )

        section(column, R.string.settings_copy_paste)
        column.addView(
            toggleRow(
                activity.getString(R.string.settings_clipboard_sync),
                activity.getString(
                    if (ClipboardSyncSetting.isOn(activity)) {
                        R.string.settings_clipboard_sync_on
                    } else {
                        R.string.settings_clipboard_sync_off
                    },
                ),
                ClipboardSyncSetting.isOn(activity),
            ) {
                ClipboardSyncSetting.set(activity, !ClipboardSyncSetting.isOn(activity))
                render()
            },
        )

        section(column, R.string.settings_help)
        column.addView(row(activity.getString(R.string.settings_get_to_know), null) {
            showGetToKnowOyna()
        })
        column.addView(row(activity.getString(R.string.settings_replay_onboarding), null) {
            dialog.dismiss()
            activity.startActivity(
                Intent(activity, OnboardingActivity::class.java)
                    .putExtra(OnboardingActivity.EXTRA_REPLAY, true),
            )
        })
        // A tip, not a button: drawn as quiet text so it doesn't look tappable.
        column.addView(TextView(activity).apply {
            text = activity.getString(R.string.settings_touch_help)
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
            setTextColor(ConsoleStyle.muted(context))
            setPadding(0, 8.dp, 0, 8.dp)
        })

        if (developer) {
            section(column, R.string.settings_developer)
            column.addView(row(activity.getString(R.string.settings_open_address), null) { openByAddress() })
            column.addView(row(activity.getString(R.string.settings_sharing_options), null) {
                activity.startActivity(Intent(activity, HostActivity::class.java))
            })
            column.addView(row(activity.getString(R.string.settings_developer_off), null) {
                DeveloperMode.set(activity, false)
                render()
            })
        }

        section(column, R.string.settings_about)
        column.addView(row(activity.getString(R.string.settings_version), versionName()) { view ->
            versionTaps += 1
            if (versionTaps >= 5) {
                versionTaps = 0
                view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                DeveloperMode.set(activity, !DeveloperMode.isOn(activity))
                render()
            }
        })
        column.addView(row(activity.getString(R.string.forget_everything), null) { confirmForgetEverything() }.apply {
            (getChildAt(0) as? TextView)?.setTextColor(ConsoleStyle.error(activity))
        })

        val scroll = ScrollView(activity).apply {
            setBackgroundColor(ConsoleStyle.canvas(context))
            addView(column)
        }
        val frame = page
        if (frame == null) {
            dialog.setContentView(scroll)
        } else {
            frame.removeAllViews()
            frame.addView(
                LinearLayout(activity).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(activity.header(activity.getString(R.string.settings_title)))
                    addView(scroll, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
                },
                android.widget.FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT),
            )
        }
    }

    private fun section(parent: LinearLayout, title: Int) {
        parent.addView(TextView(activity).apply {
            text = activity.getString(title)
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleSmall)
            setTextColor(ConsoleStyle.accent(context))
            setPadding(0, 20.dp, 0, 4.dp)
            isAccessibilityHeading = true
        })
    }

    /** A list item: one line, an optional second line, optionally tappable. */
    private fun row(title: String, detail: String?, onClick: ((View) -> Unit)? = null) = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER_VERTICAL
        minimumHeight = 48.dp
        setPadding(0, 8.dp, 0, 8.dp)
        addView(TextView(context).apply {
            text = title
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyLarge)
            setTextColor(ConsoleStyle.text(context))
        })
        if (detail != null) addView(TextView(context).apply {
            text = detail
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
            setTextColor(ConsoleStyle.muted(context))
        })
        if (onClick != null) {
            isClickable = true
            isFocusable = true
            val ripple = android.util.TypedValue()
            context.theme.resolveAttribute(android.R.attr.selectableItemBackground, ripple, true)
            setBackgroundResource(ripple.resourceId)
            setOnClickListener(onClick)
        }
    }

    /**
     * An on/off setting: text on the left and a switch on the right, so its
     * state shows at a glance and TalkBack reads it as a switch. The whole row
     * toggles; the switch itself only shows the state.
     */
    private fun toggleRow(title: String, detail: String?, isOn: Boolean, onToggle: () -> Unit) = LinearLayout(activity).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        minimumHeight = 48.dp
        setPadding(0, 8.dp, 0, 8.dp)
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            addView(TextView(context).apply {
                text = title
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyLarge)
                setTextColor(ConsoleStyle.text(context))
            })
            if (detail != null) addView(TextView(context).apply {
                text = detail
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                setTextColor(ConsoleStyle.muted(context))
            })
        }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        addView(com.google.android.material.materialswitch.MaterialSwitch(context).apply {
            isChecked = isOn
            isClickable = false
            isFocusable = false
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            marginStart = 12.dp
        })
        isClickable = true
        isFocusable = true
        val ripple = android.util.TypedValue()
        context.theme.resolveAttribute(android.R.attr.selectableItemBackground, ripple, true)
        setBackgroundResource(ripple.resourceId)
        setOnClickListener { onToggle() }
        accessibilityDelegate = object : View.AccessibilityDelegate() {
            override fun onInitializeAccessibilityNodeInfo(host: View, info: android.view.accessibility.AccessibilityNodeInfo) {
                super.onInitializeAccessibilityNodeInfo(host, info)
                info.className = android.widget.Switch::class.java.name
                info.isCheckable = true
                info.isChecked = isOn
            }
        }
    }

    private fun versionName(): String =
        runCatching { activity.packageManager.getPackageInfo(activity.packageName, 0).versionName }.getOrNull() ?: "?"

    /** Developer path (N6): open a device discovery cannot see, or ask an older host with its long code. */
    private fun openByAddress() {
        val prefs = activity.getSharedPreferences(RememberedDevices.PREFS, android.content.Context.MODE_PRIVATE)
        fun field(hint: Int, value: String, type: Int) = TextInputEditText(activity).apply {
            setHint(hint)
            setText(value)
            inputType = type
            setSingleLine()
            contentDescription = activity.getString(hint)
        }
        val host = field(R.string.console_address_hint, prefs.getString(RememberedDevices.KEY_HOST, "") ?: "", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
        val port = field(R.string.console_port, prefs.getInt(RememberedDevices.KEY_PORT, RememberedDevices.DEFAULT_PORT).toString(), InputType.TYPE_CLASS_NUMBER)
        val code = field(R.string.console_pairing_hint, "", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)
        val getHelp = MaterialCheckBox(activity).apply { text = activity.getString(R.string.console_one_off) }
        val layout = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(24.dp, 8.dp, 24.dp, 0)
            listOf(host, port, code, getHelp).forEach {
                addView(it, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            }
        }
        val created = MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.settings_open_address)
            .setView(layout)
            .setPositiveButton(R.string.console_connect, null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()
        created.setOnShowListener {
            created.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                var address = host.text.toString().trim()
                var number = port.text.toString().trim().toIntOrNull()
                var pairing = code.text.toString().trim()
                if (address.startsWith("oyna://")) {
                    val invite = android.net.Uri.parse(address)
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
                        if (getHelp.isChecked) launch.putExtra("oneOff", true)
                        created.dismiss()
                        dialog.dismiss()
                        activity.startActivity(launch)
                    }
                }
            }
        }
        created.show()
    }

    private fun editDeviceName() {
        val layout = TextInputLayout(activity).apply {
            hint = activity.getString(R.string.onboarding_name_hint)
            setPadding(20.dp, 8.dp, 20.dp, 0)
        }
        val input = TextInputEditText(activity).apply {
            setText(DeviceCore.deviceName(activity))
            setSingleLine()
        }
        layout.addView(input)
        val created = MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.device_name_edit_title)
            .setView(layout)
            .setPositiveButton(android.R.string.ok, null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()
        created.setOnShowListener {
            created.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val next = input.text?.toString()?.trim().orEmpty()
                if (next.isEmpty()) {
                    layout.error = activity.getString(R.string.onboarding_name_error)
                    return@setOnClickListener
                }
                activity.updateDeviceName(next) { ok ->
                    if (ok) {
                        created.dismiss()
                        render()
                    } else {
                        layout.error = activity.getString(R.string.onboarding_name_error)
                    }
                }
            }
        }
        created.show()
    }

    private fun showGetToKnowOyna() {
        val body = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(24.dp, 8.dp, 24.dp, 8.dp)
            val sections = listOf(
                R.string.onboarding_conn_once_title to R.string.get_to_know_once,
                R.string.onboarding_conn_saved_title to R.string.get_to_know_saved,
                R.string.onboarding_conn_mine_title to R.string.get_to_know_mine,
                R.string.get_to_know_sharing_title to R.string.get_to_know_sharing,
            )
            for ((titleRes, detailRes) in sections) {
                addView(TextView(context).apply {
                    text = activity.getString(titleRes)
                    TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleSmall)
                    setTextColor(ConsoleStyle.accent(context))
                    setPadding(0, 12.dp, 0, 4.dp)
                })
                addView(TextView(context).apply {
                    text = activity.getString(detailRes)
                    TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                    setTextColor(ConsoleStyle.text(context))
                })
            }
        }
        MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.settings_get_to_know)
            .setView(ScrollView(activity).apply { addView(body) })
            .setPositiveButton(R.string.close, null)
            .show()
    }

    private fun pickLanguage() {
        val codes = AppLanguage.CODES
        val labels = codes.map { AppLanguage.labelFor(activity, it) }.toTypedArray()
        val current = AppLanguage.get(activity)
        val checked = codes.indexOf(current).coerceAtLeast(0)
        MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.settings_language)
            .setSingleChoiceItems(labels, checked) { picker, which ->
                val chosen = codes[which]
                picker.dismiss()
                if (chosen != current) {
                    AppLanguage.set(activity, chosen)
                    dialog.dismiss()
                    activity.recreate()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun confirmForgetEverything() {
        MaterialAlertDialogBuilder(activity)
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
                    dialog.dismiss()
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
