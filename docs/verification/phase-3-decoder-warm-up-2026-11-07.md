# Phase 3 decoder warm-up: 08-M6

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M6 — "decoder warm-up and `decodeFpsMax`". A decoder's
advertised frame rate is a capability range, not a measurement: a phone that
says it does 120 fps at 1080p may do 90 with a game's bitrate and its own
thermal budget. The viewer now measures the first second of a session, caches
the result per codec and size, and never offers a frame rate above what it
measured.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1087 tests, 0 failures (16 of them new) |
| `bash macos-host/build.sh` | Mac mini | `Build complete!` — Swift bindings regenerated |
| `cd apple-client-core && swift build && swift test` | Mac mini | 129 tests, 0 failures (5 of them new) |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `./android-client/build-native.sh` | Mac mini | Kotlin bindings regenerated |
| `./gradlew testDebugUnitTest` | Mac mini | 135 tests, 0 failures (6 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 28 tests, 0 failures |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `npm run check:ipc` | Mac mini | 49 commands checked, table matches |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc`, Windows 11, RTX 5070 | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 996 tests, 0 failures |

**Not verified: the plan's rig check, "a 120 Hz phone and the panel both at
their max, with the measured ceiling in the log".** That is a device pass: the
TFY-LX1 is a 60 Hz phone, so its warm-up can only ever measure 60. The
measurement path itself is exercised by the tests below; what is owed is a
session on a high-refresh device with the `decode budget:` line read back.

## What the tests actually pin

`crates/viewer/src/decode_budget.rs`, thirteen new Rust tests:

| Test | What it proves |
|---|---|
| `an_unmeasured_decoder_is_allowed_everything` | a device we have not measured must not be blocked from streaming at all |
| `a_measurement_is_kept_per_codec_and_size` | 1080p H.264 says nothing about 720p HEVC |
| `a_later_measurement_wins` | a re-measure replaces the old one instead of averaging |
| `the_policy_asks_for_nine_tenths_of_what_was_measured` | the 90 % safety margin, so a measurement is not a promise |
| `a_measurement_is_clamped_into_range` | a nonsense rate cannot become a ceiling |
| `a_warm_up_that_saw_too_few_frames_is_not_a_measurement` | two frames in a second is a stall, not a rate |
| `a_warm_up_that_took_no_time_is_not_a_measurement` | no division by zero, and no infinite rate |
| `a_warm_up_reports_the_rate_it_saw` | the arithmetic |
| `a_warm_up_is_clamped_into_range` | the same clamp on the way in |
| `a_budget_survives_the_json_round_trip` | the cache survives the app |
| `a_budget_that_is_not_a_budget_is_an_error` | a corrupt cache is refused, not guessed at |
| `a_stored_budget_is_repaired_on_read` | an out-of-range stored value is clamped, not dropped |
| `the_codec_names_are_stable` | the JSON keys are a storage format, so they cannot drift |

`crates/viewer-ffi/src/lib.rs`, three new FFI tests: the handle records and
answers through the boundary, a bad budget is a typed error rather than a
panic, and `decode_warm_up_fps` measures through the boundary.

`DecodeRateTest.kt` (six) and `DecodeRateTests.swift` (five) pin the same rule
on both viewers: an unmeasured decoder is offered everything, a measured one is
offered only what it can do, a ceiling above every rung offers them all, and a
ceiling below every rung still offers the lowest — a decoder that measured
below every rung still has to stream.

## What changed

- `crates/viewer/src/decode_budget.rs` (new): `DecodeBudget`, `DecodeCodec`,
  `DecodeMeasurement`, `warm_up_fps`, `allows`, `ceiling`, JSON round trip.
- `crates/viewer-ffi/src/lib.rs`: `DecodeCodecFfi`, `DecodeBudgetHandle`,
  `decode_warm_up_fps`, `ViewerFfiError::BadBudget`.
- `apple-client-core/Sources/OynaStreamCore/DecodeRate.swift` (new): the rule
  the picker follows.
- `ios-client/Sources/Video/DecodeBudgetStore.swift` (new): the cache.
- `ios-client/Sources/Video/VideoDecoder.swift`: counts frames for the first
  second and reports the rate once.
- `ios-client/Sources/Connection/{StreamCallbacks,StreamEngine,ClientSession}.swift`:
  the measurement reaches the session, which records it and re-reads the
  ceiling.
- `ios-client/Sources/Connection/StreamSettingsView.swift`: the frame-rate
  picker drops the rates the decoder cannot keep up with.
- `android-client/.../DecodeBudgetStore.kt` (new), `DecodeRate` (new),
  `VideoDecoder.kt`, `MainActivity.kt`: the same, on Android.

## Two decisions worth keeping

**The first frame starts the clock, not the session.** A decoder that waited
two seconds for a keyframe did not spend them decoding; counting them would
report a rate a third of the truth. Both viewers start the warm-up on the first
decoded frame.

**Unmeasured is not a limit.** A device we have not measured is offered every
rate, because the first session is how it gets measured. Blocking an unmeasured
decoder would mean a new phone could never stream at all.
