package oyna.abugeek.mobile

import java.io.IOException
import java.net.ConnectException
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketAddress
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.*
import org.junit.Test

class WifiLaunchTest {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val server = ServerSocket(0).apply { soTimeout = 2_000 }
    private val address = InetSocketAddress("127.0.0.1", server.localPort)
    private val runtime = Any()
    private val route = WifiRoute(address, 1, runtime, byteArrayOf(42))
    private val spare = WifiSpare(scope, idle = { true }) { System.nanoTime() / 1_000_000 }
    private val recent = RecentLanConnect()

    @After fun close() {
        scope.cancel()
        server.close()
    }

    /** Use a gate instead of timing sleeps to choose the winner. */
    private class GatedSocket : Socket() {
        val connecting = CountDownLatch(1)
        val release = CountDownLatch(1)
        var destination: SocketAddress? = null
        var budget = 0

        override fun connect(endpoint: SocketAddress, timeout: Int) {
            destination = endpoint
            budget = timeout
            connecting.countDown()
            check(release.await(3, TimeUnit.SECONDS))
            super.connect(endpoint, timeout)
        }

        override fun close() {
            super.close()
            release.countDown()
        }
    }

    @Test fun ordinaryConnectionSkipsWifiServiceAndBackup() = runBlocking {
        val launch = LaunchSockets()
        try {
            val socket = launch.open(this, address, { error("unnecessary service call") }, spare, recent)
            assertTrue(socket.isConnected)
            assertEquals("direct", launch.path)
            assertEquals(0L, launch.backupDelayUs)
        } finally {
            launch.close()
        }
    }

    @Test fun unavailableWifiKeepsSerialRetry() = runBlocking {
        val first = GatedSocket()
        val launch = LaunchSockets(first)
        try {
            val selected = withTimeout(2_000) {
                launch.open(scope, address, { null }, spare, recent) { error("parallel connection") }
            }
            assertTrue(first.isClosed)
            assertTrue(selected.isConnected)
            assertEquals("redial", launch.path)
            assertFalse(launch.releaseOther(spare, route.network))
        } finally {
            launch.close()
        }
    }

    @Test fun originalCanStillWinAfterBackupStarts() = runBlocking {
        val first = GatedSocket()
        val second = GatedSocket()
        val launch = LaunchSockets(first)
        try {
            val dial = scope.async { launch.open(scope, address, { route }, spare, recent) { second } }
            assertTrue(second.connecting.await(2, TimeUnit.SECONDS))
            first.release.countDown()
            assertSame(first, withTimeout(2_000) { dial.await() })
            assertEquals("original", launch.path)
            assertEquals(address, second.destination)
            assertTrue(second.budget in 1 until first.budget)
            assertFalse(launch.releaseOther(spare, route.network))
            assertTrue(second.isClosed)
            assertFalse(first.isClosed)
            assertNull(spare.take(route))
        } finally {
            launch.close()
        }
    }

    @Test fun backupWinsAndOnlyTheUnusedSocketCanBeClaimedOnce() = runBlocking {
        val original = GatedSocket()
        val launch = LaunchSockets(original)
        val next = LaunchSockets()
        try {
            val selected = withTimeout(2_000) { launch.open(scope, address, { route }, spare, recent) }
            assertEquals("backup", launch.path)
            assertFalse(launch.replaced(selected))
            assertNull(spare.take(route))
            server.accept().use { firstPeer ->
                original.release.countDown()
                server.accept().use { secondPeer ->
                    withTimeout(2_000) { checkNotNull(launch.otherAttempt).join() }
                    assertTrue(launch.releaseOther(spare, route.network))
                    launch.close()
                    firstPeer.soTimeout = 2_000
                    assertEquals(-1, firstPeer.getInputStream().read())
                    val reused = next.open(scope, address, { route }, spare, recent) { error("opened a new connection") }
                    assertSame(original, reused)
                    assertEquals("reuse", next.path)
                    assertEquals(15_000, reused.soTimeout)
                    assertTrue(reused.tcpNoDelay)
                    assertNull(spare.take(route))
                    secondPeer.soTimeout = 2_000
                    reused.getOutputStream().write(29)
                    assertEquals(29, secondPeer.getInputStream().read())
                }
            }
        } finally {
            launch.close()
            next.close()
        }
    }

