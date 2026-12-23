package oyna.abugeek.mobile

import android.app.Activity
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.util.Log
import android.view.accessibility.AccessibilityNodeInfo
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Turns the real screens on their side and back, with this phone's own devices in the list. */
@RunWith(AndroidJUnit4::class)
class TurningTest {
    @get:Rule val ui = createEmptyComposeRule()
    private val tools = InstrumentationRegistry.getInstrumentation()
    private val app = tools.targetContext

    private fun <T : Activity> open(screen: Class<T>, check: (T) -> Unit) {
        @Suppress("UNCHECKED_CAST")
        val activity = tools.startActivitySync(
            Intent(app, screen).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK),
        ) as T
        try {
            check(activity)
        } finally {
            activity.finishAndRemoveTask()
        }
    }

    private fun turn(activity: Activity) {
        for ((way, expected) in listOf(
            ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE to Configuration.ORIENTATION_LANDSCAPE,
            ActivityInfo.SCREEN_ORIENTATION_PORTRAIT to Configuration.ORIENTATION_PORTRAIT,
        )) {
            tools.runOnMainSync { activity.requestedOrientation = way }
            ui.waitUntil(5_000) { activity.resources.configuration.orientation == expected }
            ui.waitForIdle()
            assertFalse("the screen started over", activity.isDestroyed || activity.isFinishing)
        }
    }

    @Test
    fun everyPlaceSurvivesATurn() = open(ConnectActivity::class.java) { home ->
        for (place in listOf(R.id.place_devices, R.id.place_this_device, R.id.place_settings)) {
            tools.runOnMainSync { home.show(place) }
            turn(home)
        }
    }

    /** What is open stays open. */
    @Test
    fun anOpenSheetStaysOpen() = open(ConnectActivity::class.java) { home ->
        ui.onNodeWithContentDescription(app.getString(R.string.this_device_add)).performClick()
        ui.onNodeWithText(app.getString(R.string.add_help_once)).assertIsDisplayed()
        turn(home)
        ui.onNodeWithText(app.getString(R.string.add_help_once)).assertExists()
    }

    @Test
    fun theTourAndTheConsoleSurviveATurn() {
        open(OnboardingActivity::class.java, ::turn)
        open(HostActivity::class.java, ::turn)
    }
}

/** Apart from the tests above: their Compose rule holds the app's animations still. */
@RunWith(AndroidJUnit4::class)
class TurningLiveTest {
    private val tools = InstrumentationRegistry.getInstrumentation()
    private val app = tools.targetContext

    /**
     * Watches a real device and turns this phone twice. Only with
     * `-e host <address>`; the pictures are for a person to look at.
     */
    @Test
    fun aLiveSessionSurvivesATurn() {
        val asked = InstrumentationRegistry.getArguments()
        val host = asked.getString("host")
        assumeTrue("no host to watch", host != null)
        val rounds = asked.getString("rounds")?.toInt() ?: 1
        val folder = app.getExternalFilesDir("turning")!!.apply { listFiles()?.forEach { it.delete() } }
        val session = tools.startActivitySync(
            Intent(app, MainActivity::class.java).putExtra("host", host)
                .putExtra("port", asked.getString("port")?.toInt() ?: RememberedDevices.DEFAULT_PORT)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK),
        )
        try {
            var count = 0
            repeat(rounds) {
                for (way in listOf(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT, ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE)) {
                    tools.runOnMainSync { session.requestedOrientation = way }
                    Thread.sleep(4_000)
                    assertFalse("the session ended", session.isDestroyed || session.isFinishing)
                    java.io.File(folder, "%02d.jpg".format(count++)).outputStream().use {
                        tools.uiAutomation.takeScreenshot().compress(android.graphics.Bitmap.CompressFormat.JPEG, 80, it)
                    }
                }
            }
        } finally {
            session.finishAndRemoveTask()
        }
    }

    /**
     * Shares this phone's screen and turns it, for someone watching from another
     * device. Only with `-e share <seconds before the first turn>`.
     */
    @Test
    fun aSharedScreenSurvivesATurn() {
        val wait = InstrumentationRegistry.getArguments().getString("share")?.toLong()
        assumeTrue("nobody is watching", wait != null)
        val home = tools.startActivitySync(
            Intent(app, ConnectActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK),
        ) as ConnectActivity
        try {
            tools.runOnMainSync { home.show(R.id.place_this_device) }
            // Compose fills in its tree only once something has asked for it.
            val label = home.getString(R.string.this_device_share)
            val pressed = (1..6).any { Thread.sleep(1_000); tap { it.text?.contains(label) == true } }
            assertTrue("no switch in ${tools.uiAutomation.rootInActiveWindow?.let(::texts)}", pressed)
            // Oyna explains first, then Android's own window asks.
            repeat(10) {
                if (ScreenHostService.isSharing) return@repeat
                Thread.sleep(1_000)
                val root = tools.uiAutomation.rootInActiveWindow ?: return@repeat
                Log.i("TurningTest", "window ${root.packageName}: ${texts(root)}")
                if (root.packageName == app.packageName) tap { it.text?.toString() == home.getString(R.string.this_device_share_continue) }
                else if (root.packageName == "com.android.systemui") tap { it.viewIdResourceName == "android:id/button1" && it.isEnabled }
            }
            assertTrue("not sharing", ScreenHostService.isSharing)
            Thread.sleep(wait!! * 1_000)
            for (way in listOf(ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE, ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE, ActivityInfo.SCREEN_ORIENTATION_PORTRAIT)) {
                Log.i("TurningTest", "turn $way")
                tools.runOnMainSync { home.requestedOrientation = way }
                Thread.sleep(8_000)
                assertTrue("sharing ended", ScreenHostService.isSharing)
            }
        } finally {
            app.stopService(Intent(app, ScreenHostService::class.java))
            home.finishAndRemoveTask()
        }
    }

    private fun nodes(root: AccessibilityNodeInfo): List<AccessibilityNodeInfo> =
        listOf(root) + (0 until root.childCount).mapNotNull(root::getChild).flatMap(::nodes)

    private fun texts(root: AccessibilityNodeInfo) = nodes(root).mapNotNull { n -> n.text?.let { "$it (${n.viewIdResourceName})" } }

    /** Presses the found element, or the nearest thing around it that can be pressed. */
    private fun tap(wanted: (AccessibilityNodeInfo) -> Boolean): Boolean {
        var node = tools.uiAutomation.rootInActiveWindow?.let(::nodes)?.firstOrNull(wanted)
        while (node != null && !node.isClickable) node = node.parent
        return node?.performAction(AccessibilityNodeInfo.ACTION_CLICK) ?: false
    }
}
