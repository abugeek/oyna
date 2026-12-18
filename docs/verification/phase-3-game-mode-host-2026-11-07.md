# Phase 3 game mode on the host: 02-M2 remainder

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: what was left of the plan's M2 after the encoder reconfigure and the
refinement switch — the policy intent, the 10 ms audio frame, and the NACK
window at high refresh. The plan's rig check ("switch 20× in a session: no
reconnect, no keyframe, switch ≤ 1 s") still needs a person at the rig.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1109 tests, 0 failures (8 of them new) |
| `cd apple-client-core && swift build && swift test` | Mac mini | 143 tests, 0 failures |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `./gradlew testDebugUnitTest` | Mac mini | 148 tests, 0 failures |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 28 tests, 0 failures |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `npm run check:ipc` | Mac mini | 49 commands checked, table matches |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc`, Windows 11, RTX 5070 | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 1021 tests, 0 failures — including the three `crates/windows-host` audio tests that only compile on Windows |

**Not verified: the plan's rig check.** Switching 20× in a session and reading
back "no reconnect, no keyframe, switch ≤ 1 s" needs the rig and a person. The
audio half also needs a listener: the 10 ms frame is audible as a shorter
gunshot tail, not as a number.

## The three changes

### 10 ms audio frames in game mode

`crates/host/src/opus.rs` now takes a frame size. `OpusFrameEncoder::new` is the
20 ms desk encoder; `with_frame_samples` takes any size Opus can carry (2.5, 5,
10, 20, 40 or 60 ms) and refuses anything else. `crates/windows-host/src/audio.rs`
switches the capture chunk between 960 and 480 samples when the session mode
changes, and the switch happens **between chunks**: the pending buffer is
dropped rather than emitting a short frame, and the Opus stream starts a new
encoder because the predictor state of a 20 ms stream says nothing about a 10 ms
one.

The frame duration is already a field on the wire, so the viewer learns the new
size per packet and needs no protocol change.

| Test | What it proves |
|---|---|
| `a_ten_millisecond_frame_is_half_a_twenty` | the TOC byte is 0xF4 (CELT fullband 10 ms), and a 20 ms frame is refused |
| `a_ten_millisecond_stream_decodes_to_ten_millisecond_frames` | an independent decoder gets 480 samples back, 50 packets running |
| `ten_millisecond_frames_cost_about_the_same_bitrate` | twice the packets is not twice the bitrate |
| `a_frame_size_opus_cannot_carry_is_refused` | 500 samples is not a frame |
| `the_opus_stream_switches_frame_size_and_starts_a_new_encoder` | desk → game → desk, with the right TOC each time |
| `setting_the_same_frame_size_keeps_the_encoder` | an unchanged size does not restart the stream |
| `a_game_chunk_is_half_the_bytes_and_half_the_duration` | 960/20 ms against 480/10 ms |

The last three live in `crates/windows-host`, which is `#[cfg(windows)]`, so they
run on the rig rather than on the Mac.

### The policy intent follows the mode

Game mode asks the policy for `Latency` — frame rate over resolution — and desk
mode goes back to the person's own choice. Both viewers already had
`setIntent`; nothing called it. Now the mode change does, and only frame rate
and bitrate are applied: a geometry change would cost a reconnect, and the
switch is supposed to be free.

### The NACK window fits inside one frame at 120 fps and above

At 120 fps a frame is on screen for 8.3 ms, so a repair that arrives after the
frame's slot is useless. `NackPolicy::within_frame` caps the whole window — the
reorder grace plus every retry — at one frame interval, shrinking the retry
budget until the last request still fits, with a floor of one request. Below
120 fps the policy is returned unchanged: a 60 fps frame is on screen twice as
long, and the tuned four-attempt budget is what keeps a Wi-Fi burst from costing
a frame.

The frame interval reaches the policy from the hello ACK, on both the Rust
viewer (`UdpSession::frame_interval`) and the mobile receiver
(`opv2_receiver_set_frame_interval_us`).

| Test | What it proves |
|---|---|
| `a_sixty_hertz_frame_keeps_the_tuned_budget` | 60 fps is untouched |
| `a_hundred_and_twenty_hertz_frame_fits_the_whole_window` | grace + every retry ≤ 8.33 ms |
| `a_very_short_frame_still_asks_once` | 240 fps still asks, once |
| `an_unknown_frame_interval_changes_nothing` | no rate known, no change |

## What is still open in 02-M2

**Presentation** — "latest-wins, tearing/VRR where allowed" — is 08-M3's work
(WinUI tearing in full screen), not a separate switch here. The plan's table
lists it under game mode, but the mechanism is the presenter's, and it is
tracked there.

**The 20× rig switch** needs the rig and a person.
