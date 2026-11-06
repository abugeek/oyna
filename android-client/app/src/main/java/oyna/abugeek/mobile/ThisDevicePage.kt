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
import androidx.core.widget.TextViewCompat
import com.google.android.material.R as MaterialR
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.materialswitch.MaterialSwitch
import uniffi.oyna_core_ffi.TrustedDevice
import kotlin.math.roundToInt

/**
 * "This device" (§4): whether this phone is shared, with whom, and one switch.
 * Sharing itself runs in [ScreenHostService]; the detailed host options stay in
 * [HostActivity], reachable from Settings with technical details on.
 */
class ThisDevicePage(
    private val activity: ConnectActivity,
    private val onTrustedChanged: (List<TrustedDevice>) -> Unit,
) {
    private val Int.dp: Int
        get() = (this * activity.resources.displayMetrics.density).roundToInt()

    private val main = Handler(Looper.getMainLooper())
    private var trusted: List<TrustedDevice> = emptyList()
    private var loadError: String? = null
    private var root: ScrollView? = null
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
        body.addView(sectionTitle(string(R.string.trusted_title)))
        body.addView(trustedList())
        body.addView(caption(string(R.string.trusted_footer)))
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
        activity.loadTrusted { result ->
            val loaded = result.getOrDefault(emptyList())
            val error = if (result.isFailure) string(R.string.trusted_load_error) else null
            fun keys(list: List<TrustedDevice>) = list.map { it.publicKey.toList() to it.name }
            if (keys(loaded) == keys(trusted) && error == loadError) return@loadTrusted
            trusted = loaded
            loadError = error
            onTrustedChanged(trusted)
            if (root?.isAttachedToWindow == true) activity.show(R.id.place_this_device)
        }
    }

    // MARK: Sharing

    private fun shareCard(): View = MaterialCardView(activity).apply {
        radius = 20f * activity.resources.displayMetrics.density
        cardElevation = 0f
        setCardBackgroundColor(ConsoleStyle.surface(context))
        strokeWidth = 0
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(20.dp, 20.dp, 20.dp, 16.dp)
            addView(ImageView(context).apply {
                setImageResource(R.drawable.ic_place_this_device)
                imageTintList = android.content.res.ColorStateList.valueOf(ConsoleStyle.accent(context))
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, LinearLayout.LayoutParams(48.dp, 48.dp))
            addView(TextView(context).apply {
                text = deviceName(activity)
                gravity = Gravity.CENTER
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleLarge)
                setTextColor(ConsoleStyle.text(context))
                setPadding(0, 8.dp, 0, 4.dp)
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
                minHeight = 56.dp
                setOnClickListener { if (isChecked) startSharing() else stopSharing() }
            }
            addView(shareSwitch, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 12.dp })
            addView(TextView(context).apply {
                text = string(if (touchControlEnabled()) R.string.this_device_control_on else R.string.this_device_control_off)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                setTextColor(ConsoleStyle.muted(context))
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            if (!touchControlEnabled()) addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                text = string(R.string.this_device_control_turn_on)
                isAllCaps = false
                setOnClickListener { explainTouchControl() }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { gravity = Gravity.START })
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
        val room = activity.getSharedPreferences(HostActivity.PREFS, Context.MODE_PRIVATE).getBoolean(HostActivity.KEY_ROOM_MODE, false)
        Thread({
            val opened = runCatching {
                (if (room) DeviceCore.getRoom(activity) else DeviceCore.get(activity)).openPairingOffer()
            }.onFailure { Log.w(TAG, "pairing offer failed", it) }.isSuccess
            main.post {
                show(if (opened) string(R.string.this_device_add_ready, deviceName(activity)) else string(R.string.this_device_add_failed))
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

    // MARK: Trusted devices

    private fun trustedList(): View = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        background = android.graphics.drawable.GradientDrawable().apply {
            cornerRadius = 16f * activity.resources.displayMetrics.density
            setColor(ConsoleStyle.surface(context))
        }
        if (trusted.isEmpty()) {
            addView(TextView(context).apply {
                text = loadError ?: string(R.string.trusted_empty)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(16.dp, 16.dp, 16.dp, 16.dp)
            })
        }
        trusted.forEach { device -> addView(trustedRow(device)) }
    }

    private fun trustedRow(device: TrustedDevice): View = LinearLayout(activity).apply {
        gravity = Gravity.CENTER_VERTICAL
        setPadding(16.dp, 8.dp, 4.dp, 8.dp)
        minimumHeight = 56.dp
        val name = device.name.ifEmpty { string(R.string.trusted_unnamed) }
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            addView(TextView(context).apply {
                text = name
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyLarge)
                setTextColor(ConsoleStyle.text(context))
            })
            addView(TextView(context).apply {
                text = string(if (device.permissions.control) R.string.trusted_can_control else R.string.trusted_can_view)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                setTextColor(ConsoleStyle.muted(context))
            })
        }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
            text = string(R.string.trusted_remove)
            isAllCaps = false
            contentDescription = string(R.string.trusted_remove_description, name)
            setOnClickListener { confirmRemove(device, name) }
        })
    }

    private fun confirmRemove(device: TrustedDevice, name: String) {
        MaterialAlertDialogBuilder(activity)
            .setTitle(string(R.string.trusted_remove_confirm, name))
            .setMessage(R.string.trusted_footer)
            .setPositiveButton(R.string.trusted_remove) { _, _ ->
                activity.revoke(device) { removed ->
                    if (!removed) {
                        android.widget.Toast.makeText(activity, R.string.trusted_remove_error, android.widget.Toast.LENGTH_LONG).show()
                    }
                    reload()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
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

    companion object {
        private const val TAG = "OynaThisDevice"

        /** The name other devices see: the core and [ScreenHostService] both use the model name. */
        @Suppress("UNUSED_PARAMETER")
        fun deviceName(context: Context): String = Build.MODEL ?: "Android"
    }
}
