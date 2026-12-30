package oyna.abugeek.mobile

import android.content.Context
import android.net.wifi.WifiManager
import android.util.Log
import java.io.Closeable
import java.io.DataInputStream
import java.io.IOException
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.util.UUID
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.TlsSession

/** Keep the radio awake from a confirmed tap through the stream. An
 * unclaimed launch releases its lock on the same deadline as its socket. */
@Suppress("DEPRECATION")
internal fun Context.acquireViewerWifi(): Closeable? = runCatching {
    val manager = applicationContext.getSystemService(WifiManager::class.java)
    val lock = manager.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "oyna:stream")
    lock.setReferenceCounted(false)
    lock.acquire()
    Closeable { runCatching { if (lock.isHeld) lock.release() } }
}.onFailure { Log.w("Oyna", "could not acquire Wi-Fi lock", it) }.getOrNull()

/** Only a verified pinned channel may carry this exchange. Consume exactly
 * the five authentication bytes and leave subsequent protocol data alone. */
internal fun authenticatePinned(stream: OutputStream, input: DataInputStream, token: ByteArray) {
    require(token.size == 32)
    val magic = "OPA1".toByteArray(Charsets.US_ASCII)
    stream.write(magic + token)
    stream.flush()
    val reply = ByteArray(5)
    input.readFully(reply)
    if (!reply.contentEquals(magic + 1.toByte())) throw IOException("paired authentication rejected")
}

internal class DialHandshake(val session: TlsSession, val pinnedAccepted: Boolean = false)

/** One confirmed launch. Never issue HELLO or change the trust store before adoption. */
internal class ViewerDial(
    scope: CoroutineScope,
    private val host: String,
    private val port: Int,
    private val core: Core?,
    private val code: String?,
    wifi: Closeable? = null,
) {
    private val launchWifi = AtomicReference(wifi)
    fun takeWifi(): Closeable? = launchWifi.getAndSet(null)

    val ticket = UUID.randomUUID().toString()
    val socket = Socket()
    val openedNs = System.nanoTime()
    val connected = scope.async { connect(socket, host, port) }
    // Keep TCP errors separate from TLS errors for the normal retry/trust UI.
    val handshake = scope.async {
        connected.await()
        when {
            core == null -> null
            code == null -> DialHandshake(CoreTls.connect(core, socket, pairing = false))
            else -> {
                val session = CoreTls.connectLegacy(core, socket, code)
                // A confirmed repeat link can finish the non-mutating OPA1
                // exchange during activity creation. Only the owner can start
                // a stream or attempt an identity upgrade.
                val key = PairingKey.parse(code)
                val direct = key != null && pinnedLogin.matches(host, port, key.fingerprint)
                if (direct) {
                    authenticatePinned(TlsOutput(socket, session), DataInputStream(TlsInput(socket, session)), key.token)
                }
                DialHandshake(session, pinnedAccepted = direct)
            }
        }
    }

    fun matches(host: String, port: Int, core: Core?, code: String?): Boolean =
        this.host == host && this.port == port && this.core === core && this.code == code

    fun discard() {
        connected.cancel()
        handshake.cancel()
        runCatching { socket.close() }
        takeWifi()?.close()
    }

    companion object {
        const val LAUNCH_LIFETIME_MS = 1_500L
        const val EXTRA_TICKET = "oyna.viewerDial"
        val pinnedLogin = PinnedLoginHint()
        val pending = PendingViewerDial(CoroutineScope(SupervisorJob() + Dispatchers.IO))

        fun connect(socket: Socket, host: String, port: Int) {
            socket.tcpNoDelay = true
            socket.connect(InetSocketAddress(host, port), 4_000)
            socket.soTimeout = 15_000
        }
    }
}

/** The viewer activity is exported. An endpoint alone must never claim another launch. */
internal class PendingViewerDial(
    private val scope: CoroutineScope,
    private val lifetimeMs: Long = ViewerDial.LAUNCH_LIFETIME_MS,
) {
    private var pending: ViewerDial? = null

    fun begin(host: String, port: Int, core: Core?, code: String?, wifi: Closeable? = null): String {
        val dial = try {
            ViewerDial(scope, host, port, core, code, wifi)
        } catch (error: Exception) {
            wifi?.close()
            throw error
        }
        val previous = synchronized(this) { pending.also { pending = dial } }
        scope.launch {
            previous?.discard()
            delay(lifetimeMs)
            take(dial.ticket)?.discard()
        }
        return dial.ticket
    }

    @Synchronized private fun take(ticket: String): ViewerDial? {
        if (pending?.ticket != ticket) return null
        return pending.also { pending = null }
    }

    fun claim(ticket: String, host: String, port: Int, core: Core?, code: String?): ViewerDial? {
        val dial = take(ticket) ?: return null
        // Dispatchers.IO may be busy enough to delay the cleanup coroutine.
        val fresh = System.nanoTime() - dial.openedNs < TimeUnit.MILLISECONDS.toNanos(lifetimeMs)
        if (fresh && dial.matches(host, port, core, code)) return dial
        dial.discard()
        return null
    }
}

/** The last endpoint that required OPA1. A hit only selects a pinned
 * exchange, and never skips verification or extends its own expiry. */
internal class PinnedLoginHint {
    private class Entry(val host: String, val port: Int, val fingerprint: ByteArray, val observedNs: Long)
    @Volatile private var last: Entry? = null

    fun record(host: String, port: Int, fingerprint: ByteArray, now: Long = System.nanoTime()) {
        if (fingerprint.size == 32) last = Entry(host, port, fingerprint.copyOf(), now)
    }

    fun matches(host: String, port: Int, fingerprint: ByteArray, now: Long = System.nanoTime()): Boolean {
        val entry = last ?: return false
        return entry.host == host && entry.port == port && entry.fingerprint.contentEquals(fingerprint) &&
            now - entry.observedNs in 0L until TimeUnit.SECONDS.toNanos(60)
    }
}
