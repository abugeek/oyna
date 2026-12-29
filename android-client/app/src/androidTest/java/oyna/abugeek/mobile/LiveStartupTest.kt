package oyna.abugeek.mobile

import android.content.Intent
import android.util.Log
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertFalse
import org.junit.Assume.assumeNotNull
import org.junit.Rule
import org.junit.Test

/** Opt-in on physical hardware. The host must be paired or use a temporary rig pin. */
class LiveStartupTest {
    @get:Rule val ui = createEmptyComposeRule()

    @Test
    fun openToFirstPresentation() {
        val args = InstrumentationRegistry.getArguments()
        val host = args.getString("startupHost")
        assumeNotNull(host)
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val trials = args.getString("startupTrials")?.toInt() ?: 1
        val port = args.getString("startupPort")?.toInt() ?: 5901
        require(trials in 1..50 && port in 1..65535)
        val code = if (args.getString("startupPin") == "true") {
            val file = context.cacheDir.resolve("oyna-startup.key")
            val value = try { file.readText().trim() } finally { file.delete() }
            require(PairingKey.parse(value) != null)
            value
        } else null

        val clickLink = args.getString("startupClickLink") == "true"
        if (clickLink) require(code != null) { "Only a pinned rig may automate Connect" }
        repeat(trials) { index ->
            val intent = Intent(context, MainActivity::class.java)
                .putExtra("host", host)
                .putExtra("port", port)
                .putExtra("udp", args.getString("startupTcp") != "true")
            if (code != null) intent.putExtra("pairing", code)
            Log.i("OynaTest", "startup rig: attempt=${index + 1}")
            if (clickLink) {
                clickConnect(requireNotNull(host), intent)
            } else {
                ActivityScenario.launch<MainActivity>(intent).use { scenario ->
                    lateinit var viewer: MainActivity
                    scenario.onActivity { viewer = it }
                    awaitPicture(viewer)
                }
            }
            Thread.sleep(600)
        }
    }

    private fun awaitPicture(viewer: MainActivity) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        while (viewer.awaitingFirstPicture && System.nanoTime() < deadline) Thread.sleep(25)
        assertFalse("No first presentation", viewer.awaitingFirstPicture)
    }

    private fun clickConnect(host: String, intent: Intent) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        ActivityScenario.launch(ConnectActivity::class.java).use { home ->
            val monitor = instrumentation.addMonitor(MainActivity::class.java.name, null, false)
            try {
                home.onActivity { it.confirmLink(host, intent, null) }
                val title = context.getString(R.string.link_open_title, host)
                val connect = context.getString(R.string.link_open_connect)
                ui.onNodeWithText(title).assertExists()
                ui.onNodeWithText(connect).performClick()
                val viewer = requireNotNull(instrumentation.waitForMonitorWithTimeout(monitor, 5000) as? MainActivity) {
                    "The rig Connect button did not launch a session"
                }
                try { awaitPicture(viewer) } finally { instrumentation.runOnMainSync { viewer.finish() } }
            } finally {
                instrumentation.removeMonitor(monitor)
            }
        }
    }
}
