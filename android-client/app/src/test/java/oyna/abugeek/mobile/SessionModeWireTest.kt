package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.oyna_viewer_ffi.ModeSourceFfi
import uniffi.oyna_viewer_ffi.SessionModeFfi

/**
 * The `SET_MODE` packing, which both ends read.
 *
 * The mode is the low byte and the source the one above, so a value is
 * `mode | source << 8`. These are the same numbers the Rust `ModeCommand` and
 * the iOS viewer use; a drift here would be a viewer that disagrees with the
 * host about what it asked for.
 */
class SessionModeWireTest {
    @Test
    fun everyModeAndSourceRoundTrips() {
        for (mode in SessionModeFfi.entries) {
            for (source in ModeSourceFfi.entries) {
                val value = SessionModeWire.value(mode, source)
                assertEquals(mode, SessionModeWire.mode(value))
                assertEquals(source, SessionModeWire.source(value))
            }
        }
    }

    @Test
    fun theModeIsTheLowByteAndTheSourceAbove() {
        assertEquals(0, SessionModeWire.value(SessionModeFfi.DESK, ModeSourceFfi.MANUAL))
        assertEquals(1, SessionModeWire.value(SessionModeFfi.GAME, ModeSourceFfi.MANUAL))
        assertEquals(0x100, SessionModeWire.value(SessionModeFfi.DESK, ModeSourceFfi.CONTROLLER_CONNECTED))
        assertEquals(0x201, SessionModeWire.value(SessionModeFfi.GAME, ModeSourceFfi.HOST_FULLSCREEN))
        assertEquals(0x301, SessionModeWire.value(SessionModeFfi.GAME, ModeSourceFfi.AUTO))
    }

    @Test
    fun anUnknownModeOrSourceIsIgnoredRatherThanGuessedAt() {
        // A viewer that invented a mode would disagree with the host's table.
        assertNull(SessionModeWire.mode(2))
        assertNull(SessionModeWire.mode(0xFF))
        assertNull(SessionModeWire.source(4 shl 8))
        assertNull(SessionModeWire.source(0xFF shl 8))
    }
}
