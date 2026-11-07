package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The pointer-capture state machine, which is the plan's check for 07-M5.
 *
 * Capture is easy to get stuck in, so the rules for leaving are as much a part
 * of this as the rules for entering.
 */
class PointerCaptureTest {
    @Test
    fun aRequestIsNotRepeatedWhileItIsInFlight() {
        val capture = PointerCapture()
        assertTrue(capture.request())
        assertEquals(PointerCapture.State.Requested, capture.state)
        // The window answers once; a second request would only race the first.
        assertFalse(capture.request())
    }

    @Test
    fun aGrantedRequestIsCaptured() {
        val capture = PointerCapture()
        capture.request()
        assertTrue(capture.captured())
        assertTrue(capture.isCaptured)
        assertNull(capture.reason)
        // A second grant is not a change.
        assertFalse(capture.captured())
    }

    @Test
    fun aRefusalIsRememberedAndNotRetried() {
        val capture = PointerCapture()
        capture.request()
        assertTrue(capture.denied("the window is not focused"))
        assertEquals(PointerCapture.State.Denied, capture.state)
        assertEquals("the window is not focused", capture.reason)
        assertFalse(capture.isCaptured)
        // The same refusal twice is not a change, so the message is not shown
        // again for one failed request.
        assertFalse(capture.denied("the window is not focused"))
    }

    @Test
    fun aRefusalCanBeAskedAgain() {
        val capture = PointerCapture()
        capture.request()
        capture.denied("not focused")
        // A person who focuses the window and tries again must be able to.
        assertTrue(capture.request())
        assertEquals(PointerCapture.State.Requested, capture.state)
        assertNull(capture.reason)
    }

    @Test
    fun releasingFromIdleIsNotAChange() {
        val capture = PointerCapture()
        assertFalse(capture.release("nothing to release"))
        assertNull(capture.reason)
    }

    @Test
    fun releasingFromCapturedRecordsWhy() {
        val capture = PointerCapture()
        capture.request()
        capture.captured()
        assertTrue(capture.release("the toolbar button"))
        assertEquals(PointerCapture.State.Idle, capture.state)
        assertEquals("the toolbar button", capture.reason)
    }

    @Test
    fun losingFocusAlwaysReleases() {
        val capture = PointerCapture()
        capture.request()
        capture.captured()
        assertTrue(capture.focusLost())
        assertFalse(capture.isCaptured)
        assertEquals("focus lost", capture.reason)
    }

    @Test
    fun escapeMustBeHeldBeforeItTakesThePointerBack() {
        val capture = PointerCapture()
        capture.request()
        capture.captured()
        // A tap must reach the game: Escape is its own menu key.
        assertFalse(capture.escapeDown(1_000))
        assertTrue(capture.escapeHeld)
        assertFalse(capture.escapeDown(1_500))
        assertTrue(capture.escapeDown(2_000))
    }

    @Test
    fun aTapOfEscapeDoesNotTakeThePointerBack() {
        val capture = PointerCapture()
        capture.request()
        capture.captured()
        capture.escapeDown(1_000)
        capture.escapeUp()
        assertFalse(capture.escapeHeld)
        // The next press starts its own hold rather than continuing the old one.
        assertFalse(capture.escapeDown(1_100))
    }

    @Test
    fun escapeDoesNothingWhenThePointerIsNotCaptured() {
        val capture = PointerCapture()
        assertFalse(capture.escapeDown(1_000))
        assertFalse(capture.escapeHeld)
    }

    @Test
    fun releasingClearsAHeldEscape() {
        val capture = PointerCapture()
        capture.request()
        capture.captured()
        capture.escapeDown(1_000)
        capture.release("the toolbar button")
        assertFalse(capture.escapeHeld)
    }
}
