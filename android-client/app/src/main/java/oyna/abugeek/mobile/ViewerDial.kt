package oyna.abugeek.mobile

import java.net.InetSocketAddress
import java.net.Socket
import java.util.UUID
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.oyna_core_ffi.Core

/** One confirmed launch. Never issue HELLO or change the trust store before adoption. */
internal class ViewerDial(
    scope: CoroutineScope,
    private val host: String,
    private val port: Int,
    private val core: Core?,
    private val code: String?,
) {
    val ticket = UUID.randomUUID().toString()
    val socket = Socket()
    val openedNs = System.nanoTime()
    val connected = scope.async { connect(socket, host, port) }
    // Keep TCP errors separate from TLS errors for the normal retry/trust UI.
    val handshake = scope.async {
        connected.await()
        when {
            core == null -> null
            code == null -> CoreTls.connect(core, socket, pairing = false)
            else -> CoreTls.connectLegacy(core, socket, code)
        }
    }

    fun matches(host: String, port: Int, core: Core?, code: String?): Boolean =
        this.host == host && this.port == port && this.core === core && this.code == code

    fun discard() {
        connected.cancel()
        handshake.cancel()
        runCatching { socket.close() }
    }

    companion object {
        const val EXTRA_TICKET = "oyna.viewerDial"
        val pending = PendingViewerDial(CoroutineScope(SupervisorJob() + Dispatchers.IO))

        fun connect(socket: Socket, host: String, port: Int) {
            socket.tcpNoDelay = true
            socket.connect(InetSocketAddress(host, port), 4_000)
            socket.soTimeout = 15_000
        }
    }
}

/** The viewer activity is exported. An endpoint alone must never claim another launch. */
internal class PendingViewerDial(private val scope: CoroutineScope, private val lifetimeMs: Long = 1_500) {
    private var pending: ViewerDial? = null

    fun begin(host: String, port: Int, core: Core?, code: String?): String {
        val dial = ViewerDial(scope, host, port, core, code)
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
