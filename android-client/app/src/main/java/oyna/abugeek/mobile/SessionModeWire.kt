package oyna.abugeek.mobile

import uniffi.oyna_viewer_ffi.ModeSourceFfi
import uniffi.oyna_viewer_ffi.SessionModeFfi

/**
 * The wire encoding of one `SET_MODE` (control 28).
 *
 * The mode and the source ride the ordinary five-byte control payload packed
 * into its value: mode in the low byte, source above. This is the same packing
 * the Rust `ModeCommand` uses, and the same one the iOS viewer uses, so the
 * three ends agree without a table each.
 *
 * An unknown mode or source is ignored rather than guessed at: a viewer that
 * invented one would disagree with the host's table.
 */
object SessionModeWire {
    /** The control value for a mode and its source. */
    fun value(mode: SessionModeFfi, source: ModeSourceFfi): Int =
        modeId(mode) or (sourceId(source) shl 8)

    /** The mode in a control value, or `null` when it is not one this build knows. */
    fun mode(value: Int): SessionModeFfi? = when (value and 0xFF) {
        0 -> SessionModeFfi.DESK
        1 -> SessionModeFfi.GAME
        else -> null
    }

    /** The source in a control value, or `null` when it is not one this build knows. */
    fun source(value: Int): ModeSourceFfi? = when ((value shr 8) and 0xFF) {
        0 -> ModeSourceFfi.MANUAL
        1 -> ModeSourceFfi.CONTROLLER_CONNECTED
        2 -> ModeSourceFfi.HOST_FULLSCREEN
        3 -> ModeSourceFfi.AUTO
        else -> null
    }

    private fun modeId(mode: SessionModeFfi): Int = when (mode) {
        SessionModeFfi.DESK -> 0
        SessionModeFfi.GAME -> 1
    }

    private fun sourceId(source: ModeSourceFfi): Int = when (source) {
        ModeSourceFfi.MANUAL -> 0
        ModeSourceFfi.CONTROLLER_CONNECTED -> 1
        ModeSourceFfi.HOST_FULLSCREEN -> 2
        ModeSourceFfi.AUTO -> 3
    }
}
