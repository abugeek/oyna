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
import java.net.SocketTimeoutException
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

internal enum class PinnedProof { PINNED, UPGRADE }

/** Only a verified pinned channel may carry this exchange. Consume exactly
 * the five authentication bytes and leave subsequent protocol data alone. */
internal fun authenticatePinned(
    stream: OutputStream,
    input: DataInputStream,
    token: ByteArray,
    proof: PinnedProof = PinnedProof.PINNED,
) {
    require(token.size == 32)
    val magic = (if (proof == PinnedProof.UPGRADE) "OPA2" else "OPA1").toByteArray(Charsets.US_ASCII)
    stream.write(magic + token)
    stream.flush()
    val reply = ByteArray(5)
    input.readFully(reply)
    if (!reply.contentEquals(magic + 1.toByte())) throw IOException("paired authentication rejected")
}

internal class DialHandshake(val socket: Socket, val session: TlsSession, val proof: PinnedProof? = null)

internal fun provePinned(socket: Socket, session: TlsSession, key: PairingKey, proof: PinnedProof): DialHandshake {
    authenticatePinned(TlsOutput(socket, session), DataInputStream(TlsInput(socket, session)), key.token, proof)
    return DialHandshake(socket, session, proof)
}

/** One confirmed launch. Never issue HELLO or change the trust store before adoption. */
internal class ViewerDial(
    scope: CoroutineScope,
    private val host: String,
    private val port: Int,
    private val core: Core?,
    private val code: String?,
    private val launchWifi: AtomicReference<Closeable?> = AtomicReference(null),
    private val wifiNetwork: () -> Long? = { null },
    private val spare: WifiSpare = WifiSpare(scope),
) {
    fun takeWifi(): Closeable? = launchWifi.getAndSet(null)

    val ticket = UUID.randomUUID().toString()
    private val sockets = LaunchSockets()
    val openedNs = System.nanoTime()
    private var workerNs = 0L
    private var resolvedNs = 0L
    private var connectedNs = 0L
    private var verifiedNs = 0L
    private var acceptedNs = 0L
    private var direct = false
    val connected = scope.async {
        workerNs = System.nanoTime()
        val target = InetSocketAddress(host, port)
        val address = target.address
        val resolveWifi: (() -> WifiRoute?)? = if (core != null && address?.isSiteLocalAddress == true && address.hostAddress == host) {
            {
                wifiNetwork()?.let { network ->
                    val pin = if (code != null) PairingKey.parse(code)?.fingerprint ?: return@let null else null
                    WifiRoute(target, network, core, pin)
                }
            }
        } else null
        resolvedNs = System.nanoTime()
        val raw = sockets.open(scope, target, resolveWifi, spare, recentLan)
        connectedNs = System.nanoTime()
        raw
    }
    // The core can build ClientHello while TCP connects. The stream awaits
    // connected first, so a failed dial is still reported as a TCP error.
    val handshake = scope.async {
        if (core == null) return@async null
        val session = if (code == null) core.startClientSession(false) else core.startPinnedSession(code)
        val socket = connected.await()
        CoreTls.finishClient(socket, session)
        verifiedNs = System.nanoTime()
        if (code == null) return@async DialHandshake(socket, session)
        val key = requireNotNull(PairingKey.parse(code))
        direct = session.pinnedOnly() || pinnedLogin.matches(host, port, key.fingerprint)
        // The five-byte token reply cannot change trust. Keep the identity
        // exchange and the stream request behind the single-use claim.
        val login = if (direct) {
            provePinned(socket, session, key, PinnedProof.PINNED)
        } else {
            try {
                provePinned(socket, session, key, PinnedProof.UPGRADE)
            } catch (_: IOException) {
                // Older hosts close on OPA2. Verify a fresh TLS connection
                // and prove OPA1 while the viewer is still starting.
                val retry = replaceSocket(socket)
                // Keep the same Wi-Fi traffic class through the legacy proof.
                runCatching { retry.trafficClass = 0xB8 }
                connect(retry, host, port)
                provePinned(retry, CoreTls.connectLegacy(core, retry, code), key, PinnedProof.PINNED)
            }
        }
        acceptedNs = System.nanoTime()
        login
    }

    // Expiry can race either retry. A discarded dial must never
    // publish a replacement or leave a blocked connect behind.
    internal fun replaceSocket(socket: Socket): Socket = sockets.replace(socket)

    fun replaced(socket: Socket): Boolean = sockets.replaced(socket)

    fun accepted() {
        val network = if (sockets.backupDelayUs > 0) wifiNetwork() else null
        val saved = sockets.releaseOther(spare, network)
        Log.i("Oyna", "oyna_tcp lookup_us=${(resolvedNs - workerNs) / 1000} " +
            "connect_us=${(connectedNs - resolvedNs) / 1000} backup_delay_us=${sockets.backupDelayUs} " +
            "route=${sockets.path} saved=$saved")
    }

    // Read only after handshake.await(). Durations are on the dial's
    // worker, independent of when the activity claims a completed handshake.
    fun timings(authenticatedNs: Long): String? {
        if (verifiedNs == 0L || (code != null && acceptedNs == 0L)) return null
        val path = when {
            code == null -> "device"
            direct -> "pinned"
            else -> "upgrade"
        }
        val redial = sockets.path == "redial" || sockets.path == "backup"
        val done = if (acceptedNs == 0L) verifiedNs else acceptedNs
        return "oyna_dial dispatch_us=${(workerNs - openedNs) / 1000} tcp_us=${(connectedNs - workerNs) / 1000} " +
            "tls_us=${(verifiedNs - connectedNs) / 1000} proof_us=${(done - verifiedNs) / 1000} " +
            "adopt_us=${(authenticatedNs - done) / 1000} redial=$redial path=$path"
    }

    fun matches(host: String, port: Int, core: Core?, code: String?): Boolean =
        this.host == host && this.port == port && this.core === core && this.code == code

    fun discard() {
        connected.cancel()
        handshake.cancel()
        sockets.close()
        takeWifi()?.close()
    }

    companion object {
        const val LAUNCH_LIFETIME_MS = 1_500L
        const val EXTRA_TICKET = "oyna.viewerDial"
        val pinnedLogin = PinnedLoginHint()
        val pending = PendingViewerDial(CoroutineScope(SupervisorJob() + Dispatchers.IO))

        internal const val CONNECT_MS = 4_000
        private val recentLan = RecentLanConnect()

        fun connect(socket: Socket, host: String, port: Int) {
            socket.tcpNoDelay = true
            socket.connect(InetSocketAddress(host, port), CONNECT_MS)
            socket.soTimeout = 15_000
        }

        internal fun openTcp(socket: Socket, target: InetSocketAddress, timeout: Int): Socket {
            socket.tcpNoDelay = true
            runCatching { socket.trafficClass = 0xB8 }
            socket.connect(target, timeout)
            socket.soTimeout = 15_000
            return socket
        }

        // A lost LAN SYN can otherwise wait seconds for retransmission. Retry
        // the same resolved address once, before either socket carries TLS.
        // A refusal, a remote destination or a TLS timeout never takes this path.
        internal fun connectLaunch(
            first: Socket,
            target: InetSocketAddress,
            recent: RecentLanConnect? = null,
            replace: (Socket) -> Socket,
        ): Socket {
            val local = target.address?.let { it.isSiteLocalAddress || it.isLinkLocalAddress } == true
            if (!local) return openTcp(first, target, CONNECT_MS)
            val start = System.nanoTime()
            return try {
                val budget = recent?.budgetMs(target, start) ?: RecentLanConnect.DEFAULT_MS
                openTcp(first, target, budget).also { recent?.record(target, start, System.nanoTime()) }
            } catch (timeout: SocketTimeoutException) {
                recent?.forget(target)
                val elapsed = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start)
                if (elapsed >= CONNECT_MS) throw timeout
                openTcp(replace(first), target, CONNECT_MS - elapsed.toInt())
            }
        }
    }
}

