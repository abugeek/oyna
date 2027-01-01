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
 * "This phone" (§4): the share switch, who is watching now, the **My Devices** /
 * **Saved** lists with what each may do, and recent sessions.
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

    private val receivingLabels = listOf(R.string.drop_receiving_known, R.string.drop_receiving_off)

    private fun string(id: Int, vararg args: Any) = activity.getString(id, *args)

    @Composable
    fun Screen() {
        var sharing by remember { mutableStateOf(ScreenHostService.isSharing) }
        var paused by remember { mutableStateOf(ScreenHostService.isPaused) }
        var watching by remember { mutableStateOf(ScreenHostService.viewerName) }
        var control by remember { mutableStateOf(touchControlEnabled()) }
        LaunchedEffect(Unit) {
            var ticks = 0
            while (true) {
                if (sharing && !ScreenHostService.isSharing) notice = null
                sharing = ScreenHostService.isSharing
                paused = sharing && ScreenHostService.isPaused
                watching = ScreenHostService.viewerName
                control = touchControlEnabled()
                if (ticks++ % 3 == 0) reload()
                kotlinx.coroutines.delay(1000)
            }
        }
        Form {
            RowGroup {
                val status = when {
                    paused -> R.string.this_device_paused
                    sharing -> R.string.this_device_shared
                    else -> R.string.this_device_not_shared
                }
                RowSwitch(string(R.string.this_device_share), sharing, string(status)) {
                    if (it) startSharing() else stopSharing()
                }
                if (!sharing && Build.VERSION.SDK_INT >= 34) {
                    RowItem(string(R.string.sharebox_choose), string(R.string.sharebox_android)) {
                        PhoneDrop.screenFor = null
                        val manager = activity.getSystemService(MediaProjectionManager::class.java)
                        PhoneDrop.picking = true
                        activity.appCaptureLauncher.launch(manager.createScreenCaptureIntent())
                    }
                }
                if (!control) RowItem(string(R.string.this_device_control_turn_on), string(R.string.this_device_control_off)) {
                    explainTouchControl()
                }
            }
            RowGroup {
                RowItem(string(R.string.drop_receiving), string(R.string.drop_receiving_hint), string(receivingLabels[if (PhoneDrop.receives) 0 else 1])) {
                    OynaDialog(activity).setTitle(R.string.drop_receiving)
                        .setSingleChoiceItems(receivingLabels.map { string(it) }.toTypedArray(), if (PhoneDrop.receives) 0 else 1) { _, index ->
                            PhoneDrop.receive(index == 0)
                        }
                        .setNegativeButton(android.R.string.cancel, null)
                        .show()
                }
            }
            notice?.let { Text(it, Modifier.semantics { liveRegion = LiveRegionMode.Polite }) }
            if (sharing && (watching != null || paused)) {
                Section(R.string.watching_now)
                RowGroup {
                    RowItem(
                        watching ?: string(R.string.watching_no_one),
                        watching?.let { string(if (control && ScreenHostService.viewerControls) R.string.access_control else R.string.watch_only) },
                    )
                    // On their own line: with longer words they would push the name out.
                    Row(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceContainerHighest)
                        .padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        FilledTonalButton({ tellHost(if (paused) ScreenHostService.ACTION_RESUME else ScreenHostService.ACTION_PAUSE) },
                            Modifier.weight(1f)) {
                            Text(string(if (paused) R.string.sharing_resume else R.string.sharing_pause))
                        }
                        FilledTonalButton(::stopSharing, Modifier.weight(1f)) {
                            Text(string(R.string.sharing_stop), color = MaterialTheme.colorScheme.error)
                        }
                    }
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
                    if (stale.size == 1) confirmRemove(stale.first())
                    else confirmRemoveStaleDevices(stale, names)
                }
            }
            Devices(R.string.my_devices_title, myDevices, R.string.my_devices_empty)
            Devices(R.string.saved_devices_title, savedDevices, R.string.saved_devices_empty)
            RowGroup { RowItem(string(R.string.host_history_title)) { showHistory() } }
        }
    }

    @Composable
    private fun Devices(title: Int, devices: List<TrustedDevice>, empty: Int) {
        Section(title)
        if (devices.isEmpty()) Text(loadError ?: string(empty))
        else RowGroup { devices.forEach { RowItem(displayName(it), accessSummary(it)) { showAccess(it) } } }
    }

    /** "Can control · Clipboard · Files", or that a Saved device asks first. */
    private fun accessSummary(device: TrustedDevice): String = listOfNotNull(
        if (isSaved(device) && device.askEachTime) R.string.access_asks else null,
        if (device.permissions.control) R.string.access_control else R.string.watch_only,
        if (device.permissions.clipboard) R.string.saved_perm_clipboard else null,
        if (device.permissions.files) R.string.saved_perm_files else null,
    ).joinToString(" · ") { string(it) }

    private fun isSaved(device: TrustedDevice) = device.kind != uniffi.oyna_core_ffi.DeviceKind.PERSONAL

    /** What one device may do here. Opened from This phone and from the device's ⋯ on Devices. */
    fun showAccess(opened: TrustedDevice) {
        val dialog = OynaDialog(activity).setTitle(displayName(opened))
        fun updated(ok: Boolean) {
            if (!ok) Toast.makeText(activity, R.string.saved_update_error, Toast.LENGTH_SHORT).show()
            reload()
        }
        dialog.content {
            val device = (myDevices + savedDevices).firstOrNull { it.publicKey.contentEquals(opened.publicKey) } ?: opened
            if (displayName(device) != device.name && device.name.isNotBlank()) Text(device.name)
            Text(string(if (device.permissions.control) R.string.trusted_can_control else R.string.trusted_can_view))
            if (isSaved(device)) {
                Option(string(R.string.saved_ask_each_time), device.askEachTime) {
                    activity.setAskEachTime(device, it, ::updated)
                }
                Option(string(R.string.saved_perm_clipboard), device.permissions.clipboard) {
                    activity.setDevicePermissions(device, device.permissions.copy(clipboard = it), ::updated)
                }
                Option(string(R.string.saved_perm_files), device.permissions.files) {
                    activity.setDevicePermissions(device, device.permissions.copy(files = it), ::updated)
                }
                Action(R.string.saved_make_mine) { confirmPromoteToMine(device, displayName(device)) }
            } else {
                Text(string(R.string.my_devices_footer))
                val core = DeviceCore.opened()
                var enabled by remember(device.publicKey.toList()) {
                    mutableStateOf(runCatching { core?.universalClipboard(device.publicKey) }.getOrNull())
                }
                Option(string(R.string.copy_universal), enabled == true, string(R.string.copy_help), enabled != null) { on ->
                    val ok = runCatching { requireNotNull(core).setUniversalClipboard(device.publicKey, on) }.isSuccess
                    if (ok) {
                        enabled = on
                        UniversalClipboard.peers()
                    }
                    updated(ok)
                }
            }
            Action(R.string.card_rename) { dialog.dismiss(); rename(device) }
            Action(R.string.card_remove_device) { dialog.dismiss(); confirmRemove(device) }
        }.setPositiveButton(R.string.close, null).show()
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
        PhoneDrop.screenFor = null
        OynaDialog(activity)
            .setTitle(R.string.this_device_share_title)
            .setMessage(R.string.this_device_share_explain)
            .setPositiveButton(R.string.this_device_share_continue) { _, _ -> askPermissionsThenCapture() }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    /** Shares this phone if it isn't yet, and asks [device] to open it. */
    internal fun showOn(device: DropDevice) {
        if (ScreenHostService.isSharing) return PhoneDrop.show(device, started = false)
        PhoneDrop.screenFor = device
        askPermissionsThenCapture()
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
        PhoneDrop.picking = true
        val intent = if (Build.VERSION.SDK_INT >= 34) manager.createScreenCaptureIntent(
            android.media.projection.MediaProjectionConfig.createConfigForDefaultDisplay()
        ) else manager.createScreenCaptureIntent()
        activity.captureLauncher.launch(intent)
    }

    fun onCaptureResult(resultCode: Int, data: Intent?, systemSelection: Boolean = false) {
        PhoneDrop.picking = false
        val device = PhoneDrop.screenFor
        PhoneDrop.screenFor = null
        if (resultCode != Activity.RESULT_OK || data == null) {
            // This page is not in front when a device's card asked.
            if (device == null) show(string(R.string.this_device_capture_denied))
            else Toast.makeText(activity, R.string.this_device_capture_denied, Toast.LENGTH_LONG).show()
            return
        }
        activity.startForegroundService(
            Intent(activity, ScreenHostService::class.java)
                .putExtra("systemSelection", systemSelection)
                .putExtra(ScreenHostService.EXTRA_RESULT_CODE, resultCode)
                .putExtra(ScreenHostService.EXTRA_RESULT_DATA, data),
        )
        // The other person needs longer to say yes than the service to start.
        if (device != null) PhoneDrop.show(device, started = true)
    }

    /** F10: stopping is never behind a confirmation. */
    private fun stopSharing() = tellHost(ScreenHostService.ACTION_STOP)

    private fun tellHost(action: String) {
        activity.startService(Intent(activity, ScreenHostService::class.java).setAction(action))
    }

    /**
     * Opens a two-minute window in which another device can add this one (F2);
     * both screens then show the same code. Only a phone that is shared can be found.
     */
    fun showMyCode() {
        if (!ScreenHostService.isSharing) return show(string(R.string.add_show_code_share_first))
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

    fun rename(device: TrustedDevice) {
        val shown = displayName(device)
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

    fun confirmRemove(device: TrustedDevice, onRemoved: () -> Unit = {}) {
        val saved = isSaved(device)
        fun done(removed: Boolean) {
            if (removed) onRemoved()
            else Toast.makeText(activity, R.string.trusted_remove_error, Toast.LENGTH_LONG).show()
            reload()
        }
        OynaDialog(activity)
            .setTitle(string(R.string.trusted_remove_confirm, displayName(device)))
            .setMessage(if (saved) R.string.trusted_footer else R.string.my_device_remove_confirm_message)
            .setPositiveButton(R.string.trusted_remove) { _, _ ->
                if (saved) activity.removeSavedDevice(device, ::done) else activity.revoke(device, ::done)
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
