package oyna.abugeek.mobile

import android.content.Intent
import android.util.Base64
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import java.net.InetAddress
import java.net.ServerSocket
import java.net.SocketTimeoutException
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class LinkConfirmationTest {
    @get:Rule val ui = createEmptyComposeRule()

    @Test fun onlyPrivateLiteralsCanWakeWifiWithoutARecentPin() {
        assertTrue(privateLanLiteral("192.168.1.8"))
        assertTrue(privateLanLiteral("172.16.0.1"))
        assertTrue(privateLanLiteral("10.0.0.5"))
        assertFalse(privateLanLiteral("172.32.0.1"))
        assertFalse(privateLanLiteral("127.0.0.1"))
        assertFalse(privateLanLiteral("desktop.local"))
        assertFalse(privateLanLiteral("192.168.1.8.example"))
    }

    @Test fun evenARecentPinWaitsForConnect() {
        val host = "127.0.0.1"
        val credential = ByteArray(PairingKey.LENGTH) { it.toByte() }
        ServerSocket(0, 1, InetAddress.getByName(host)).use { listener ->
            listener.soTimeout = 300
            ActivityScenario.launch(ConnectActivity::class.java).use { home ->
                lateinit var title: String
                lateinit var cancel: String
                home.onActivity { activity ->
                    val port = listener.localPort
                    ViewerDial.pinnedLogin.record(host, port, credential.copyOf(32))
                    val intent = Intent(activity, MainActivity::class.java)
                        .putExtra("host", host)
                        .putExtra("port", port)
                        .putExtra("pairing", Base64.encodeToString(credential, Base64.NO_WRAP))
                    title = activity.getString(R.string.link_open_title, host)
                    cancel = activity.getString(android.R.string.cancel)
                    activity.confirmLink(host, intent, null)
                }
                ui.onNodeWithText(title).assertExists()
                assertThrows(SocketTimeoutException::class.java) { listener.accept().close() }
                ui.onNodeWithText(cancel).performClick()
                ui.onNodeWithText(title).assertDoesNotExist()
                assertThrows(SocketTimeoutException::class.java) { listener.accept().close() }
            }
        }
    }
}