/** Only change when a confirmed LAN launch retries TCP. A quick connection
 * to the same resolved address and port is useful for a short time. The
 * hint carries no credentials and never supplies an address for a dial. */
internal class RecentLanConnect {
    private class Sample(val target: InetSocketAddress, val finishedNs: Long)
    private val last = AtomicReference<Sample?>(null)

    fun budgetMs(target: InetSocketAddress, nowNs: Long): Int {
        val sample = last.get() ?: return DEFAULT_MS
        return if (sample.target == target && nowNs - sample.finishedNs in 0L until 15_000_000_000L) {
            75
        } else DEFAULT_MS
    }

    fun record(target: InetSocketAddress, startNs: Long, finishedNs: Long) {
        if (finishedNs - startNs in 0L..25_000_000L) last.set(Sample(target, finishedNs))
        else forget(target)
    }

    fun forget(target: InetSocketAddress) {
        val sample = last.get() ?: return
        if (sample.target == target) last.compareAndSet(sample, null)
    }

    companion object {
        const val DEFAULT_MS = 150
    }
}

/** The viewer activity is exported. An endpoint alone must never claim another launch. */
internal class PendingViewerDial(
    private val scope: CoroutineScope,
    private val lifetimeMs: Long = ViewerDial.LAUNCH_LIFETIME_MS,
) {
    private var pending: ViewerDial? = null
    private val spare = WifiSpare(scope)

    fun begin(
        host: String,
        port: Int,
        core: Core?,
        code: String?,
        wifi: Closeable? = null,
        wifiNetwork: () -> Long? = { null },
        acquireWifi: () -> Closeable? = { null },
    ): String {
        val radio = AtomicReference(wifi)
        val dial = try {
            ViewerDial(scope, host, port, core, code, radio, wifiNetwork, spare)
        } catch (error: Exception) {
            wifi?.close()
            throw error
        }
        // Dispatch the confirmed TCP connect before the Wi-Fi service call.
        // Neither a claim nor expiry can see this ticket until the radio is set.
        if (wifi == null) {
            try {
                radio.set(acquireWifi())
            } catch (error: Exception) {
                dial.discard()
                throw error
            }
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
