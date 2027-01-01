package oyna.abugeek.mobile

import android.app.Activity
import android.app.Application
import android.app.KeyguardManager
import android.content.*
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.os.PowerManager
import android.os.SystemClock.elapsedRealtime
import android.view.ViewTreeObserver
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.*
import uniffi.oyna_core_ffi.ClipboardListener
import uniffi.oyna_core_ffi.ClipboardLocal
import uniffi.oyna_core_ffi.ClipboardNoticeListener
import uniffi.oyna_core_ffi.ClipboardPeer
import uniffi.oyna_core_ffi.DropReceiver

private const val ORIGIN = "oyna.abugeek.mobile.CLIPBOARD"
private const val SENSITIVE = "android.content.extra.IS_SENSITIVE"

internal fun ownCopy(marked: Boolean, token: ULong, written: ULong?) = marked || token == written

internal fun shareableText(text: String, sensitive: Boolean, mixed: Boolean, own: Boolean) =
    !sensitive && !mixed && !own && text.length in 1..65536 && '\u0000' !in text &&
        text.toByteArray().size <= 65536

internal fun clipboardAge(ageMs: ULong) =
    if (ageMs < 60_000uL) R.string.copy_now else R.string.copy_minute

// Keep the origin on the clip across focus changes, receiver restarts and new sessions.
internal fun oynaText(text: String) = ClipData.newPlainText("Oyna", text).apply {
    description.extras = PersistableBundle().apply { putBoolean(ORIGIN, true) }
}

internal object UniversalClipboard : ClipboardListener, ClipboardNoticeListener {
    private val main = Handler(Looper.getMainLooper())
    private var receiver: DropReceiver? = null
    private var manager: ClipboardManager? = null
    private var resumed: Activity? = null
    private var foreground: Application? = null
    private var active = false
    private var viewers = 0
    private var hosting = false
    private var focused = false
    private var written: ULong? = null
    private var changedAt: Long? = null
    private var token = 0uL
    private var stamp: Long? = null
    private val scope = MainScope()
    private var fetching = false
    @Volatile private var deadline = 0L
    var ages by mutableStateOf(emptyMap<List<Byte>, Int>())
        private set
    var canShare by mutableStateOf(false)
        private set

