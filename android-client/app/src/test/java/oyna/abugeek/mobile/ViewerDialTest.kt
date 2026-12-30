package oyna.abugeek.mobile

import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.DataInputStream
import java.io.IOException
import java.net.ConnectException
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketAddress
import java.net.SocketTimeoutException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.*
import org.junit.Test

class ViewerDialTest {
    private val host = "127.0.0.1"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val server = ServerSocket(0).apply { soTimeout = 3_000 }
    private val port = server.localPort

    @After fun close() {
        scope.cancel()
        server.close()
    }

    private class Attempt(val failure: IOException? = null) : Socket() {
        var target: SocketAddress? = null
        var budget = 0
        override fun connect(endpoint: SocketAddress, timeout: Int) {
            target = endpoint
            budget = timeout
            failure?.let { throw it }
        }
    }

    @Test fun onlyAStalledLanConnectUsesTheRemainingBudgetOnAFreshSocket() {
        val address = InetSocketAddress("192.168.1.20", port)
        Attempt(SocketTimeoutException()).use { first ->
            Attempt().use { retry ->
                val result = ViewerDial.connectLaunch(first, address) {
                    it.close()
                    retry
                }
                assertSame(retry, result)
                assertTrue(first.isClosed)
                assertSame(address, first.target)
                assertSame(address, retry.target)
                assertEquals(150, first.budget)
                assertTrue(retry.budget in 1..4_000)
                assertTrue(result.tcpNoDelay)
                assertEquals(15_000, result.soTimeout)
            }
        }
    }

    @Test fun onlyAFastRecentConnectShortensTheNextAttemptForThatEndpoint() {
        val recent = RecentLanConnect()
        val a = InetSocketAddress("192.168.1.20", port)
        val now = 25_000_000L
        assertEquals(150, recent.budgetMs(a, now))
        recent.record(a, 0, now)
        assertEquals(75, recent.budgetMs(a, now))
        assertEquals(150, recent.budgetMs(a, now - 1))
        assertEquals(150, recent.budgetMs(a, now + 15_000_000_000L))
        assertEquals(150, recent.budgetMs(InetSocketAddress(a.address, port xor 1), now))
        assertEquals(150, recent.budgetMs(InetSocketAddress("192.168.1.21", port), now))
        recent.record(a, 0, now + 1)
        assertEquals(150, recent.budgetMs(a, now + 1))
    }

    @Test fun quickLanRetryKeepsTheSameTargetAndClearsTheHint() {
        val recent = RecentLanConnect()
        val address = InetSocketAddress("192.168.1.20", port)
        val now = System.nanoTime()
        recent.record(address, now - 1, now)
        Attempt(SocketTimeoutException()).use { first ->
            Attempt().use { retry ->
                val result = ViewerDial.connectLaunch(first, address, recent) {
                    it.close()
                    retry
                }
                assertSame(retry, result)
                assertTrue(first.isClosed)
                assertSame(address, retry.target)
                assertEquals(75, first.budget)
                assertTrue(retry.budget in 1..4_000)
                assertEquals(150, recent.budgetMs(address, System.nanoTime()))
            }
        }
    }

    @Test fun confirmedTcpCanStartWhileTheRadioLockIsBeingAcquired() {
        val pending = PendingViewerDial(scope)
        var releases = 0
        val ticket = pending.begin(host, port, null, null) {
            server.accept().close()
            Closeable { releases++ }
        }
        val dial = requireNotNull(pending.claim(ticket, host, port, null, null))
        dial.discard()
        assertEquals(1, releases)
    }

    @Test fun refusalRemoteTimeoutAndFailedRetryAreTerminalForThisDial() {
        val local = InetSocketAddress("10.0.0.1", port)
        Attempt(ConnectException()).use { first ->
            assertThrows(ConnectException::class.java) {
                ViewerDial.connectLaunch(first, local) { error("retried a refusal") }
            }
        }
        Attempt(SocketTimeoutException()).use { first ->
            assertThrows(SocketTimeoutException::class.java) {
                ViewerDial.connectLaunch(first, InetSocketAddress("203.0.113.1", port)) { error("retried a remote") }
            }
            assertEquals(4_000, first.budget)
        }
        Attempt(SocketTimeoutException()).use { first ->
            Attempt(SocketTimeoutException()).use { second ->
                var retries = 0
                assertThrows(SocketTimeoutException::class.java) {
                    ViewerDial.connectLaunch(first, local) {
                        retries++
                        second
                    }
                }
                assertEquals(1, retries)
            }
        }
    }

    @Test fun oneLaunchCanAdoptAnInFlightConnectionExactlyOnce() = runBlocking {
        val pending = PendingViewerDial(scope)
        val ticket = pending.begin(host, port, null, null)
        assertNull(pending.claim("another activity", host, port, null, null))
        val dial = requireNotNull(pending.claim(ticket, host, port, null, null))
        assertNull(pending.claim(ticket, host, port, null, null))
        server.accept().use { peer ->
            withTimeout(3_000) { dial.connected.await() }.use {
                assertEquals(peer.port, it.localPort)
                assertTrue(it.tcpNoDelay)
                assertEquals(15_000, it.soTimeout)
            }
        }
    }

    @Test fun mismatchedEndpointOrModeClosesTheConnection() {
        val pending = PendingViewerDial(scope)
        for ((target, number, code) in listOf(
            Triple("localhost", port, null),
            Triple(host, port + 1, null),
            Triple(host, port, "different"),
        )) {
            val ticket = pending.begin(host, port, null, null)
            server.accept().use { peer ->
                peer.soTimeout = 3_000
                assertNull(pending.claim(ticket, target, number, null, code))
                assertEquals(-1, peer.getInputStream().read())
            }
        }
    }

