package oyna.abugeek.mobile

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.os.ParcelFileDescriptor
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.MainScope
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.oyna_core_ffi.DropCue
import uniffi.oyna_core_ffi.DropMovement
import uniffi.oyna_core_ffi.DropPhase
import uniffi.oyna_core_ffi.DropSide

/**
 * Plays both halves of a Drop on this device's own screen, without a network.
 * The pictures and the frame times stay in the app's `cache/drop-test`.
 */
@RunWith(AndroidJUnit4::class)
class DropMomentTest {
    private val tools = InstrumentationRegistry.getInstrumentation()
    private val folder = File(tools.targetContext.cacheDir, "drop-test").apply { mkdirs() }
    private lateinit var activity: android.app.Activity
    private lateinit var moment: DropMoment
    private val cues = mutableListOf<DropCue>()

    @Before
    fun openScreen() {
        activity = tools.startActivitySync(
            Intent(tools.targetContext, OnboardingActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    @After
    fun closeScreen() = tools.runOnMainSync {
        moment.close()
        // Left in recent apps, it would reopen the welcome tour instead of Oyna.
        activity.finishAndRemoveTask()
    }

    private fun begin(side: DropSide) = tools.runOnMainSync {
        moment = DropMoment(activity, side, "Mac", MainScope())
        moment.onCue = { cues += it }
        moment.title = "Mac"
        moment.open()
        moment.show(photo())
    }

    private fun photo(): Bitmap = Bitmap.createBitmap(1200, 1600, Bitmap.Config.ARGB_8888).also {
        val paint = Paint()
        paint.shader = LinearGradient(0f, 0f, 1200f, 1600f, intArrayOf(Color.YELLOW, Color.RED, Color.BLUE), null, Shader.TileMode.CLAMP)
        Canvas(it).drawPaint(paint)
    }

    private fun shell(command: String) =
        ParcelFileDescriptor.AutoCloseInputStream(tools.uiAutomation.executeShellCommand(command)).use { it.readBytes().decodeToString() }

    private fun picture(name: String) = File(folder, "$name.png").outputStream().use {
        tools.uiAutomation.takeScreenshot().compress(Bitmap.CompressFormat.PNG, 100, it)
    }

    private fun until(phase: DropPhase) {
        repeat(80) {
            if (moment.phase == phase) return
            Thread.sleep(50)
        }
        assertEquals(phase, moment.phase)
    }

    @Test
    fun theSenderSendsAndHearsThatItIsSaved() {
        begin(DropSide.SENDER)
        Thread.sleep(600)
        shell("dumpsys gfxinfo ${tools.targetContext.packageName} reset")
        tools.runOnMainSync { moment.change { setNear(true) } }
        until(DropPhase.TOGETHER)
        picture("sender-meet")
        Thread.sleep(1_500)
        picture("sender-together")
        tools.runOnMainSync { moment.change { send() } }
        Thread.sleep(150)
        picture("sender-flying")
        until(DropPhase.LANDED)
        tools.runOnMainSync { moment.change { saved() } }
        Thread.sleep(700)
        File(folder, "sender-frames.txt").writeText(shell("dumpsys gfxinfo ${tools.targetContext.packageName}"))
        assertTrue("$cues", cues.containsAll(listOf(DropCue.MEET, DropCue.SEND, DropCue.SAVED)))
    }

    /** A real finger, through the window, on the middle of the photo. */
    @Test
    fun aPushThroughTheRingSends() {
        begin(DropSide.SENDER)
        tools.runOnMainSync { moment.change { setNear(true) } }
        until(DropPhase.TOGETHER)
        Thread.sleep(700)
        val x = activity.window.decorView.width / 2
        val y = (tools.targetContext.resources.displayMetrics.xdpi * 68 / 25.4 * 0.68).toInt()
        shell("input swipe $x $y $x ${y - y / 5} 900")
        Thread.sleep(300)
        assertTrue("a small move sent it: $cues", DropCue.GRAB in cues && DropCue.SEND !in cues)
        shell("input swipe $x $y $x ${y / 3} 250")
        Thread.sleep(300)
        assertTrue("$cues", DropCue.SEND in cues)
    }

    @Test
    fun theReceiverShowsWhatArrives() {
        begin(DropSide.RECEIVER)
        tools.runOnMainSync { moment.change { setNear(true) } }
        Thread.sleep(900)
        tools.runOnMainSync { moment.change { peerMoved(DropMovement(0.4f, 0f, 1f)) } }
        Thread.sleep(300)
        picture("receiver-through")
        tools.runOnMainSync { moment.change { offered(); setReceived(1f) } }
        until(DropPhase.LANDED)
        tools.runOnMainSync { moment.change { saved() } }
        Thread.sleep(1_000)
        picture("receiver-landed")
        assertTrue("$cues", cues.containsAll(listOf(DropCue.LAND, DropCue.SAVED)))
    }

    @Test
    fun aGridSurvivesTheWay() {
        begin(DropSide.RECEIVER)
        val grid = ByteArray(16 * 16 * 3) { it.toByte() }
        assertArrayEquals(grid, DropPicture.gridOf(DropPicture.fromGrid(grid)!!))
        assertEquals(null, DropPicture.fromGrid(ByteArray(5)))
    }
}
