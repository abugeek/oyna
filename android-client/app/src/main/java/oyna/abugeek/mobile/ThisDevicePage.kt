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
import android.widget.Toast
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import uniffi.oyna_core_ffi.TrustedDevice

/**
 * "This device" (§4): whether this phone is shared, its chosen name, and the
 * **My Devices** / **Saved** lists (Task 27 & Task 28).
 */
class ThisDevicePage(
    private val activity: ConnectActivity,
    private val onTrustedChanged: (List<TrustedDevice>) -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private var myDevices by mutableStateOf(emptyList<TrustedDevice>())
    private var savedDevices by mutableStateOf(emptyList<TrustedDevice>())
    private var staleMyDevices by mutableStateOf(emptyList<TrustedDevice>())
    private var currentDeviceName by mutableStateOf(DeviceCore.deviceName(activity))
    private var loadError by mutableStateOf<String?>(null)
    private var notice by mutableStateOf<String?>(null)

    private fun string(id: Int, vararg args: Any) = activity.getString(id, *args)

    @Composable
    fun Screen() {
        var sharing by remember { mutableStateOf(ScreenHostService.isSharing) }
        var paused by remember { mutableStateOf(ScreenHostService.isPaused) }
        var control by remember { mutableStateOf(touchControlEnabled()) }
        LaunchedEffect(Unit) {
            var ticks = 0
            while (true) {
                if (sharing && !ScreenHostService.isSharing) notice = null
                sharing = ScreenHostService.isSharing
                paused = sharing && ScreenHostService.isPaused
                control = touchControlEnabled()
                if (ticks++ % 3 == 0) reload()
                kotlinx.coroutines.delay(1000)
            }
        }
        Form {
            Card(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Heading(currentDeviceName)
                    TextButton({ activity.editName { reload() } }) { Text(string(R.string.device_name_edit)) }
                    val status = when {
                        paused -> R.string.this_device_paused
                        sharing -> R.string.this_device_shared
                        else -> R.string.this_device_not_shared
                    }
                    Option(string(R.string.this_device_share), sharing, string(status)) {
                        if (it) startSharing() else stopSharing()
                    }
                    Text(string(if (control) R.string.this_device_control_on else R.string.this_device_control_off))
                    if (!control) Action(R.string.this_device_control_turn_on) { explainTouchControl() }
                    if (sharing) Action(R.string.this_device_add, true) { openAddOffer() }
                    notice?.let { Text(it, Modifier.semantics { liveRegion = LiveRegionMode.Polite }) }
                }
            }
            val stale = visibleStaleDevices()
            if (stale.isNotEmpty()) {
                val names = stale.joinToString(", ") { displayName(it) }
                Text(string(R.string.stale_review_message, names))
                Action(R.string.stale_keep) {
                    OnboardingPrefs.keepStaleKeys(activity, stale.map { it.publicKey.toHex() })
                    staleMyDevices = emptyList()
                }
                Action(R.string.trusted_remove) {
                    if (stale.size == 1) confirmRemoveMyDevice(stale.first(), names)
                    else confirmRemoveStaleDevices(stale, names)
                }
            }
            Section(R.string.my_devices_title)
            if (myDevices.isEmpty()) Text(loadError ?: string(R.string.my_devices_empty))
            myDevices.forEach { Device(it, false) }
            Text(string(R.string.my_devices_footer), style = MaterialTheme.typography.bodySmall)
            Section(R.string.saved_devices_title)
            if (savedDevices.isEmpty()) Text(loadError ?: string(R.string.saved_devices_empty))
            savedDevices.forEach { Device(it, true) }
            Text(string(R.string.saved_devices_footer), style = MaterialTheme.typography.bodySmall)
            Section(R.string.host_history_title)
            Action(R.string.host_history_open) { showHistory() }
        }
    }

    @Composable
    private fun Device(device: TrustedDevice, saved: Boolean) {
        val shown = displayName(device)
        fun updated(ok: Boolean) {
            if (!ok) Toast.makeText(activity, R.string.saved_update_error, Toast.LENGTH_SHORT).show()
            reload()
        }
        Card(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp)) {
                Text(shown, style = MaterialTheme.typography.titleMedium)
                if (device.name.isNotBlank() && shown != device.name) Text(device.name)
                if (saved) {
                    Option(string(R.string.saved_ask_each_time), device.askEachTime) {
                        activity.setAskEachTime(device, it, ::updated)
                    }
                    Option(string(R.string.saved_perm_clipboard), device.permissions.clipboard) {
                        activity.setDevicePermissions(device, device.permissions.copy(clipboard = it), ::updated)
                    }
                    Option(string(R.string.saved_perm_files), device.permissions.files) {
                        activity.setDevicePermissions(device, device.permissions.copy(files = it), ::updated)
                    }
                    Action(R.string.saved_make_mine) { confirmPromoteToMine(device, shown) }
                } else Text(string(if (device.permissions.control) R.string.trusted_can_control else R.string.trusted_can_view))
                TextButton({ promptEditNickname(device, shown) }) { Text(string(R.string.device_rename_local)) }
                TextButton({
                    if (saved) confirmRemoveSavedDevice(device, shown) else confirmRemoveMyDevice(device, shown)
                }, Modifier.semantics { contentDescription = string(R.string.trusted_remove_description, shown) }) {
                    Text(string(R.string.trusted_remove), color = MaterialTheme.colorScheme.error)
                }
            }
        }
    }

    fun dispose() = main.removeCallbacksAndMessages(null)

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
            onTrustedChanged(myDevices + savedDevices)
        }
    }

    private fun visibleStaleDevices(): List<TrustedDevice> =
        staleMyDevices.filterNot { OnboardingPrefs.isStaleKept(activity, it.publicKey.toHex()) }

    private fun displayName(device: TrustedDevice): String =
        device.nickname?.takeIf { it.isNotBlank() }
            ?: device.name.ifEmpty { string(R.string.trusted_unnamed) }

    // MARK: Sharing & Device Name

    /** Explained first, then Android's own question (§3: shown once, at the moment it is needed). */
    private fun startSharing() {
        OynaDialog(activity)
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
        OynaDialog(activity)
            .setTitle(R.string.this_device_control_turn_on)
            .setMessage(R.string.this_device_control_explain)
            .setPositiveButton(R.string.this_device_share_continue) { _, _ ->
                activity.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun show(message: String) {
        notice = message
    }

    private fun confirmRemoveStaleDevices(stale: List<TrustedDevice>, names: String) {
        OynaDialog(activity)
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

    private fun promptEditNickname(device: TrustedDevice, shown: String) {
        val input = FormField(device.nickname.orEmpty())
        OynaDialog(activity)
            .setTitle(string(R.string.device_rename_local_title, shown))
            .content { input.Input(string(R.string.device_rename_local_hint, device.name)) }
            .setPositiveButton(android.R.string.ok) { _, _ ->
                val next = input.value.trim().takeIf { it.isNotEmpty() }
                activity.setDeviceNickname(device, next) { ok ->
                    if (!ok) Toast.makeText(activity, R.string.saved_update_error, Toast.LENGTH_SHORT).show()
                    reload()
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun confirmPromoteToMine(device: TrustedDevice, name: String) {
        OynaDialog(activity)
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
        OynaDialog(activity)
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
        OynaDialog(activity)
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
        val builder = OynaDialog(activity).setTitle(R.string.host_history_title)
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
                OynaDialog(activity)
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

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }

    companion object {
        private const val TAG = "OynaThisDevice"

        /** The name other devices see: chosen name from core, or friendly guess. */
        fun deviceName(context: Context): String = DeviceCore.deviceName(context)
    }
}