    private val changes = ClipboardManager.OnPrimaryClipChangedListener {
        stamp = clipStamp()
        changed(elapsedRealtime())
        refreshShare()
    }
    // Changes are not reported without focus. Compare the clip's time on return,
    // so a menu or the notification shade does not withdraw a shared copy.
    private val focus = ViewTreeObserver.OnWindowFocusChangeListener { hasFocus ->
        if (hasFocus && !focused) {
            val now = clipStamp()
            if (now == null || now != stamp) changed(null)
            stamp = now
        }
        focused = hasFocus
        update()
    }
    private val screen = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action == Intent.ACTION_SCREEN_OFF) deactivate() else update()
        }
    }

    fun start(app: Application, drop: DropReceiver) {
        receiver = drop
        manager = app.getSystemService(ClipboardManager::class.java)
        manager?.addPrimaryClipChangedListener(changes)
        app.registerReceiver(screen, IntentFilter(Intent.ACTION_SCREEN_OFF).apply {
            addAction(Intent.ACTION_USER_PRESENT)
            addAction(Intent.ACTION_SCREEN_ON)
        })
        drop.startMobileClipboard(this, this)
        peers()
    }

    fun stop(app: Application) {
        if (receiver == null) return
        deactivate()
        app.unregisterReceiver(screen)
        manager?.removePrimaryClipChangedListener(changes)
        manager = null
        receiver = null
    }

    fun peers() {
        receiver?.setClipboardPeers(PhoneDrop.nearby.map {
            ClipboardPeer(it.key.toByteArray(), it.host, it.port.toUShort())
        })
        refreshShare()
        noticesChanged()
    }

    fun resume(activity: Activity) {
        resumed = activity
        foreground = activity.application
        activity.window.decorView.viewTreeObserver.addOnWindowFocusChangeListener(focus)
        focus.onWindowFocusChanged(activity.hasWindowFocus())
    }

    fun pause(activity: Activity) {
        activity.window.decorView.viewTreeObserver.removeOnWindowFocusChangeListener(focus)
        if (resumed !== activity) return
        resumed = null
        deadline = 0L
        focus.onWindowFocusChanged(false)
    }

    fun background() {
        foreground = null
        deactivate()
    }

    fun viewing(start: Boolean) {
        viewers += if (start) 1 else -1
        update()
    }

    fun sharing(on: Boolean) {
        hosting = on
        update()
    }

    private fun unlocked(context: Context) = runCatching {
        context.getSystemService(KeyguardManager::class.java)?.isKeyguardLocked == false &&
            context.getSystemService(PowerManager::class.java)?.isInteractive == true
    }.getOrDefault(false)

    fun update() {
        val context = foreground
        if (!PhoneDrop.receives || viewers != 0 || hosting || manager == null ||
            context == null || !unlocked(context)) return deactivate()
        if (!active && resumed == null) return
        if (!active) receiver?.setClipboardActive(true)
        active = true
        refreshShare()
    }

    private fun deactivate() {
        deadline = 0L
        if (active) receiver?.setClipboardActive(false)
        active = false
        ages = emptyMap()
        canShare = false
        main.removeCallbacks(refresh)
    }

    private fun ready() = active && focused && resumed?.let {
        !it.isFinishing && it.hasWindowFocus() && unlocked(it)
    } == true

    @Synchronized private fun advance(at: Long?) {
        token++
        changedAt = at
    }

    private fun changed(at: Long?) {
        advance(at)
        if (at != null && fetching) deadline = 0L
        receiver?.clipboardCopied(null, token)
    }

    @Synchronized override fun local() = ClipboardLocal(token, changedAt?.let { (elapsedRealtime() - it).toULong() })

    fun ours(description: ClipDescription) =
        ownCopy(description.extras?.getBoolean(ORIGIN) == true, token, written)

    private fun plain(d: ClipDescription) = d.mimeTypeCount == 1 &&
        d.getMimeType(0) == ClipDescription.MIMETYPE_TEXT_PLAIN && !ours(d)

    private fun clipStamp() = runCatching { manager?.primaryClipDescription?.timestamp }.getOrNull()

    private fun eligible(key: ByteArray) =
        runCatching { DeviceCore.opened()?.universalClipboard(key) == true }.getOrDefault(false)

    private fun refreshShare() {
        canShare = ready() && PhoneDrop.nearby.any { eligible(it.key.toByteArray()) } &&
            runCatching { manager?.primaryClipDescription?.let(::plain) == true }.getOrDefault(false)
    }

    fun share() {
        val activity = resumed ?: return
        refreshShare()
        if (!canShare) return
        val message = runCatching { offer() }.getOrNull() ?: R.string.copy_unavailable
        Toast.makeText(activity, message, Toast.LENGTH_LONG).show()
    }

    private fun offer(): Int? {
        val drop = receiver ?: return null
        val before = token
        val description = manager?.primaryClipDescription ?: return null
        if (description.extras?.getBoolean(SENSITIVE) == true) return R.string.copy_private
        if (!plain(description) || !ready()) return null
        val clip = manager?.primaryClip ?: return null
        val current = clip.description
        val sensitive = current.extras?.getBoolean(SENSITIVE) == true
        if (sensitive) return R.string.copy_private
        if (!plain(current) || current.timestamp != description.timestamp || clip.itemCount != 1) return null
        val item = clip.getItemAt(0)
        val mixed = item.uri != null || item.intent != null || item.htmlText != null
        val text = item.text?.toString() ?: return null
        if (!shareableText(text, sensitive, mixed, ours(current))) return null
        if (!ready() || manager?.primaryClipDescription?.timestamp != current.timestamp || token != before) return null
        // Focus may have returned since the copy. Android supplies its wall-clock timestamp.
        val age = System.currentTimeMillis() - current.timestamp
        if (current.timestamp <= 0 || age < 0) return null
        synchronized(this) { changedAt = elapsedRealtime() - age }
        drop.clipboardCopied(text, before)
        return R.string.copy_shared
    }

    private val refresh = object : Runnable {
        override fun run() {
            main.removeCallbacks(this)
            if (!active) return
            val notices = receiver?.clipboardNotices() ?: return
            ages = notices.associate { it.publicKey.toList() to clipboardAge(it.ageMs) }
            notices.minOfOrNull {
                val age = it.ageMs.toLong()
                minOf(it.leftMs.toLong(), if (age < 60000) 60000 - age else Long.MAX_VALUE)
            }?.let { main.postDelayed(this, it.coerceAtLeast(1)) }
        }
    }

    override fun noticesChanged() { main.post(refresh) }

    // A focusable Compose menu temporarily owns window focus. Start after dismissal.
    fun paste(key: List<Byte>, name: String) {
        if (fetching || !active) return
        val activity = resumed ?: return
        val drop = receiver ?: return
        fetching = true
        deadline = elapsedRealtime() + 3000
        scope.launch {
            while (!focused && elapsedRealtime() < deadline) delay(16)
            val ok = ready() && key in ages && elapsedRealtime() < deadline && withContext(Dispatchers.IO) {
                runCatching { drop.pasteClipboard(key.toByteArray()) }.getOrDefault(false)
            }
            fetching = false
            deadline = 0L
            if (resumed === activity) {
                val message = if (ok) R.string.copy_here else R.string.copy_failed
                Toast.makeText(activity, activity.getString(message, name), Toast.LENGTH_LONG).show()
            }
        }
    }

    override fun write(text: String, expectedToken: ULong, sourceKey: ByteArray): Boolean {
        val until = minOf(deadline, elapsedRealtime() + 500)
        val task = FutureTask<Boolean> {
            val clip = oynaText(text)
            val clipboard = manager ?: return@FutureTask false
            if (!eligible(sourceKey) || !ready() || token != expectedToken || elapsedRealtime() >= minOf(until, deadline))
                return@FutureTask false
            clipboard.setPrimaryClip(clip)
            advance(elapsedRealtime())
            written = token
            true
        }
        main.post(task)
        return try {
            task.get((until - elapsedRealtime()).coerceAtLeast(0), TimeUnit.MILLISECONDS)
        } catch (_: Exception) {
            task.cancel(false)
            main.removeCallbacks(task)
            false
        }
    }
}
