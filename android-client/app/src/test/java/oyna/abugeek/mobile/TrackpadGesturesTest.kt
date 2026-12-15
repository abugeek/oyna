package oyna.abugeek.mobile

import oyna.abugeek.mobile.TrackpadGestures.Action
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TrackpadGesturesTest {
    private fun pad() = TrackpadGestures(slopPx = 10f, speed = 2f)

    @Test
    fun aQuickTapClicks() {
        val pad = pad()
        assertTrue(pad.down(100f, 100f, 0).isEmpty())
        assertEquals(listOf(Action.Click(1)), pad.up(120))
    }

    @Test
    fun aSlowPressDoesNotClick() {
        val pad = pad()
        pad.down(100f, 100f, 0)
        assertTrue(pad.up(900).isEmpty())
    }

    @Test
    fun movingPastTheSlopMovesThePointerWithoutPressing() {
        val pad = pad()
        pad.down(100f, 100f, 0)
        assertTrue("inside the slop nothing moves", pad.move(104f, 100f).isEmpty())
        assertEquals(listOf(Action.Move(40f, 0f)), pad.move(120f, 100f))
        assertEquals(listOf(Action.Move(10f, 6f)), pad.move(125f, 103f))
        assertTrue("a move is not a click", pad.up(100).isEmpty())
    }

    @Test
    fun tapThenHoldDrags() {
        val pad = pad()
        pad.down(0f, 0f, 0)
        pad.up(100)
        assertEquals(listOf(Action.Press(1)), pad.down(0f, 0f, 250))
        assertEquals(listOf(Action.Move(40f, 0f)), pad.move(20f, 0f))
        assertEquals(listOf(Action.Release(1)), pad.up(900))
        assertTrue("a later touch is a fresh gesture", pad.down(0f, 0f, 1_000).isEmpty())
    }

    @Test
    fun aSecondFingerEndsADragWithARelease() {
        val pad = pad()
        pad.down(0f, 0f, 0)
        pad.up(50)
        pad.down(0f, 0f, 100)
        assertEquals(listOf(Action.Release(1)), pad.cancel())
        assertTrue(pad.up(200).isEmpty())
    }

    @Test
    fun aTwoFingerTapRightClicks() {
        val pad = pad()
        assertEquals(listOf(Action.Click(2)), pad.twoFingerTap(150, moved = false))
        assertTrue(pad.twoFingerTap(150, moved = true).isEmpty())
        assertTrue(pad.twoFingerTap(2_000, moved = false).isEmpty())
    }
}
