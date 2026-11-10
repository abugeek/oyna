package oyna.abugeek.mobile

import uniffi.oyna_viewer_ffi.SessionModeFfi

/**
 * The audio playout target a viewer holds, per session mode (plan 12 M2).
 *
 * In game mode a gunshot and its muzzle flash have to feel simultaneous, so the
 * target is two frame durations plus the jitter the viewer measured, floored at
 * 15 ms so a calm link does not underrun and capped at 40 ms so a bad link does
 * not turn into a half-second of delay. Desk mode keeps the target it already
 * had: a desktop session is not latency-critical and a larger hold is more
 * forgiving of a busy machine.
 *
 * This mirrors `crates/viewer/src/audio_target.rs`, which is the same rule for
 * the Apple and Windows viewers. It is duplicated here because the Android JVM
 * tests cannot load the UniFFI native library, and a rule that is only tested
 * on a device is a rule that is not tested. `AudioTargetRuleTest` and the Rust
 * `audio_target` tests assert the same recorded trace and the same numbers, so
 * the two cannot drift apart silently.
 */
object AudioTargetRule {
    /** The smallest game-mode target: below this a calm link underruns. */
    const val GAME_FLOOR_MS = 15L

    /** The largest game-mode target: above this the delay is audible. */
    const val GAME_CEILING_MS = 40L

    /**
     * How many frame durations the target covers.
     *
     * Two, not one: a single frame of slack means every packet that arrives one
     * frame late is a gap, and Opus concealment on every other packet is worse
     * than 10 ms of delay.
     */
    const val FRAME_DURATIONS = 2L

    /** The percentile of measured jitter the target covers. */
    const val JITTER_PERCENTILE = 0.95

    /**
     * The target to hold in [mode], in milliseconds.
     *
     * [deskMs] is the target desk mode keeps, unchanged. [frameDurationUs] is
     * the packet's own duration, which the host varies by mode: 20 ms in desk
     * mode, 10 ms in game mode. [jitterP95Us] is the measured arrival jitter.
     */
    fun targetMs(
        mode: SessionModeFfi,
        deskMs: Long,
        frameDurationUs: Long,
        jitterP95Us: Long,
    ): Long = when (mode) {
        SessionModeFfi.DESK -> deskMs
        SessionModeFfi.GAME -> {
            val framesMs = frameDurationUs.coerceAtLeast(0L) * FRAME_DURATIONS / 1_000L
            val jitterMs = jitterP95Us.coerceAtLeast(0L) / 1_000L
            (framesMs + jitterMs).coerceIn(GAME_FLOOR_MS, GAME_CEILING_MS)
        }
    }
}
