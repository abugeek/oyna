package oyna.abugeek.mobile

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.system.Os
import android.system.OsConstants
import android.system.StructPollfd
import java.io.IOException
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.withTimeoutOrNull

/** Read on the dial worker, never on the tap path or before confirmation. */
internal fun Context.viewerWifiNetwork(): Long? = runCatching {
    val manager = getSystemService(ConnectivityManager::class.java)
    val network = manager.activeNetwork ?: return null
    val caps = manager.getNetworkCapabilities(network) ?: return null
    if (!caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
        caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return null
    network.networkHandle
}.getOrNull()

/** A route can identify an unused TCP socket. It never authorizes a stream. */
internal class WifiRoute(
    val address: InetSocketAddress,
    val network: Long,
    private val runtime: Any,
    private val pin: ByteArray?,
) {
    fun matches(other: WifiRoute) = network == other.network && address == other.address &&
        runtime === other.runtime && pin.contentEquals(other.pin)
}

// Android 10+ duplicates the socket descriptor. Poll the duplicate without
// sleeping or consuming data. Any input, FIN, error or hangup disqualifies it.
private fun idleSocket(socket: Socket): Boolean {
    if (socket.isClosed || socket.isInputShutdown || socket.isOutputShutdown) return false
    val duplicate = ParcelFileDescriptor.fromSocket(socket) ?: return false
    return duplicate.use {
        val poll = StructPollfd().apply {
            fd = it.fileDescriptor
            events = OsConstants.POLLIN.toShort()
        }
        Os.poll(arrayOf(poll), 0) == 0
    }
}

/**
 * One unused connection from a confirmed, successful race. No extra connect
 * to fill the slot, no TLS bytes, credentials, or viewer slot on this socket.
 * Every consumer must complete a new handshake and authentication.
 */
internal class WifiSpare(
    private val scope: CoroutineScope,
    private val lifetimeMs: Long = 4_000,
    private val idle: (Socket) -> Boolean = ::idleSocket,
    private val nowMs: () -> Long = { SystemClock.elapsedRealtime() },
) {
    private class Entry(val route: WifiRoute, val socket: Socket, val saved: Long)
    private val slot = AtomicReference<Entry?>(null)

    fun available() = slot.get() != null

    fun offer(route: WifiRoute, socket: Socket) {
        val entry = Entry(route, socket, nowMs())
        slot.getAndSet(entry)?.socket?.closeQuietly()
        scope.launch { delay(lifetimeMs) }.invokeOnCompletion {
            if (slot.compareAndSet(entry, null)) socket.closeQuietly()
        }
    }

    fun take(route: WifiRoute): Socket? {
        val entry = slot.getAndSet(null) ?: return null
        val socket = entry.socket
        if (route.matches(entry.route) && nowMs() - entry.saved in 0 until lifetimeMs &&
            runCatching { idle(socket) }.getOrDefault(false)) return socket
        socket.closeQuietly()
        return null
    }
}

private fun Socket.closeQuietly() { runCatching { close() } }

/** Own both sockets until a winner is chosen. Closing an expired ticket
 * interrupts both blocking connects, including a late-starting backup. */
internal class LaunchSockets(private val first: Socket = Socket()) {
    @Volatile private var active: Socket? = first
    private var other: Socket? = null
    private var route: WifiRoute? = null
    var otherAttempt: Job? = null
        private set
    var path = "direct"
        private set
    var backupDelayUs = 0L
        private set

    fun replaced(socket: Socket) = active !== socket

    @Synchronized fun replace(socket: Socket, replacement: Socket = Socket()): Socket {
        if (active !== socket) {
            replacement.closeQuietly()
            throw IOException("dial closed")
        }
        active = replacement
        socket.closeQuietly()
        other?.closeQuietly()
        other = null
        return replacement
    }

    @Synchronized fun close() {
        active?.closeQuietly()
        active = null
        other?.closeQuietly()
        other = null
    }

    suspend fun open(
        scope: CoroutineScope,
        target: InetSocketAddress,
        resolveWifi: (() -> WifiRoute?)?,
        spare: WifiSpare,
        recent: RecentLanConnect,
        backup: () -> Socket = { Socket() },
    ): Socket {
        if (resolveWifi == null) {
            val socket = ViewerDial.connectLaunch(first, target, recent) { replace(it) }
            if (socket !== first) path = "redial"
            return socket
        }
        // Avoid ConnectivityManager IPC and pin parsing on a fast, fresh dial.
        val routeForTarget by lazy(LazyThreadSafetyMode.NONE) {
            resolveWifi()?.takeIf { it.address == target }
        }
        if (spare.available()) {
            routeForTarget?.let { spare.take(it) }?.let {
                path = "reuse"
                return replace(first, it)
            }
        }
        val start = System.nanoTime()
        val budget = recent.budgetMs(target, start)
        val waitMs = if (budget < RecentLanConnect.DEFAULT_MS) 24L else 36L
        fun remainingMs(limit: Int): Int {
            val elapsedMs = (System.nanoTime() - start) / 1_000_000
            return (limit - elapsedMs).coerceAtLeast(0).toInt()
        }
        fun attempt(socket: Socket) = scope.async {
            try {
                val timeout = remainingMs(ViewerDial.CONNECT_MS)
                if (timeout == 0) throw SocketTimeoutException()
                Result.success(ViewerDial.openTcp(socket, target, timeout))
            } catch (error: IOException) {
                socket.closeQuietly()
                Result.failure<Socket>(error)
            }
        }
        val original = attempt(first)
        suspend fun finishOriginal() = original.await().getOrThrow().also {
            recent.record(target, start, System.nanoTime())
        }
        withTimeoutOrNull(waitMs) { original.join() }
        if (original.isCompleted) return finishOriginal()
        val wifi = routeForTarget
        if (wifi == null) {
            // Keep the serial LAN retry for non-Wi-Fi, VPN and unknown routes.
            withTimeoutOrNull(remainingMs(budget).toLong()) { original.join() }
            if (original.isCompleted) return finishOriginal()
            recent.forget(target)
            path = "redial"
            return attempt(replace(first)).await().getOrThrow()
        }
        if (original.isCompleted) return finishOriginal()
        recent.forget(target)
        val second = synchronized(this) {
            if (active !== first) throw IOException("dial closed")
            backup().also { other = it }
        }
        backupDelayUs = (System.nanoTime() - start) / 1000
        val alternate = attempt(second)
        val completed = select {
            original.onJoin { original }
            alternate.onJoin { alternate }
        }
        val winner = completed.await().getOrElse {
            // A failed backup must never displace a viable original.
            if (completed === original) alternate.await().getOrThrow() else original.await().getOrThrow()
        }
        synchronized(this) {
            if (active !== first) throw IOException("dial closed")
            active = winner
            other = if (winner === first) second else first
            otherAttempt = if (winner === first) alternate else original
            path = if (winner === first) "original" else "backup"
            route = wifi
        }
        // Never wait for the other SYN. Bound it even during a consent prompt.
        scope.launch { delay(300) }.invokeOnCompletion { releaseOther(null, null) }
        return winner
    }

    /** Only a claimed, authenticated viewer with a successful ACK can save
     * the unused leg. The selected socket never enters the spare slot. */
    @Synchronized fun releaseOther(spare: WifiSpare?, network: Long?): Boolean {
        val unused = other ?: return false
        other = null
        val wifi = route
        val attempt = otherAttempt
        if (wifi != null && spare != null && wifi.network == network &&
            attempt != null && attempt.isCompleted && !attempt.isCancelled &&
            unused.isConnected && !unused.isClosed && unused.localAddress == active?.localAddress) {
            spare.offer(wifi, unused)
            return true
        }
        unused.closeQuietly()
        return false
    }
}
