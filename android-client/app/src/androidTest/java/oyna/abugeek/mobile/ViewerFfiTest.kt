package oyna.abugeek.mobile

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.oyna_viewer_ffi.ModePolicyHandle
import uniffi.oyna_viewer_ffi.ModeSourceFfi
import uniffi.oyna_viewer_ffi.PadKindFfi
import uniffi.oyna_viewer_ffi.PadMapperHandle
import uniffi.oyna_viewer_ffi.PadSessionHandle
import uniffi.oyna_viewer_ffi.RawPadReport
import uniffi.oyna_viewer_ffi.OrientationFfi
import uniffi.oyna_viewer_ffi.SessionModeFfi
import uniffi.oyna_viewer_ffi.TouchControlFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle

/**
 * Proves the shared viewer logic is reachable from Kotlin through JNI.
 *
 * These run on a device because the Rust library is an Android `.so`: a JVM
 * test would only prove the bindings compile, not that the symbols resolve and
 * the frames come back. The assertions are about the wire bytes, because those
 * are what the host reads.
 */
@RunWith(AndroidJUnit4::class)
class ViewerFfiTest {
    private fun typeOf(frame: ByteArray): Int {
        assertEquals("OYN1", String(frame, 0, 4, Charsets.US_ASCII))
        return frame[4].toInt() and 0xFF
    }

    @Test
    fun attachReturnsAPadAttachFrame() {
        val session = PadSessionHandle()
        val frame = session.attach(0u, PadKindFfi.XBOX, "Test Pad")
        assertNotNull(frame)
        assertEquals(TYPE_PAD_ATTACH, typeOf(frame!!))
        assertEquals(1, session.count().toInt())
    }

    @Test
    fun aSecondAttachForTheSamePadSendsNothing() {
        val session = PadSessionHandle()
        assertNotNull(session.attach(0u, PadKindFfi.XBOX, "Test Pad"))
        assertNull(session.attach(0u, PadKindFfi.XBOX, "Test Pad"))
    }

    @Test
    fun detachReturnsAPadDetachFrame() {
        val session = PadSessionHandle()
        session.attach(0u, PadKindFfi.XBOX, "Test Pad")
        val frame = session.detach(0u)
        assertNotNull(frame)
        assertEquals(TYPE_PAD_DETACH, typeOf(frame!!))
        assertEquals(0, session.count().toInt())
        assertNull(session.detach(0u))
    }

    @Test
    fun aReportBecomesAGamepadFrame() {
        val session = PadSessionHandle()
        session.attach(0u, PadKindFfi.XBOX, "Test Pad")
        val accepted = session.update(
            RawPadReport(
                pad = 0u,
                kind = PadKindFfi.XBOX,
                buttons = PadButtons.A.toUInt(),
                leftTrigger = 0f,
                rightTrigger = 0f,
                leftStickX = 0f,
                leftStickY = 0f,
                rightStickX = 0f,
                rightStickY = 0f,
            ),
        )
        assertTrue(accepted)
        val due = session.due(1_000u)
        assertEquals(1, due.size)
        assertEquals(TYPE_GAMEPAD, typeOf(due[0]))
    }

    @Test
    fun aReportForAnUnattachedPadIsDropped() {
        val session = PadSessionHandle()
        val accepted = session.update(
            RawPadReport(
                pad = 3u,
                kind = PadKindFfi.XBOX,
                buttons = 0u,
                leftTrigger = 0f,
                rightTrigger = 0f,
                leftStickX = 0f,
                leftStickY = 0f,
                rightStickX = 0f,
                rightStickY = 0f,
            ),
        )
        assertTrue(!accepted)
    }

    @Test
    fun theMapperSwapsASwitchPadsFaceButtons() {
        val mapper = PadMapperHandle(PadKindFfi.SWITCH)
        // A Switch pad's bottom button is B; the mapper turns it into A.
        val snapshot = mapper.map(
            RawPadReport(
                pad = 0u,
                kind = PadKindFfi.SWITCH,
                buttons = PadButtons.B.toUInt(),
                leftTrigger = 0f,
                rightTrigger = 0f,
                leftStickX = 0f,
                leftStickY = 0f,
                rightStickX = 0f,
                rightStickY = 0f,
            ),
        )
        assertEquals(PadButtons.A, snapshot.buttons.toInt() and PadButtons.A)
    }

