package oyna.abugeek.mobile

import android.Manifest
import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.drawable.GradientDrawable
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.text.Editable
import android.text.TextWatcher
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.widget.TextViewCompat
import androidx.lifecycle.lifecycleScope
import com.google.android.material.R as MaterialR
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import com.google.android.material.textfield.TextInputEditText
import com.google.android.material.textfield.TextInputLayout
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.Core
import kotlin.math.roundToInt

/**
 * Six-step native onboarding flow matching `docs/onboarding/steps.json`:
 * `welcome`, `name`, `role`, `connections`, `permissions`, `pair_first`.
 */
class OnboardingActivity : ComponentActivity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    private enum class Step(val id: String) {
        WELCOME("welcome"),
        NAME("name"),
        ROLE("role"),
        CONNECTIONS("connections"),
        PERMISSIONS("permissions"),
        PAIR_FIRST("pair_first"),
    }

    private val steps = Step.entries
    private var stepIndex = 0
    private var isReplay = false
    private var core: Core? = null
    private var draftName = ""
    private var selectedRole = OnboardingPrefs.ROLE_BOTH
    private var offerStatusText: String? = null

    private lateinit var root: LinearLayout
    private lateinit var stepContent: LinearLayout
    private lateinit var progressLabel: TextView

    private val notificationPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            renderStep()
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        isReplay = intent.getBooleanExtra(EXTRA_REPLAY, false)
        stepIndex = savedInstanceState?.getInt(KEY_STEP)
            ?: intent.getIntExtra(EXTRA_START_STEP, 0).coerceIn(0, steps.lastIndex)
        selectedRole = savedInstanceState?.getString(KEY_ROLE) ?: OnboardingPrefs.role(this)
        draftName = savedInstanceState?.getString(KEY_NAME) ?: DeviceCore.deviceName(this)

        progressLabel = TextView(this).apply {
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_LabelMedium)
            setTextColor(ConsoleStyle.muted(context))
            gravity = Gravity.CENTER
            setPadding(0, 12.dp, 0, 4.dp)
        }
        stepContent = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(24.dp, 16.dp, 24.dp, 28.dp)
        }
        val scroll = ScrollView(this).apply {
            isFillViewport = true
            addView(stepContent, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        }
        root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(ConsoleStyle.canvas(context))
            addView(progressLabel, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(scroll, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
        }
        setContentView(root)
        ConsoleStyle.insets(this, root)

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (stepIndex > 0) {
                    stepIndex--
                    renderStep()
                } else if (isReplay) {
                    finish()
                }
            }
        })

        lifecycleScope.launch {
            val loaded = withContext(Dispatchers.IO) {
                runCatching { DeviceCore.get(this@OnboardingActivity) }
                    .onFailure { Log.w(TAG, "could not open device core during onboarding", it) }
                    .getOrNull()
            }
            core = loaded
            if (loaded != null && loaded.hasChosenName()) {
                draftName = loaded.deviceName()
                if (steps[stepIndex] == Step.NAME) renderStep()
            }
        }
        renderStep()
    }

    override fun onResume() {
        super.onResume()
        DeviceCore.attach(this)
        if (steps[stepIndex] == Step.PERMISSIONS) {
            renderStep()
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(KEY_STEP, stepIndex)
        outState.putString(KEY_NAME, draftName)
        outState.putString(KEY_ROLE, selectedRole)
    }

    private fun renderStep() {
        val current = steps[stepIndex]
        progressLabel.text = getString(R.string.onboarding_step_progress, stepIndex + 1, steps.size)
        stepContent.removeAllViews()
        when (current) {
            Step.WELCOME -> renderWelcome()
            Step.NAME -> renderName()
            Step.ROLE -> renderRole()
            Step.CONNECTIONS -> renderConnections()
            Step.PERMISSIONS -> renderPermissions()
            Step.PAIR_FIRST -> renderPairFirst()
        }
    }

    private fun renderWelcome() {
        stepContent.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_console_mark)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(64.dp, 64.dp).apply {
            gravity = Gravity.CENTER_HORIZONTAL
            topMargin = 32.dp
        })
        stepContent.addView(headline(R.string.onboarding_welcome_title).apply {
            gravity = Gravity.CENTER
            setPadding(0, 24.dp, 0, 12.dp)
        })
        stepContent.addView(bodyText(R.string.onboarding_welcome_body).apply {
            gravity = Gravity.CENTER
        })
        stepContent.addView(spacer())
        stepContent.addView(primaryButton(R.string.onboarding_continue) {
            stepIndex++
            renderStep()
        }, wide(24.dp))
    }

    private fun renderName() {
        stepContent.addView(headline(R.string.onboarding_name_title))
        stepContent.addView(bodyText(R.string.onboarding_name_body).apply {
            setPadding(0, 8.dp, 0, 16.dp)
        })

        val previewName = TextView(this).apply {
            text = draftName.ifBlank { DeviceCore.guessDeviceName(this@OnboardingActivity) }
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
            setTextColor(ConsoleStyle.text(context))
        }
        val previewCard = MaterialCardView(this).apply {
            radius = 16f * resources.displayMetrics.density
            cardElevation = 0f
            strokeWidth = 0
            setCardBackgroundColor(ConsoleStyle.surface(context))
            addView(LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(16.dp, 14.dp, 16.dp, 14.dp)
                addView(ImageView(context).apply {
                    setImageResource(R.drawable.ic_place_this_device)
                    imageTintList = ColorStateList.valueOf(ConsoleStyle.accent(context))
                    importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                }, LinearLayout.LayoutParams(32.dp, 32.dp))
                addView(LinearLayout(context).apply {
                    orientation = LinearLayout.VERTICAL
                    setPadding(12.dp, 0, 0, 0)
                    addView(previewName)
                    addView(TextView(context).apply {
                        text = getString(R.string.onboarding_name_preview_label)
                        TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                        setTextColor(ConsoleStyle.muted(context))
                    })
                })
            })
        }
        stepContent.addView(previewCard, wide(0))

        val inputLayout = TextInputLayout(this).apply {
            hint = getString(R.string.onboarding_name_hint)
        }
        val edit = TextInputEditText(this).apply {
            setText(draftName)
            setSingleLine()
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
                override fun afterTextChanged(s: Editable?) {
                    val value = s?.toString().orEmpty()
                    draftName = value
                    previewName.text = value.trim().ifEmpty { DeviceCore.guessDeviceName(this@OnboardingActivity) }
                    inputLayout.error = null
                }
            })
        }
        inputLayout.addView(edit)
        stepContent.addView(inputLayout, wide(16.dp))

        stepContent.addView(spacer())
        val continueBtn = primaryButton(R.string.onboarding_continue) {
            val cleaned = edit.text?.toString()?.trim().orEmpty()
            if (cleaned.isEmpty()) {
                inputLayout.error = getString(R.string.onboarding_name_error)
                return@primaryButton
            }
            lifecycleScope.launch {
                val saveResult = withContext(Dispatchers.IO) {
                    runCatching {
                        val active = core ?: DeviceCore.get(this@OnboardingActivity).also { core = it }
                        active.setDeviceName(cleaned)
                    }
                }
                if (saveResult.isSuccess) {
                    draftName = cleaned
                    stepIndex++
                    renderStep()
                } else {
                    Log.w(TAG, "invalid device name", saveResult.exceptionOrNull())
                    inputLayout.error = getString(R.string.onboarding_name_error)
                }
            }
        }
        stepContent.addView(continueBtn, wide(24.dp))
        stepContent.addView(backButton(), wide(8.dp))
    }

    private fun renderRole() {
        stepContent.addView(headline(R.string.onboarding_role_title))
        stepContent.addView(bodyText(R.string.onboarding_role_body).apply {
            setPadding(0, 8.dp, 0, 16.dp)
        })
        val options = listOf(
            Triple(OnboardingPrefs.ROLE_BOTH, R.string.onboarding_role_both_title, R.string.onboarding_role_both_body),
            Triple(OnboardingPrefs.ROLE_VIEW, R.string.onboarding_role_view_title, R.string.onboarding_role_view_body),
            Triple(OnboardingPrefs.ROLE_SHARE, R.string.onboarding_role_share_title, R.string.onboarding_role_share_body),
        )
        for ((roleKey, titleRes, bodyRes) in options) {
            val selected = selectedRole == roleKey
            stepContent.addView(MaterialCardView(this).apply {
                radius = 16f * resources.displayMetrics.density
                cardElevation = 0f
                setCardBackgroundColor(ConsoleStyle.surface(context))
                strokeWidth = if (selected) 2.dp else 1.dp
                strokeColor = if (selected) ConsoleStyle.accent(context) else (ConsoleStyle.muted(context) and 0x40FFFFFF)
                isClickable = true
                isFocusable = true
                setOnClickListener {
                    selectedRole = roleKey
                    OnboardingPrefs.setRole(this@OnboardingActivity, roleKey)
                    renderStep()
                }
                addView(LinearLayout(context).apply {
                    orientation = LinearLayout.VERTICAL
                    setPadding(16.dp, 14.dp, 16.dp, 14.dp)
                    addView(TextView(context).apply {
                        text = getString(titleRes)
                        TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
                        setTextColor(if (selected) ConsoleStyle.accent(context) else ConsoleStyle.text(context))
                    })
                    addView(TextView(context).apply {
                        text = getString(bodyRes)
                        TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                        setTextColor(ConsoleStyle.muted(context))
                        setPadding(0, 4.dp, 0, 0)
                    })
                })
            }, wide(10.dp))
        }
        stepContent.addView(spacer())
        stepContent.addView(primaryButton(R.string.onboarding_continue) {
            OnboardingPrefs.setRole(this, selectedRole)
            stepIndex++
            renderStep()
        }, wide(24.dp))
        stepContent.addView(backButton(), wide(8.dp))
    }

    private fun renderConnections() {
        stepContent.addView(headline(R.string.onboarding_connections_title))
        stepContent.addView(bodyText(R.string.onboarding_connections_body).apply {
            setPadding(0, 8.dp, 0, 16.dp)
        })
        val cards = listOf(
            R.string.onboarding_conn_once_title to R.string.onboarding_conn_once_body,
            R.string.onboarding_conn_saved_title to R.string.onboarding_conn_saved_body,
            R.string.onboarding_conn_mine_title to R.string.onboarding_conn_mine_body,
        )
        for ((titleRes, bodyRes) in cards) {
            stepContent.addView(infoCard(getString(titleRes), getString(bodyRes)), wide(10.dp))
        }
        stepContent.addView(spacer())
        stepContent.addView(primaryButton(R.string.onboarding_continue) {
            stepIndex++
            renderStep()
        }, wide(24.dp))
        stepContent.addView(backButton(), wide(8.dp))
    }

    private fun renderPermissions() {
        stepContent.addView(headline(R.string.onboarding_permissions_title))
        stepContent.addView(bodyText(R.string.onboarding_permissions_subtitle).apply {
            setPadding(0, 8.dp, 0, 16.dp)
        })
        val wantsShare = selectedRole == OnboardingPrefs.ROLE_SHARE || selectedRole == OnboardingPrefs.ROLE_BOTH

        val notifGranted = OnboardingPrefs.isNotificationsGranted(this)
        stepContent.addView(permissionCard(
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
        }, wide(10.dp))

        val wifiReady = isNetworkAvailable()
        stepContent.addView(permissionCard(
            title = getString(R.string.onboarding_perm_network_title),
            reason = getString(R.string.onboarding_perm_network_reason),
            granted = wifiReady,
            actionLabel = if (wifiReady) null else getString(R.string.onboarding_perm_open_settings),
        ) {
            startActivity(Intent(Settings.ACTION_WIFI_SETTINGS))
        }, wide(10.dp))

        if (wantsShare) {
            val batteryGranted = OnboardingPrefs.isBatteryExemptionGranted(this)
            stepContent.addView(permissionCard(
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
            }, wide(10.dp))

            stepContent.addView(infoCard(
                getString(R.string.onboarding_perm_capture_title),
                getString(R.string.onboarding_perm_capture_reason),
            ), wide(10.dp))

            val accessGranted = OnboardingPrefs.isAccessibilityGranted(this)
            stepContent.addView(permissionCard(
                title = getString(R.string.onboarding_perm_accessibility_title),
                reason = getString(R.string.onboarding_perm_accessibility_reason),
                granted = accessGranted,
                actionLabel = if (accessGranted) null else getString(R.string.onboarding_perm_open_settings),
            ) {
                startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            }, wide(10.dp))
        }

        stepContent.addView(spacer())
        stepContent.addView(primaryButton(R.string.onboarding_continue) {
            OnboardingPrefs.setPermissionsBannerDismissed(this, false)
            stepIndex++
            renderStep()
        }, wide(24.dp))
        stepContent.addView(backButton(), wide(8.dp))
    }

    private fun renderPairFirst() {
        stepContent.addView(headline(R.string.onboarding_pair_first_title))
        stepContent.addView(bodyText(R.string.onboarding_pair_first_body).apply {
            setPadding(0, 8.dp, 0, 16.dp)
        })
        val deviceLabel = draftName.ifBlank { DeviceCore.deviceName(this) }
        stepContent.addView(infoCard(
            deviceLabel,
            offerStatusText ?: getString(R.string.onboarding_pair_first_hint),
        ), wide(8.dp))
        stepContent.addView(spacer())
        stepContent.addView(primaryButton(R.string.onboarding_pair_find_nearby) {
            finishOnboarding()
        }, wide(24.dp))
        stepContent.addView(outlinedButton(R.string.onboarding_pair_open_offer) {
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
                renderStep()
            }
        }, wide(8.dp))
        stepContent.addView(borderlessButton(R.string.onboarding_skip) {
            finishOnboarding()
        }, wide(4.dp))
        stepContent.addView(backButton(), wide(4.dp))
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

    private fun headline(resId: Int) = TextView(this).apply {
        text = getString(resId)
        TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_HeadlineMedium)
        setTextColor(ConsoleStyle.text(context))
        isAccessibilityHeading = true
    }

    private fun bodyText(resId: Int) = TextView(this).apply {
        text = getString(resId)
        TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyLarge)
        setTextColor(ConsoleStyle.muted(context))
    }

    private fun infoCard(title: String, body: String): View = MaterialCardView(this).apply {
        radius = 16f * resources.displayMetrics.density
        cardElevation = 0f
        strokeWidth = 0
        setCardBackgroundColor(ConsoleStyle.surface(context))
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(16.dp, 14.dp, 16.dp, 14.dp)
            addView(TextView(context).apply {
                text = title
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
                setTextColor(ConsoleStyle.text(context))
            })
            addView(TextView(context).apply {
                text = body
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(0, 4.dp, 0, 0)
            })
        })
    }

    private fun permissionCard(
        title: String,
        reason: String,
        granted: Boolean,
        actionLabel: String?,
        onAction: () -> Unit,
    ): View = MaterialCardView(this).apply {
        radius = 16f * resources.displayMetrics.density
        cardElevation = 0f
        strokeWidth = 0
        setCardBackgroundColor(ConsoleStyle.surface(context))
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(16.dp, 14.dp, 16.dp, 14.dp)
            addView(TextView(context).apply {
                text = if (granted) "$title ✓" else title
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
                setTextColor(if (granted) ConsoleStyle.accent(context) else ConsoleStyle.text(context))
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(TextView(context).apply {
                text = reason
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(0, 4.dp, 0, 0)
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            if (actionLabel != null) {
                addView(MaterialButton(context, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
                    text = actionLabel
                    isAllCaps = false
                    minHeight = 44.dp
                    setOnClickListener { onAction() }
                }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                    topMargin = 10.dp
                    gravity = Gravity.END
                })
            }
        })
    }

    private fun primaryButton(resId: Int, onClick: () -> Unit) = MaterialButton(this).apply {
        text = getString(resId)
        ConsoleStyle.button(this, true)
        minHeight = 56.dp
        setOnClickListener { onClick() }
    }

    private fun outlinedButton(resId: Int, onClick: () -> Unit) =
        MaterialButton(this, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
            text = getString(resId)
            isAllCaps = false
            minHeight = 56.dp
            setOnClickListener { onClick() }
        }

    private fun borderlessButton(resId: Int, onClick: () -> Unit) =
        MaterialButton(this, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
            text = getString(resId)
            isAllCaps = false
            minHeight = 48.dp
            setOnClickListener { onClick() }
        }

    private fun backButton(): View = borderlessButton(R.string.pair_back) {
        if (stepIndex > 0) {
            stepIndex--
            renderStep()
        } else if (isReplay) {
            finish()
        }
    }.apply {
        visibility = if (stepIndex > 0 || isReplay) View.VISIBLE else View.GONE
    }

    private fun spacer() = View(this).apply {
        layoutParams = LinearLayout.LayoutParams(1, 0, 1f)
    }

    private fun wide(topMargin: Int) = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
    ).apply { this.topMargin = topMargin }

    companion object {
        private const val TAG = "OynaOnboarding"
        private const val KEY_STEP = "step"
        private const val KEY_NAME = "name"
        private const val KEY_ROLE = "role"
        const val EXTRA_REPLAY = "replay"
        const val EXTRA_START_STEP = "startStep"
        const val STEP_PERMISSIONS = 4
    }
}
