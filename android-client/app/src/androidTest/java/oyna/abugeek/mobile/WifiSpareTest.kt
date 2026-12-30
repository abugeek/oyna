package oyna.abugeek.mobile

import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.Assert.*
import org.junit.Test

class WifiSpareTest {
    private fun withConnection(check: (Socket, Socket, WifiSpare, WifiRoute) -> Unit) {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        try {
            ServerSocket(0).use { server ->
                val address = InetSocketAddress("127.0.0.1", server.localPort)
                val route = WifiRoute(address, 1L, Any(), null)
                Socket(address.address, address.port).use { socket ->
                    server.accept().use { peer ->
                        socket.soTimeout = 2_000
                        peer.soTimeout = 2_000
                        val spare = WifiSpare(scope)
                        spare.offer(route, socket)
                        check(socket, peer, spare, route)
                    }
                }
            }
        } finally {
            scope.cancel()
        }
    }

    @Test fun pollLeavesTheClaimedDescriptorUsable() = withConnection { socket, peer, spare, route ->
        assertSame(socket, spare.take(route))
        assertEquals(2_000, socket.soTimeout)
        socket.getOutputStream().write(29)
        assertEquals(29, peer.getInputStream().read())
        assertNull(spare.take(route))
    }

    @Test fun remoteEofCannotSupplyAConnection() = withConnection { socket, peer, spare, route ->
        peer.shutdownOutput()
        assertEquals(-1, socket.getInputStream().read())
        assertNull(spare.take(route))
        assertTrue(socket.isClosed)
    }

    @Test fun unsolicitedInputCannotSupplyAConnection() = withConnection { socket, peer, spare, route ->
        peer.getOutputStream().write(byteArrayOf(17, 18))
        assertEquals(17, socket.getInputStream().read())
        assertNull(spare.take(route))
        assertTrue(socket.isClosed)
    }
}
