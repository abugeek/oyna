package oyna.abugeek.mobile

import android.content.Intent
import android.util.Log
import android.view.accessibility.AccessibilityNodeInfo
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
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

    /** Select a real, unambiguous trusted card. Never accept a pairing dialog. */
    @Test
    fun pairedCardToFirstPresentation() {
        val args = InstrumentationRegistry.getArguments()
        val name = args.getString("startupCard")
        assumeNotNull(name)
        require(!name.isNullOrBlank() && !args.containsKey("startupHost") && !args.containsKey("startupPin"))
        // Exercise the normal preview as a separate condition. An immediate
        // tap still starts as soon as the paired card is available.
        val waitForPreview = args.getString("startupWaitForPreview") == "true"
        val trials = args.getString("startupTrials")?.toInt() ?: 1
        require(trials in 1..50)
        repeat(trials) { index ->
            launchFromHome { home ->
                ui.waitUntil(timeoutMillis = 12_000) {
                    var ready = false
                    home.onActivity { activity ->
                        val card = activity.devices.cards.singleOrNull { it.name == name }
                        ready = card != null && card.paired && card.online && !card.busy &&
                            !card.filesOnly && !card.loginWindow && (!waitForPreview || card.preview != null)
                    }
                    ready
                }
                Log.i("OynaTest", "startup rig: attempt=${index + 1}")
                ui.onNode(hasTestTag("connectButton") and hasText(name)).performClick()
            }
            Thread.sleep(600)
        }
    }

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

    private fun clickConnect(host: String, intent: Intent) = launchFromHome { home ->
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        home.onActivity { it.confirmLink(host, intent, null) }
        val title = context.getString(R.string.link_open_title, host)
        val connect = context.getString(R.string.link_open_connect)
        ui.onNodeWithText(title).assertExists()
        ui.onNodeWithText(connect).performClick()
    }

    // A live session continuously updates Compose. Its accessibility tree
    // exposes the real controls without an unbounded wait for UI idleness.
    private fun AccessibilityNodeInfo.hasControl(label: String): Boolean {
        if (isVisibleToUser && contentDescription?.toString() == label) return true
        return (0 until childCount).any { getChild(it)?.hasControl(label) == true }
    }

    private fun launchFromHome(click: (ActivityScenario<ConnectActivity>) -> Unit) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        ActivityScenario.launch(ConnectActivity::class.java).use { home ->
            val monitor = instrumentation.addMonitor(MainActivity::class.java.name, null, false)
            try {
                click(home)
                val viewer = requireNotNull(instrumentation.waitForMonitorWithTimeout(monitor, 5000) as? MainActivity) {
                    "The selected action did not launch a session"
                }
                try {
                    awaitPicture(viewer)
                    // The native curtain can reveal video before Compose is
                    // ready. Check the controls outside the timed interval.
                    val disconnect = viewer.getString(R.string.console_disconnect)
                    val automation = instrumentation.uiAutomation
                    val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(3)
                    while (automation.rootInActiveWindow?.hasControl(disconnect) != true) {
                        check(System.nanoTime() < until) { "Missing disconnect control after first picture" }
                        Thread.sleep(50)
                    }
                } finally {
                    instrumentation.runOnMainSync { viewer.finish() }
                }
            } finally {
                instrumentation.removeMonitor(monitor)
            }
        }
    }
}
