# Phase 3 game audio: 12-M2

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M2 — "viewer jitter target per mode (all four)". In game mode
a gunshot and its muzzle flash have to feel simultaneous, so the viewer holds as
little audio as the link allows: two frame durations plus the jitter it actually
measured, floored at 15 ms so a calm link does not underrun and capped at 40 ms
so a bad link does not turn into a half-second of delay. Desk mode keeps the
target it already had.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1101 tests, 0 failures (14 of them new) |
| `bash macos-host/build.sh` | Mac mini | `Build complete!` — Swift bindings regenerated |
| `cd apple-client-core && swift build && swift test` | Mac mini | 143 tests, 0 failures (14 of them new) |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `./android-client/build-native.sh` | Mac mini | Kotlin bindings regenerated |
| `./gradlew testDebugUnitTest` | Mac mini | 148 tests, 0 failures (13 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 28 tests, 0 failures |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `npm run check:ipc` | Mac mini | 49 commands checked, table matches |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc`, Windows 11, RTX 5070 | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 1010 tests, 0 failures |

**Not verified: the plan's rig check, which is "—" for this milestone.** M2 has
no rig check of its own; the audible result is M3's click-track measurement,
which needs a person with a microphone on each viewer.

## What the tests actually pin

`crates/viewer/src/audio_target.rs`, thirteen new Rust tests, several of them
against a **recorded arrival trace** — 60 packets of 10 ms Opus frames over a
2.4 GHz link with a 12-packet burst of retries in the middle:

| Test | What it proves |
|---|---|
| `desk_mode_keeps_its_own_target` | desk mode is untouched by the rule |
| `a_calm_link_gets_the_floor` | 10 ms frames and 1 ms of jitter is 21 ms |
| `a_link_with_no_jitter_at_all_still_gets_the_floor` | 5 ms frames would be 10 ms; the floor is 15 |
| `the_recorded_burst_raises_the_target_by_its_p95` | the trace's p95 is 12 ms, so the target is 32 |
| `a_bad_link_is_capped_at_the_ceiling` | 20 ms frames and 40 ms of jitter would be 80; the cap is 40 |
| `ten_millisecond_frames_hold_less_than_twenty` | the frame duration actually moves the target |
| `the_frame_duration_is_learned_from_the_wire` | the host varies it per mode; a zero is refused |
| `an_empty_window_is_no_jitter_not_a_panic` | a session that has not measured yet still streams |
| `the_window_forgets_an_old_outage` | two seconds of calm returns the target to the floor |
| `a_reset_returns_to_the_floor` | the desk target and frame duration survive a reset: they are settings, not measurements |
| `the_percentile_is_the_value_at_that_rank` | the histogram agrees with a sorted list |
| `the_window_keeps_only_its_newest_samples` | the ring is a window, not a total |
| `an_outage_lands_in_the_top_bucket_rather_than_overflowing` | a `u32::MAX` sample cannot index past the histogram |

The same recorded trace and the same numbers are asserted three times — in
Rust, in `AudioTargetTests.swift` (8 tests, through the FFI handle) and in
`AudioTargetRuleTest.kt` (7 tests) — so the three implementations cannot drift
apart silently. `TransitBaselineTests.swift` (6 tests) pins the baseline the
excess is measured against: one lucky second out of ten must not become the
anchor, because that is exactly the bug that made the video hold ratchet to its
ceiling.

`PlaybackClockTest.kt` gains six tests: game mode holds two frames, desk mode
keeps its own target, a jittery link holds more, a bad link is capped, switching
mode changes the target without a reset, and **game mode never delays the
video**.

## What changed

- `crates/viewer/src/audio_target.rs` (new): `AudioTarget`, `JitterWindow`, the
  floor/ceiling constants, and the recorded-trace tests.
- `crates/viewer-ffi/src/lib.rs`: `AudioTargetHandle` (observe, frame duration,
  p95, `target_ms(mode)`, reset).
- `apple-client-core/Sources/OynaStreamCore/TransitBaseline.swift` (new): the
  robust anchor the excess is measured against.
- `ios-client/Sources/Video/PlaybackClock.swift`: `startupDelayUs` is now the
  rule's answer for the current mode, and `observeAudio` feeds it.
- `ios-client/Sources/Audio/AudioPlayback.swift`: reports each packet's own
  duration, which is the frame duration the host is sending.
- `ios-client/Sources/Connection/ClientSession.swift`: the mode reaches the
  clock.
- `android-client/.../AudioTargetRule.kt` (new): the same rule, pure Kotlin.
- `android-client/.../PlaybackClock.kt`: an audio excess window, the mode, and
  the game-mode branch in `audioTargetNanos`.
- `android-client/.../AudioPlayer.kt`: passes the packet's own duration.
- `android-client/.../MainActivity.kt`: `updateClockMode()` wherever the mode
  changes.

## Three decisions worth keeping

**The rule is duplicated in Kotlin on purpose.** The Android JVM tests cannot
load the UniFFI native library, and a rule that is only tested on a device is a
rule that is not tested. `AudioTargetRule` mirrors the Rust rule and both assert
the same recorded trace, which is the same trade `DecodeRate` already makes.

**Two frame durations, not one.** A single frame of slack means every packet
that arrives one frame late is a gap, and Opus concealment on every other packet
is worse than 10 ms of delay.

**Game mode never delays the picture.** The plan says A/V sync in game mode
favours video. On Android the desk path plays audio against the video mapping
for lip sync; the game path does not, and `gameModeNeverDelaysTheVideo` pins
that the video target is identical in both modes.

## What is left of "all four"

The plan says all four viewers. Two are done (Android, iOS), and the Mac viewer
will use the same Rust rule when 09-M2 builds it — it is the same Swift core.

**WinUI has nothing to attach the target to yet.** Its `AudioPlayer` decodes
Opus and pushes PCM straight into an `AudioGraph` with no playout clock, so
there is no hold to set; the graph's own quantum is the buffer. Its half of M2
lands with the Rust audio player (plan 04 M4), and the rule is already shared,
so it will be one call.
