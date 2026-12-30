package oyna.abugeek.mobile

import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.DataInputStream
import java.io.IOException
import java.net.ServerSocket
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

    @Test fun oneLaunchCanAdoptAnInFlightConnectionExactlyOnce() = runBlocking {
        val pending = PendingViewerDial(scope)
        val ticket = pending.begin(host, port, null, null)
        assertNull(pending.claim("another activity", host, port, null, null))
        val dial = requireNotNull(pending.claim(ticket, host, port, null, null))
        assertNull(pending.claim(ticket, host, port, null, null))
        server.accept().use { peer ->
            dial.socket.use {
                withTimeout(3_000) { dial.connected.await() }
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

    @Test fun claimedSocketSurvivesReplacementAndExpiry() {
        val pending = PendingViewerDial(scope, lifetimeMs = 500)
        val ticket = pending.begin(host, port, null, null)
        val claimed = requireNotNull(pending.claim(ticket, host, port, null, null))
        server.accept().use { peer ->
            claimed.socket.use { socket ->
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