    @Test
    fun rumbleIsDrivenAndExpires() {
        val session = PadSessionHandle()
        session.attach(0u, PadKindFfi.XBOX, "Test Pad")
        val level = session.rumble(0u, 40_000u, 20_000u, 100u, 1_000u)
        assertNotNull(level)
        assertEquals(40_000, level!!.low.toInt())
        // A repeat of the same level is not a new drive.
        assertNull(session.rumble(0u, 40_000u, 20_000u, 100u, 1_050u))
        // Past the ttl the motors stop on their own.
        val expired = session.expireRumble(1_200u)
        assertEquals(1, expired.size)
        assertEquals(0, expired[0].low.toInt())
    }

    @Test
    fun aManualChoicePinsTheModeAndAnAutomaticSourceIsIgnored() {
        val policy = ModePolicyHandle()
        assertEquals(SessionModeFfi.GAME, policy.apply(SessionModeFfi.GAME, ModeSourceFfi.MANUAL, 0u))
        assertTrue(policy.pinned())
        // A pad attaching while the person has pinned Desk must not move it.
        assertNull(policy.apply(SessionModeFfi.GAME, ModeSourceFfi.CONTROLLER_CONNECTED, 1_000u))
        assertEquals(SessionModeFfi.GAME, policy.mode())
    }

    @Test
    fun clearingThePinHandsTheModeBackToTheAutomaticSources() {
        val policy = ModePolicyHandle()
        policy.apply(SessionModeFfi.DESK, ModeSourceFfi.MANUAL, 0u)
        assertTrue(policy.pinned())
        // A pad is attached, so Auto goes straight to game mode.
        policy.apply(SessionModeFfi.GAME, ModeSourceFfi.CONTROLLER_CONNECTED, 1_000u)
        assertEquals(SessionModeFfi.GAME, policy.clearPin(2_000u))
        assertTrue(!policy.pinned())
        assertEquals(SessionModeFfi.GAME, policy.mode())
    }

    @Test
    fun leavingGameModeWaitsForBothSourcesToBeGone() {
        val policy = ModePolicyHandle()
        policy.apply(SessionModeFfi.GAME, ModeSourceFfi.CONTROLLER_CONNECTED, 0u)
        assertEquals(SessionModeFfi.GAME, policy.mode())
        // The pad goes away, but the ten-second rule has not run yet.
        policy.apply(SessionModeFfi.DESK, ModeSourceFfi.CONTROLLER_CONNECTED, 1_000u)
        assertEquals(SessionModeFfi.GAME, policy.mode())
        assertNull(policy.tick(5_000u))
        assertEquals(SessionModeFfi.DESK, policy.tick(20_000u))
    }

    @Test
    fun theDefaultLayoutHitTestsWhereItDraws() {
        // The defaults are Rust; this proves the Kotlin geometry reads them the
        // way they were written, which is the join a screenshot test would miss.
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.LANDSCAPE)
        val state = TouchPadState(layout.entries(), layout.leftStick(), layout.rightSide())
        state.setViewport(2000, 1000)

        val a = layout.placement(TouchControlFfi.A)!!
        assertTrue(state.down(0, a.x * 2000f, a.y * 1000f))
        assertEquals(TouchControlFfi.A, state.ownerOf(0))
        assertEquals(PadButtons.A, state.reading().buttons and PadButtons.A)

        val stick = layout.placement(TouchControlFfi.LEFT_STICK)!!
        assertTrue(state.down(1, stick.x * 2000f, stick.y * 1000f))
        assertEquals(TouchControlFfi.LEFT_STICK, state.ownerOf(1))
    }

    @Test
    fun aLayoutSurvivesTheJsonRoundTrip() {
        val layout = TouchLayoutHandle.defaultFor(OrientationFfi.PORTRAIT)
        val restored = TouchLayoutHandle.fromJson(layout.toJson())
        assertEquals(layout.entries().size, restored.entries().size)
        assertEquals(OrientationFfi.PORTRAIT, restored.orientation())
    }

    private companion object {
        const val TYPE_GAMEPAD = 16
        const val TYPE_PAD_ATTACH = 38
        const val TYPE_PAD_DETACH = 39
    }
}