    @Test fun claimedSocketSurvivesReplacementAndExpiry() = runBlocking {
        val pending = PendingViewerDial(scope, lifetimeMs = 500)
        val ticket = pending.begin(host, port, null, null)
        val claimed = requireNotNull(pending.claim(ticket, host, port, null, null))
        server.accept().use { peer ->
            withTimeout(3_000) { claimed.connected.await() }.use { socket ->
                peer.soTimeout = 3_000
                pending.begin(host, port, null, null)
                server.accept().use { expired ->
                    expired.soTimeout = 3_000
                    assertEquals(-1, expired.getInputStream().read())
                }
                socket.getOutputStream().write(42)
                assertEquals(42, peer.getInputStream().read())
            }
        }
    }

    @Test fun replacementAndExpiryOnlyCloseUnclaimedSockets() {
        val pending = PendingViewerDial(scope, lifetimeMs = 500)
        val first = pending.begin(host, port, null, null)
        server.accept().use { peer ->
            peer.soTimeout = 3_000
            val next = pending.begin(host, port, null, null)
            assertEquals(-1, peer.getInputStream().read())
            assertNull(pending.claim(first, host, port, null, null))
            server.accept().use { second ->
                second.soTimeout = 3_000
                assertEquals(-1, second.getInputStream().read())
                assertNull(pending.claim(next, host, port, null, null))
            }
        }
    }

    @Test fun pinnedLoginHintRequiresTheSameEndpointAndPinAndExpiresWithoutSliding() {
        val hint = PinnedLoginHint()
        val fingerprint = ByteArray(32) { 1 }
        assertFalse(hint.matches(host, port, fingerprint, 0L))
        hint.record(host, port, fingerprint, 0L)
        assertFalse(hint.matches("localhost", port, fingerprint, 1L))
        assertFalse(hint.matches(host, port + 1, fingerprint, 1L))
        assertFalse(hint.matches(host, port, ByteArray(32), 1L))
        assertTrue(hint.matches(host, port, fingerprint, 59_999_999_999L))
        assertFalse(hint.matches(host, port, fingerprint, 60_000_000_000L))
    }

    @Test fun confirmedPinConsumesOnlyTheAuthenticationReply() {
        val token = ByteArray(32) { it.toByte() }
        val output = ByteArrayOutputStream()
        val input = DataInputStream("OPA1\u0001Z".byteInputStream())
        authenticatePinned(output, input, token)
        assertArrayEquals("OPA1".toByteArray() + token, output.toByteArray())
        assertEquals('Z'.code, input.read())
    }

    @Test fun upgradeProofStopsBeforeTheIdentityExchange() {
        val token = ByteArray(32) { it.toByte() }
        val output = ByteArrayOutputStream()
        val input = DataInputStream("OPA2\u0001Z".byteInputStream())
        authenticatePinned(output, input, token, PinnedProof.UPGRADE)
        assertArrayEquals("OPA2".toByteArray() + token, output.toByteArray())
        assertEquals('Z'.code, input.read())
        for (reply in listOf("OPA2\u0000", "OPA2", "OPA1\u0001")) {
            assertThrows(IOException::class.java) {
                authenticatePinned(ByteArrayOutputStream(), DataInputStream(reply.byteInputStream()), token, PinnedProof.UPGRADE)
            }
        }
    }

    @Test fun olderHostGetsOnlyOneReplacementAndDiscardClosesIt() = runBlocking {
        val dial = ViewerDial(scope, host, port, null, null)
        server.accept().use { first ->
            first.soTimeout = 3_000
            val original = withTimeout(3_000) { dial.connected.await() }
            assertFalse(dial.replaced(original))
            assertNull(dial.timings(System.nanoTime()))
            val retry = dial.replaceSocket(original)
            assertTrue(dial.replaced(original))
            assertEquals(-1, first.getInputStream().read())
            assertThrows(IOException::class.java) { dial.replaceSocket(original) }
            ViewerDial.connect(retry, host, port)
            server.accept().use { second ->
                second.soTimeout = 3_000
                dial.discard()
                assertEquals(-1, second.getInputStream().read())
            }
        }
    }

    @Test fun discardedDialCannotStartFreshAuthentication() = runBlocking {
        val dial = ViewerDial(scope, host, port, null, null)
        val original = withTimeout(3_000) { dial.connected.await() }
        dial.discard()
        assertThrows(IOException::class.java) { dial.replaceSocket(original) }
        Unit
    }

    @Test fun onlyTheClaimingActivityOwnsTheRadioAfterHandoff() {
        val pending = PendingViewerDial(scope)
        var releases = 0
        val ticket = pending.begin(host, port, null, null, Closeable { releases++ })
        val dial = requireNotNull(pending.claim(ticket, host, port, null, null))
        val wifi = requireNotNull(dial.takeWifi())
        assertNull(dial.takeWifi())
        dial.discard()
        assertEquals(0, releases)
        wifi.close()
        assertEquals(1, releases)

        val mismatch = pending.begin(host, port, null, null, Closeable { releases++ })
        assertNull(pending.claim(mismatch, host, port + 1, null, null))
        assertEquals(2, releases)
    }

    @Test fun refusedTruncatedAndWrongRepliesNeverCompleteLogin() {
        for (reply in listOf("OPA1\u0000", "OPA1", "OPA2\u0001")) {
            assertThrows(IOException::class.java) {
                authenticatePinned(ByteArrayOutputStream(), DataInputStream(reply.byteInputStream()), ByteArray(32))
            }
        }
    }
}
