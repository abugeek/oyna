package oyna.abugeek.mobile

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.core.widget.TextViewCompat
import com.google.android.material.R as MaterialR
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.materialswitch.MaterialSwitch
import com.google.android.material.textfield.TextInputEditText
import com.google.android.material.textfield.TextInputLayout
import uniffi.oyna_core_ffi.TrustedDevice
import kotlin.math.roundToInt

/**
 * "This device" (§4): whether this phone is shared, its chosen name, and the
 * **My Devices** / **Saved** lists (Task 27 & Task 28).
 */
class ThisDevicePage(
    private val activity: ConnectActivity,
    private val onTrustedChanged: (List<TrustedDevice>) -> Unit,
) {
    private val Int.dp: Int
        get() = (this * activity.resources.displayMetrics.density).roundToInt()

    private val main = Handler(Looper.getMainLooper())
    private var myDevices: List<TrustedDevice> = emptyList()
    private var savedDevices: List<TrustedDevice> = emptyList()
    private var staleMyDevices: List<TrustedDevice> = emptyList()
    private var currentDeviceName: String = DeviceCore.deviceName(activity)
    private var loadError: String? = null
    private var root: ScrollView? = null
    private var nameText: TextView? = null
    private var shareSwitch: MaterialSwitch? = null
    private var shareStatus: TextView? = null
    private var addButton: MaterialButton? = null
    private var notice: TextView? = null
    private var shownSharing: Pair<Boolean, Boolean>? = null

    private var ticks = 0
    private val poll = object : Runnable {
        override fun run() {
            updateSharing()
            // A device added from the other side shows up here by itself (no Refresh, §3).
            if (++ticks % 3 == 0) reload()
            main.postDelayed(this, 1000)
        }
    }

    private fun string(id: Int, vararg args: Any) = activity.getString(id, *args)

    fun view(): View {
        val column = LinearLayout(activity).apply { orientation = LinearLayout.VERTICAL }
        column.addView(activity.header(activity.thisDeviceTitle()))
        val body = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(16.dp, 8.dp, 16.dp, 24.dp)
        }
        body.addView(shareCard())
        val unkeptStale = visibleStaleDevices()
        if (unkeptStale.isNotEmpty()) {
            body.addView(staleBanner(unkeptStale))
        }
        body.addView(sectionTitle(string(R.string.my_devices_title)))
        body.addView(myDevicesList())
        body.addView(caption(string(R.string.my_devices_footer)))
        body.addView(sectionTitle(string(R.string.saved_devices_title)))
        body.addView(savedDevicesList())
        body.addView(caption(string(R.string.saved_devices_footer)))
        body.addView(sectionTitle(string(R.string.host_history_title)))
        body.addView(MaterialButton(activity, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
            text = string(R.string.host_history_open)
            setOnClickListener { showHistory() }
        })
        column.addView(body)
        val scroll = ScrollView(activity).apply { addView(column) }
        root = scroll
        shownSharing = null
        main.removeCallbacks(poll)
        main.post(poll)
        return scroll
    }

    fun dispose() = main.removeCallbacks(poll)

    fun reload() {
        activity.loadDeviceLists { result ->
            val snapshot = result.getOrNull()
            val nextMy = snapshot?.myDevices ?: emptyList()
            val nextSaved = snapshot?.savedDevices ?: emptyList()
            val nextStale = snapshot?.staleMyDevices ?: emptyList()
            val nextName = snapshot?.deviceName ?: DeviceCore.deviceName(activity)
            val error = if (result.isFailure) string(R.string.trusted_load_error) else null
            fun signature(list: List<TrustedDevice>) = list.map {
                listOf(
                    it.publicKey.toList(),
                    it.name,
                    it.nickname,
                    it.kind,
                    it.askEachTime,
                    it.permissions.view,
                    it.permissions.control,
                    it.permissions.clipboard,
                    it.permissions.files,
                )
            }
            if (signature(nextMy) == signature(myDevices) &&
                signature(nextSaved) == signature(savedDevices) &&
                signature(nextStale) == signature(staleMyDevices) &&
                nextName == currentDeviceName &&
                error == loadError
            ) {
                return@loadDeviceLists
            }
            myDevices = nextMy
            savedDevices = nextSaved
            staleMyDevices = nextStale
            currentDeviceName = nextName
            loadError = error
            nameText?.text = currentDeviceName
            onTrustedChanged(myDevices + savedDevices)
            if (root?.isAttachedToWindow == true) activity.show(R.id.place_this_device)
        }
    }

    private fun visibleStaleDevices(): List<TrustedDevice> =
        staleMyDevices.filterNot { OnboardingPrefs.isStaleKept(activity, it.publicKey.toHex()) }

    private fun displayName(device: TrustedDevice): String =
        device.nickname?.takeIf { it.isNotBlank() }
            ?: device.name.ifEmpty { string(R.string.trusted_unnamed) }

    // MARK: Sharing & Device Name

    private fun shareCard(): View = MaterialCardView(activity).apply {
        radius = 20f * activity.resources.displayMetrics.density
        cardElevation = 0f
        setCardBackgroundColor(ConsoleStyle.surface(context))
        strokeWidth = 0
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(20.dp, 18.dp, 20.dp, 16.dp)
            addView(ImageView(context).apply {
                setImageResource(R.drawable.ic_place_this_device)
                imageTintList = android.content.res.ColorStateList.valueOf(ConsoleStyle.accent(context))
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, LinearLayout.LayoutParams(40.dp, 40.dp))
            nameText = TextView(context).apply {
                text = currentDeviceName
                gravity = Gravity.CENTER
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleLarge)
                setTextColor(ConsoleStyle.text(context))
                setPadding(0, 8.dp, 0, 0)
            }
            addView(nameText)
            addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                text = string(R.string.device_name_edit)
                isAllCaps = false
                minHeight = 40.dp
                setOnClickListener { promptEditThisDeviceName() }
            })
            shareStatus = TextView(context).apply {
                gravity = Gravity.CENTER
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                setTextColor(ConsoleStyle.muted(context))
                accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
            }
            addView(shareStatus)
            shareSwitch = MaterialSwitch(context).apply {
                text = string(R.string.this_device_share)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
                setTextColor(ConsoleStyle.text(context))
                minHeight = 52.dp
                setOnClickListener { if (isChecked) startSharing() else stopSharing() }
            }
            addView(shareSwitch, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 10.dp })
            addView(TextView(context).apply {
                text = string(if (touchControlEnabled()) R.string.this_device_control_on else R.string.this_device_control_off)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                setTextColor(ConsoleStyle.muted(context))
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            if (!touchControlEnabled()) addView(MaterialButton(context, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
                text = string(R.string.this_device_control_turn_on)
                isAllCaps = false
                minHeight = 40.dp
                setOnClickListener { explainTouchControl() }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                gravity = Gravity.START
                topMargin = 8.dp
            })
            addButton = MaterialButton(context).apply {
                text = string(R.string.this_device_add)
                ConsoleStyle.button(this, true)
                setOnClickListener { openAddOffer() }
            }
            addView(addButton, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 8.dp })
            notice = TextView(context).apply {
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                setTextColor(ConsoleStyle.text(context))
                setPadding(0, 8.dp, 0, 0)
                visibility = View.GONE
                accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
            }
            addView(notice)
        })
    }

    private fun promptEditThisDeviceName() {
        val layout = TextInputLayout(activity).apply {
            hint = string(R.string.onboarding_name_hint)
            setPadding(20.dp, 8.dp, 20.dp, 0)
        }
        val input = TextInputEditText(activity).apply {
            setText(currentDeviceName)
            setSingleLine()
        }
        layout.addView(input)
        val dialog = MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.device_name_edit_title)
            .setView(layout)
            .setPositiveButton(android.R.string.ok, null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()
        dialog.setOnShowListener {
            dialog.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val next = input.text?.toString()?.trim().orEmpty()
                if (next.isEmpty()) {
                    layout.error = string(R.string.onboarding_name_error)
                    return@setOnClickListener
                }
                activity.updateDeviceName(next) { ok ->
                    if (ok) {
                        currentDeviceName = next
                        nameText?.text = next
                        dialog.dismiss()
                        reload()
                    } else {
                        layout.error = string(R.string.onboarding_name_error)
                    }
                }
            }
        }
        dialog.show()
    }

    private fun updateSharing() {
        val sharing = ScreenHostService.isSharing
        val paused = sharing && ScreenHostService.isPaused
        if (shownSharing == (sharing to paused)) return
        shownSharing = sharing to paused
        shareSwitch?.isChecked = sharing
        shareStatus?.text = string(
            when {
                paused -> R.string.this_device_paused
                sharing -> R.string.this_device_shared
                else -> R.string.this_device_not_shared
            },
        )
        addButton?.visibility = if (sharing) View.VISIBLE else View.GONE
        if (!sharing) notice?.visibility = View.GONE
    }

    /** Explained first, then Android's own question (§3: shown once, at the moment it is needed). */
    private fun startSharing() {
        shareSwitch?.isChecked = false
        MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.this_device_share_title)
            .setMessage(R.string.this_device_share_explain)
            .setPositiveButton(R.string.this_device_share_continue) { _, _ -> askPermissionsThenCapture() }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun askPermissionsThenCapture() {
        val missing = buildList {
            if (Build.VERSION.SDK_INT >= 33) add(Manifest.permission.POST_NOTIFICATIONS)
            add(Manifest.permission.RECORD_AUDIO)
        }.filter { activity.checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isEmpty()) requestCapture() else activity.permissionLauncher.launch(missing.toTypedArray())
    }

    fun onPermissionsResult(allGranted: Boolean) {
        if (!allGranted) show(string(R.string.this_device_permissions_denied))
        requestCapture()
    }

    private fun requestCapture() {
        val manager = activity.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        activity.captureLauncher.launch(manager.createScreenCaptureIntent())
    }

    fun onCaptureResult(resultCode: Int, data: Intent?) {
        if (resultCode != Activity.RESULT_OK || data == null) {
            show(string(R.string.this_device_capture_denied))
            return
        }
        activity.startForegroundService(
            Intent(activity, ScreenHostService::class.java)
                .putExtra(ScreenHostService.EXTRA_RESULT_CODE, resultCode)
                .putExtra(ScreenHostService.EXTRA_RESULT_DATA, data),
        )
    }

    /** F10: stopping is never behind a confirmation. */
    private fun stopSharing() {
        activity.startService(Intent(activity, ScreenHostService::class.java).setAction(ScreenHostService.ACTION_STOP))
    }

    /** Opens a two-minute window in which another device can add this one (F2). */
    private fun openAddOffer() {
        Thread({
            val opened = runCatching {
                DeviceCore.get(activity).openPairingOffer()
            }.onFailure { Log.w(TAG, "pairing offer failed", it) }.isSuccess
            main.post {
                show(if (opened) string(R.string.this_device_add_ready, currentDeviceName) else string(R.string.this_device_add_failed))
            }
        }, "oyna-offer").start()
    }

    private fun touchControlEnabled(): Boolean =
        Settings.Secure.getString(activity.contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES)
            ?.contains("${activity.packageName}/${RemoteInputService::class.java.name}") == true

    private fun explainTouchControl() {
        MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.this_device_control_turn_on)
            .setMessage(R.string.this_device_control_explain)
            .setPositiveButton(R.string.this_device_share_continue) { _, _ ->
                activity.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun show(message: String) {
        notice?.text = message
        notice?.visibility = View.VISIBLE
    }

    // MARK: 90-day stale review banner

    private fun staleBanner(stale: List<TrustedDevice>): View = MaterialCardView(activity).apply {
        radius = 16f * activity.resources.displayMetrics.density
        cardElevation = 0f
        setCardBackgroundColor(ConsoleStyle.surface(context))
        strokeWidth = 1.dp
        strokeColor = 0xFFE08A00.toInt()
        layoutParams = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
        ).apply { topMargin = 16.dp }
        val names = stale.joinToString(", ") { displayName(it) }
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(16.dp, 14.dp, 16.dp, 10.dp)
            addView(TextView(context).apply {
                text = string(R.string.stale_review_message, names)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                setTextColor(ConsoleStyle.text(context))
            })
            addView(LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.END
                setPadding(0, 8.dp, 0, 0)
                addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                    text = string(R.string.stale_keep)
                    isAllCaps = false
                    setOnClickListener {
                        OnboardingPrefs.keepStaleKeys(activity, stale.map { it.publicKey.toHex() })
                        activity.show(R.id.place_this_device)
                    }
                })
                addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                    text = string(R.string.trusted_remove)
                    isAllCaps = false
                    setTextColor(ConsoleStyle.error(activity))
                    setOnClickListener {
                        if (stale.size == 1) {
                            confirmRemoveMyDevice(stale.first(), displayName(stale.first()))
                        } else {
                            confirmRemoveStaleDevices(stale, names)
                        }
                    }
                })
            })
        })
    }

    private fun confirmRemoveStaleDevices(stale: List<TrustedDevice>, names: String) {
        MaterialAlertDialogBuilder(activity)
            .setTitle(string(R.string.trusted_remove_confirm, names))
            .setMessage(R.string.my_device_remove_confirm_message)
            .setPositiveButton(R.string.trusted_remove) { _, _ ->
                activity.revokeAll(stale) { ok ->
                    if (!ok) Toast.makeText(activity, R.string.trusted_remove_error, Toast.LENGTH_LONG).show()
                    reload()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    // MARK: My Devices & Saved lists

    private fun myDevicesList(): View = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        background = android.graphics.drawable.GradientDrawable().apply {
            cornerRadius = 16f * activity.resources.displayMetrics.density
            setColor(ConsoleStyle.surface(context))
        }
        if (myDevices.isEmpty()) {
            addView(TextView(context).apply {
                text = loadError ?: string(R.string.my_devices_empty)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(16.dp, 16.dp, 16.dp, 16.dp)
            })
        }
        myDevices.forEachIndexed { index, device ->
            if (index > 0) addView(rowDivider())
            addView(myDeviceRow(device))
        }
    }

    private fun myDeviceRow(device: TrustedDevice): View = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(16.dp, 12.dp, 16.dp, 10.dp)
        val shown = displayName(device)
        val permSummary = string(if (device.permissions.control) R.string.trusted_can_control else R.string.trusted_can_view)
        val subtitle = if (!device.nickname.isNullOrBlank() && device.name.isNotBlank() && device.nickname != device.name) {
            "${device.name} · $permSummary"
        } else {
            permSummary
        }
        addView(TextView(context).apply {
            text = shown
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
            setTextColor(ConsoleStyle.text(context))
        })
        addView(TextView(context).apply {
            text = subtitle
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
            setTextColor(ConsoleStyle.muted(context))
            setPadding(0, 2.dp, 0, 0)
        })
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
            setPadding(0, 6.dp, 0, 0)
            addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                text = string(R.string.device_rename_local)
                isAllCaps = false
                minHeight = 40.dp
                setOnClickListener { promptEditNickname(device, shown) }
            })
            addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                text = string(R.string.trusted_remove)
                isAllCaps = false
                minHeight = 40.dp
                setTextColor(ConsoleStyle.error(activity))
                contentDescription = string(R.string.trusted_remove_description, shown)
                setOnClickListener { confirmRemoveMyDevice(device, shown) }
            })
        })
    }

    private fun savedDevicesList(): View = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        background = android.graphics.drawable.GradientDrawable().apply {
            cornerRadius = 16f * activity.resources.displayMetrics.density
            setColor(ConsoleStyle.surface(context))
        }
        if (savedDevices.isEmpty()) {
            addView(TextView(context).apply {
                text = loadError ?: string(R.string.saved_devices_empty)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(16.dp, 16.dp, 16.dp, 16.dp)
            })
        }
        savedDevices.forEachIndexed { index, device ->
            if (index > 0) addView(rowDivider())
            addView(savedDeviceRow(device))
        }
    }

    private fun rowDivider(): View = View(activity).apply {
        setBackgroundColor(ConsoleStyle.muted(context) and 0x22FFFFFF)
        layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 1).apply {
            setMargins(16.dp, 0, 16.dp, 0)
        }
    }

    private fun savedDeviceRow(device: TrustedDevice): View = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(16.dp, 14.dp, 16.dp, 12.dp)
        val shown = displayName(device)
        addView(TextView(context).apply {
            text = shown
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
            setTextColor(ConsoleStyle.text(context))
        })
        if (!device.nickname.isNullOrBlank() && device.name.isNotBlank() && device.nickname != device.name) {
            addView(TextView(context).apply {
                text = device.name
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(0, 2.dp, 0, 0)
            })
        }

        addView(MaterialSwitch(context).apply {
            text = string(R.string.saved_ask_each_time)
            isChecked = device.askEachTime
            setTextColor(ConsoleStyle.text(context))
            setOnCheckedChangeListener { _, checked ->
                activity.setAskEachTime(device, checked) { ok ->
                    if (!ok) Toast.makeText(activity, R.string.saved_update_error, Toast.LENGTH_SHORT).show()
                    reload()
                }
            }
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 8.dp })
        addView(MaterialSwitch(context).apply {
            text = string(R.string.saved_perm_clipboard)
            isChecked = device.permissions.clipboard
            setTextColor(ConsoleStyle.text(context))
            setOnCheckedChangeListener { _, checked ->
                activity.setDevicePermissions(device, device.permissions.copy(clipboard = checked)) { ok ->
                    if (!ok) Toast.makeText(activity, R.string.saved_update_error, Toast.LENGTH_SHORT).show()
                    reload()
                }
            }
        })
        addView(MaterialSwitch(context).apply {
            text = string(R.string.saved_perm_files)
            isChecked = device.permissions.files
            setTextColor(ConsoleStyle.text(context))
            setOnCheckedChangeListener { _, checked ->
                activity.setDevicePermissions(device, device.permissions.copy(files = checked)) { ok ->
                    if (!ok) Toast.makeText(activity, R.string.saved_update_error, Toast.LENGTH_SHORT).show()
                    reload()
                }
            }
        })
        addView(MaterialButton(context, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
            text = string(R.string.saved_make_mine)
            isAllCaps = false
            setOnClickListener { confirmPromoteToMine(device, shown) }
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 8.dp })
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
            setPadding(0, 4.dp, 0, 0)
            addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                text = string(R.string.device_rename_local)
                isAllCaps = false
                minHeight = 40.dp
                setOnClickListener { promptEditNickname(device, shown) }
            })
            addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                text = string(R.string.trusted_remove)
                isAllCaps = false
                minHeight = 40.dp
                setTextColor(ConsoleStyle.error(activity))
                contentDescription = string(R.string.trusted_remove_description, shown)
                setOnClickListener { confirmRemoveSavedDevice(device, shown) }
            })
        })
    }

    private fun promptEditNickname(device: TrustedDevice, shown: String) {
        val layout = TextInputLayout(activity).apply {
            hint = string(R.string.device_rename_local_hint, device.name)
            setPadding(20.dp, 8.dp, 20.dp, 0)
        }
        val input = TextInputEditText(activity).apply {
            setText(device.nickname.orEmpty())
            setSingleLine()
        }
        layout.addView(input)
        MaterialAlertDialogBuilder(activity)
            .setTitle(string(R.string.device_rename_local_title, shown))
            .setView(layout)
            .setPositiveButton(android.R.string.ok) { _, _ ->
                val next = input.text?.toString()?.trim()?.takeIf { it.isNotEmpty() }
                activity.setDeviceNickname(device, next) { ok ->
                    if (!ok) Toast.makeText(activity, R.string.saved_update_error, Toast.LENGTH_SHORT).show()
                    reload()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun confirmPromoteToMine(device: TrustedDevice, name: String) {
        MaterialAlertDialogBuilder(activity)
            .setTitle(string(R.string.saved_make_mine_confirm_title, name))
            .setMessage(R.string.pair_my_own_device_hint)
            .setPositiveButton(R.string.saved_make_mine) { _, _ ->
                activity.promoteToMine(device) { ok ->
                    if (!ok) {
                        Toast.makeText(activity, R.string.saved_make_mine_error, Toast.LENGTH_LONG).show()
                    }
                    reload()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun confirmRemoveMyDevice(device: TrustedDevice, name: String) {
        MaterialAlertDialogBuilder(activity)
            .setTitle(string(R.string.trusted_remove_confirm, name))
            .setMessage(R.string.my_device_remove_confirm_message)
            .setPositiveButton(R.string.trusted_remove) { _, _ ->
                activity.revoke(device) { removed ->
                    if (!removed) {
                        Toast.makeText(activity, R.string.trusted_remove_error, Toast.LENGTH_LONG).show()
                    }
                    reload()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun confirmRemoveSavedDevice(device: TrustedDevice, name: String) {
        MaterialAlertDialogBuilder(activity)
            .setTitle(string(R.string.trusted_remove_confirm, name))
            .setMessage(R.string.saved_devices_footer)
            .setPositiveButton(R.string.trusted_remove) { _, _ ->
                activity.removeSavedDevice(device) { removed ->
                    if (!removed) {
                        Toast.makeText(activity, R.string.trusted_remove_error, Toast.LENGTH_LONG).show()
                    }
                    reload()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    /** Who was on this screen, newest first: name, when, how long, and whether they controlled it. */
    private fun showHistory() {
        val entries = HostSessionHistory.entries(activity)
        val builder = MaterialAlertDialogBuilder(activity).setTitle(R.string.host_history_title)
        if (entries.isEmpty()) {
            builder.setMessage(R.string.host_history_empty)
        } else {
            val lines = entries.map { entry ->
                val started = android.text.format.DateUtils.formatDateTime(
                    activity,
                    entry.startedAt.toLong() * 1000,
                    android.text.format.DateUtils.FORMAT_SHOW_DATE or
                        android.text.format.DateUtils.FORMAT_SHOW_TIME or
                        android.text.format.DateUtils.FORMAT_ABBREV_MONTH,
                )
                val how = string(if (entry.control) R.string.host_history_control else R.string.host_history_watch)
                val ended = entry.endedAt
                val length = if (ended != null) {
                    val minutes = maxOf(1L, (ended.toLong() - entry.startedAt.toLong()).coerceAtLeast(0) / 60)
                    activity.resources.getQuantityString(R.plurals.host_history_minutes, minutes.toInt(), minutes.toInt())
                } else {
                    string(R.string.host_history_no_end)
                }
                "${entry.peer}\n$started · $how · $length"
            }
            builder.setItems(lines.toTypedArray(), null)
            builder.setNeutralButton(R.string.host_history_clear) { _, _ ->
                MaterialAlertDialogBuilder(activity)
                    .setTitle(R.string.host_history_clear_title)
                    .setMessage(R.string.host_history_clear_message)
                    .setPositiveButton(R.string.host_history_clear_confirm) { _, _ ->
                        HostSessionHistory.clear(activity)
                    }
                    .setNegativeButton(android.R.string.cancel, null)
                    .show()
            }
        }
        builder.setPositiveButton(android.R.string.ok, null).show()
    }

    private fun sectionTitle(text: String) = TextView(activity).apply {
        this.text = text
        TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleSmall)
        setTextColor(ConsoleStyle.muted(context))
        setPadding(4.dp, 24.dp, 0, 8.dp)
        isAccessibilityHeading = true
    }

    private fun caption(text: String) = TextView(activity).apply {
        this.text = text
        TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
        setTextColor(ConsoleStyle.muted(context))
        setPadding(4.dp, 8.dp, 4.dp, 0)
    }

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }

    companion object {
        private const val TAG = "OynaThisDevice"

        /** The name other devices see: chosen name from core, or friendly guess. */
        fun deviceName(context: Context): String = DeviceCore.deviceName(context)
    }
}
