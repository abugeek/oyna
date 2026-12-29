package oyna.abugeek.mobile

import android.app.Activity
import android.app.AlertDialog
import android.app.KeyguardManager
import android.media.AudioManager
import android.view.KeyEvent
import android.widget.Toast
import uniffi.oyna_core_ffi.Platform

internal object QuickActions {
    private val labels = intArrayOf(R.string.quick_quick, R.string.quick_a1, R.string.quick_a2,
        R.string.quick_a3, R.string.quick_a4, R.string.quick_a5, R.string.quick_a6, R.string.quick_a7,
        R.string.quick_a8, R.string.quick_a9, R.string.quick_a10, R.string.quick_a11, R.string.quick_a12)

    fun choose(activity: Activity, target: DropDevice, platform: Platform?) {
        val choices = when (platform) {
            Platform.WINDOWS -> 1..11
            Platform.MAC_OS -> 2..11
            Platform.ANDROID -> 1..8
            else -> return
        }
        AlertDialog.Builder(activity).setTitle(target.name)
            .setItems(choices.map { activity.getString(labels[it]) }.toTypedArray()) { _, index ->
                val code = choices.first + index
                AlertDialog.Builder(activity).setTitle(activity.getString(R.string.quick_target, target.name))
                    .setMessage(activity.getString(labels[code]) + if (code >= 9) "\n" + activity.getString(R.string.quick_risk) else "")
                    .setNegativeButton(android.R.string.cancel, null)
                    .setPositiveButton(R.string.quick_request) { _, _ -> if (unlocked(activity)) PhoneDrop.request(target, code) }
                    .show()
            }.show()
    }

    private fun unlocked(a: Activity) = !a.isFinishing && !a.isDestroyed &&
        !a.getSystemService(KeyguardManager::class.java).isDeviceLocked

    fun receive(a: Activity?, code: Int, name: String, target: DropDevice?, claim: () -> Boolean, answer: (Boolean) -> Unit) {
        if (a == null || !unlocked(a) || !a.hasWindowFocus() ||
            (code !in 1..8 && !(code == 12 && a is ConnectActivity && target != null))) {
            answer(false)
            return
        }
        val dialog = AlertDialog.Builder(a)
            .setTitle(a.getString(R.string.quick_from, name))
            .setMessage(if (code == 12) a.getString(R.string.quick_camera, name) else a.getString(labels[code]))
            .setNegativeButton(android.R.string.cancel) { _, _ -> answer(false) }
            .setOnCancelListener { answer(false) }
            .setPositiveButton(R.string.quick_accept) { _, _ ->
                val yes = unlocked(a) && claim() && runCatching {
                    if (code == 12 && a is ConnectActivity && target != null) a.requestPhoto(target)
                    else perform(a, code)
                }.getOrDefault(false)
                answer(yes)
                if (!yes) Toast.makeText(a, R.string.quick_no, Toast.LENGTH_SHORT).show()
            }.show()
        dialog.window?.decorView?.postDelayed({ if (dialog.isShowing) dialog.cancel() }, 44_000)
    }

    private fun perform(a: Activity, code: Int): Boolean {
        val audio = a.getSystemService(AudioManager::class.java)
        val stream = AudioManager.STREAM_MUSIC
        when (code) {
            1 -> return RemoteInputService.instance?.performGlobalAction(
                android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN) == true
            2, 3 -> audio.adjustStreamVolume(stream, if (code == 2) AudioManager.ADJUST_MUTE else AudioManager.ADJUST_UNMUTE, AudioManager.FLAG_SHOW_UI)
            in 4..6 -> audio.setStreamVolume(stream, audio.getStreamMaxVolume(stream) * (code - 3) / 4, AudioManager.FLAG_SHOW_UI)
            7, 8 -> {
                val key = if (code == 7) KeyEvent.KEYCODE_MEDIA_PLAY else KeyEvent.KEYCODE_MEDIA_PAUSE
                audio.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, key))
                audio.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_UP, key))
            }
            else -> return false
        }
        return true
    }
}
