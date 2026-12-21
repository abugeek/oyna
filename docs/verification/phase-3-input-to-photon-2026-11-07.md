# 14-M7 — Input-to-photon tagging

Date: 2026-11-07. Plan:
[14-beyond-the-competition](../../plans/phase-3/14-beyond-the-competition.md),
moment 7 "Live latency, honestly". Milestone M7.

## The idea

Every competitor shows encoder and network statistics. None of them measures
what the player feels, because none of them can: it needs both ends.

The host records which input sequence it had applied when each frame was
captured and sends it with the frame. The viewer knows when it sent that
sequence, so the difference is the whole path — injection, the game's own render
up to the moment of capture, capture, encode, network, decode and present —
measured for every frame, all session long, without a camera.

The game's render time is included only for the part that falls between
injection and capture. A game that renders a frame in 20 ms and is captured 5 ms
after the input was applied contributes 5 ms, not 20. That is why the label says
"input to picture" rather than "input to game response".

## The wire

The tag is a fourth optional field in the OYN2 header, not the OYN1 one: game
mode is UDP, and tagging the TCP path would measure the wrong thing.

`PacketHeader` gains `input_seq: Option<u32>` and `PacketFlags::INPUT_SEQ`
(`0x40`). The optional fields are appended in a fixed order — send time, then
input sequence — and the flags say which are present:

| `header_len` | Fields |
|---|---|
| 44 | base |
| 48 | base + send time, or base + input sequence |
| 52 | base + send time + input sequence |

**This fixed a latent inconsistency.** `parse` used to infer the send-time field
from `header_len >= 48` while `write_into` set `SEND_TIME` from the field. With
one optional field the two agreed by accident; with two they cannot, because a
48-byte header could mean either. The flags are now authoritative and
`header_len` is only the total, so a reader that does not know a field exists
still skips it correctly. `write_into` derives the flags from the fields, so the
wire can never disagree with itself.

A tagged frame's payload budget shrinks by four bytes rather than the datagram
growing past the MTU: `Fragmenter::fragment` computes the budget per frame from
whether the frame carries a tag.

A retransmitted packet is re-fragmented from the sender's cache and carries no
tag, so the reassembler adopts the first tag it sees rather than treating a
later `None` as a disagreement.

## The host

`crates/host/src/input_tag.rs` — `InputTag`, a lock-free `AtomicU64` holding the
highest applied sequence (stored as `seq + 1` so zero means "nothing yet"). The
input path notes it, the video path reads it when a frame is captured.

`InputPipeline::accept` now reports `highest_seq`: the highest sequence it
actually applied in that call, not the highest it received. An event held behind
a gap is not applied, so it must not tag a frame.

`MediaSink` stamps every OYN2 frame with `input_tag.get()`. The OYN1 TCP path
carries no tag — desk mode is not the measurement.

## The viewer

`crates/viewer/src/latency.rs` — `InputToPhoton`, a rolling window of 120
samples with nearest-rank p50 and p95. Nearest-rank, not interpolation: a
latency percentile should be a number that actually happened.

`SessionShared` keeps the send times (256 sequences, a quarter of a second at a
thousand events per second) and the meter. `InputQueue::accept` now reports the
sequences it handed out, so `InputSender` can record when each left.

`AccessUnit` gains `input_seq`, so a shell that presents the frame itself can
close the measurement at the present with
`SessionHandle::report_frame_ready(seq, at)`. The reader closes it at
frame-ready, which is the honest lower bound available inside the core.

`SessionHandle::input_to_photon()` returns an `InputToPhotonSnapshot` with the
last sample, the sample count, p50 and p95.

## Tests

| Test | Asserts |
|---|---|
| `roundtrip_with_input_seq_preserves_the_tag` | a tag alone round-trips, sits at offset 44, and sets the flag |
| `roundtrip_with_both_optional_fields_keeps_them_apart` | send time at 44..48, tag at 48..52 |
| `a_tagged_header_that_is_too_short_is_rejected` | a flag promising a field the length does not cover is an error |
| `an_untagged_header_is_still_forty_four_bytes` | the untagged path is unchanged |
| `a_tagged_frame_stays_within_the_datagram_budget` | every datagram stays inside the MTU and carries the tag |
| `an_untagged_frame_carries_no_tag` | — |
| `carries_the_input_tag_through_to_the_completed_frame` | fragmenter → reassembler → `CompletedFrame.input_seq` |
| `an_untagged_frame_reports_no_input_tag` | — |
| `InputTag` ×4 | nothing yet is `None`, sequence 0 is real, the highest wins, `u32::MAX` round-trips |
| `InputToPhoton` ×5 | nearest-rank percentiles, the 120-sample window, an empty window, a single sample |

## Verification

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean (excluding `oyna-tauri` and `oyna-windows-host`, which need the rig) |
| `cargo test --workspace` (Mac) | 1158 tests, 0 failures |
| `cargo clippy --workspace --all-targets -- -D warnings` (rig `win-pc`) | exit 0 |
| `cargo test --workspace` (rig `win-pc`) | 1141 tests, 0 failures |

The rig run matters here: `crates/windows-host` depends on `oyna-transport` and
cannot be type-checked on the Mac, so the header change is only proven to compile
for Windows by that run. Rig master stayed at `c4d5038a`; the worktree and bundle
were removed afterwards.

## What is not done

- **The camera cross-check.** The milestone's rig check is "±3 ms vs camera",
  which needs the owner, a high-speed camera and a live game. The measurement
  itself is complete and tested; the agreement with the camera is not measured.
- **No shell reads it yet.** `SessionHandle::input_to_photon()` exists and is
  tested; the WinUI, Mac, iPad and Android stats overlays do not call it.
- **The OYN1 TCP path is untagged.** `VideoHeader` has three reserved bytes after
  the flags byte that could carry a 24-bit sequence if desk mode ever needs it.
  It does not today: the plan scopes this to game mode.