    @Test fun changingNetworkBeforeAckOrReplacingForLegacyLoginClosesTheSpare() = runBlocking {
        for (replace in listOf(false, true)) {
            val original = GatedSocket()
            val launch = LaunchSockets(original)
            try {
                val selected = withTimeout(2_000) { launch.open(scope, address, { route }, spare, recent) }
                original.release.countDown()
                withTimeout(2_000) { checkNotNull(launch.otherAttempt).join() }
                assertFalse(original.isClosed)
                if (replace) {
                    launch.replace(selected)
                    assertTrue(selected.isClosed)
                    assertFalse(launch.releaseOther(spare, route.network))
                } else {
                    assertFalse(launch.releaseOther(spare, route.network + 1))
                    assertFalse(selected.isClosed)
                }
                assertTrue(original.isClosed)
                assertNull(spare.take(route))
            } finally {
                launch.close()
            }
        }
    }

    @Test fun closingDuringRaceInterruptsBothAttempts() = runBlocking {
        val first = GatedSocket()
        val second = GatedSocket()
        val launch = LaunchSockets(first)
        val result = scope.async { runCatching { launch.open(scope, address, { route }, spare, recent) { second } } }
        assertTrue(second.connecting.await(2, TimeUnit.SECONDS))
        launch.close()
        assertTrue(withTimeout(2_000) { result.await() }.exceptionOrNull() is IOException)
        assertTrue(first.isClosed && second.isClosed)
        assertFalse(launch.releaseOther(spare, route.network))
        assertNull(spare.take(route))
    }

    @Test fun failedBackupDoesNotCancelTheOriginal() = runBlocking {
        val first = GatedSocket()
        val launch = LaunchSockets(first)
        try {
            val winner = launch.open(scope, address, { route }, spare, recent) {
                object : Socket() {
                    override fun connect(endpoint: SocketAddress, timeout: Int) {
                        first.release.countDown()
                        throw ConnectException()
                    }
                }
            }
            assertSame(first, winner)
            assertFalse(launch.releaseOther(spare, route.network))
        } finally {
            launch.close()
        }
    }

    @Test fun refusalIsTerminalBeforeTheBackupDelay() {
        val refused = object : Socket() {
            override fun connect(endpoint: SocketAddress, timeout: Int) { throw ConnectException() }
        }
        val launch = LaunchSockets(refused)
        assertThrows(ConnectException::class.java) {
            runBlocking { launch.open(scope, address, { route }, spare, recent) { error("retried a refusal") } }
        }
        assertTrue(refused.isClosed)
    }

    @Test fun differentNetworkEndpointRuntimePinOrModeCannotAdopt() {
        for (other in listOf(
            WifiRoute(address, 2, runtime, byteArrayOf(42)),
            WifiRoute(InetSocketAddress(address.address, address.port xor 1), 1, runtime, byteArrayOf(42)),
            WifiRoute(InetSocketAddress("127.0.0.2", address.port), 1, runtime, byteArrayOf(42)),
            WifiRoute(address, 1, Any(), byteArrayOf(42)),
            WifiRoute(address, 1, runtime, byteArrayOf(43)),
            WifiRoute(address, 1, runtime, null),
        )) {
            val socket = Socket(address.address, address.port)
            server.accept().use {
                spare.offer(route, socket)
                assertNull(spare.take(other))
                assertTrue(socket.isClosed)
            }
        }
    }

    @Test fun failedLivenessCheckDiscardsSocketBeforeFreshDial() = runBlocking {
        val unusable = WifiSpare(scope, idle = { throw IOException() }) { 0L }
        val socket = Socket(address.address, address.port)
        unusable.offer(route, socket)
        val launch = LaunchSockets()
        try {
            val selected = launch.open(scope, address, { route }, unusable, recent)
            assertTrue(socket.isClosed)
            assertTrue(selected.isConnected)
            assertEquals("direct", launch.path)
        } finally {
            launch.close()
        }
    }

    @Test fun replacementExpiryAndLateCleanupNeverCloseAClaimedSocket() {
        var now = 400L
        val short = WifiSpare(scope, 250, idle = { true }) { now }
        val first = Socket(address.address, address.port)
        val second = Socket(address.address, address.port)
        first.use {
            second.use {
                short.offer(route, first)
                short.offer(route, second)
                assertTrue(first.isClosed)
                now += 250
                assertNull(short.take(route))
                assertTrue(second.isClosed)
            }
        }
        val claimed = Socket(address.address, address.port)
        claimed.use {
            short.offer(route, it)
            assertSame(it, short.take(route))
            scope.cancel()
            assertFalse(it.isClosed)
        }
    }

    @Test fun unclaimedSpareExpiresEvenWithoutANewLaunch() {
        val socket = Socket(address.address, address.port)
        server.accept().use { peer ->
            peer.soTimeout = 2_000
            WifiSpare(scope, 30) { 0L }.offer(route, socket)
            assertEquals(-1, peer.getInputStream().read())
            assertTrue(socket.isClosed)
        }
    }
}
