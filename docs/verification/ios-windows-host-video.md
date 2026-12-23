# iPhone video from the Windows host (2026-10-24)

Rig: iPhone 15 Pro Max on Wi-Fi, unpaired OYN2 UDP, H.264, Windows host debug
build `--fps 30 --bitrate 8000`, 2560x1440 monitor scaled to 1280x720, mostly
static desktop. The client asks for 1280x720 at 60 fps and 20 Mbps.

## Cause

1. NVENC ran CBR with no VBV size set. After each encoder (re)start, single
   frames reached 180-300 KB, about ten frame budgets at 5-7 Mbps. Normal frames
   were 40 B (P) to ~4.7 KB (IDR).
2. The iOS client reads UDP through two queues capped at 128 datagrams
   (`UDPTransport.datagrams`, the `StreamEngine` event stream). A 250-datagram
   paced burst overflowed them. The client then NACKed, dropped the frame and
   rebuilt its VideoToolbox session, which pushed decode time to 68 ms.
3. The receiver reports showed loss, so ABR lowered the bitrate. On Windows,
   every bitrate change restarts NVENC, and that sent another burst. Each
   parity-only "Hold" decision also forced an IDR. The bitrate fell from 8 Mbps
   to 1.5 Mbps in 60 s and never recovered.

The macOS host never hit this loop. VideoToolbox changes bitrate in place and
caps peaks at 1.5x.

## Fix (Windows host)

- NVENC VBV = 2 frame budgets (`vbv_buffer_bits`), on both the DXGI and WGC
  paths. nvenc 0.1.0 keeps these fields private. They are written by layout
  position, and const asserts pin the offsets.
- ABR decisions that change only FEC parity leave NVENC alone and send no IDR
  (`store_encoder_target`).
- OYN2 sender stats are logged every 10 s and at session end.
- iOS: `udpQueueDrops` in the stream metrics counts datagrams dropped by the
  app's bounded queues. Before, these drops were not counted.

## Runs (30 s unless noted)

| Host build | fps at end | frames | dropped | iOS queue drops | host retransmits | ABR restarts | decode ms |
|---|---|---|---|---|---|---|---|
| before, run 1 (60 s) | 28.7 | 171* | 13 | - | 2850 | 9 | 14 |
| before, run 3 | 2.0 | 696 | 20 | 1158 | 1692 | 9 | 68 |
| after, run 4 | 29.9 | 1048 | 0 | 0 | 72 | 1 | 9.5 |
| after, run 5 (45 s) | 30.0 | 1470 | 0 | 0 | 0 | 0 | 3.1 |

\* the app counted 3 reconnects in run 1, so its frame counter restarted.

After the fix, the largest frame after an NVENC restart was 46 KB (VBV ~57 KB).
The "existing connection was forcibly closed" line at the end of each run is the
runner relaunching the app. It is not a client watchdog.

Not covered: a high-motion desktop (the motion window in run 5 did not reach the
captured monitor), and paired sessions.

## iOS client burst hardening (2026-10-24)

Branch `claude/ios-udp-burst-hardening`, on top of 6a0b697.

- Both receive queues (`UDPTransport.datagrams` and the `StreamEngine` event
  stream) now hold `ReceiveQueue.datagramCapacity` = 873 datagrams, about
  1 MB of full 1200-byte datagrams, instead of 128. The event stream gets 64
  more slots for TCP chunks and ticks.
- A lost frame reported by `receiver.poll()` now calls
  `VideoDecoder.awaitKeyframe()`. The VideoToolbox session and its parameter
  sets stay. Only delta frames are skipped until the next IDR
  (`KeyframeGate`, apple-client-core). `reset()` is still used for decode
  errors.
- New metrics: `skippedFrames` (delta frames the gate skipped) and
  `decoderResets` (sessions rebuilt after a decode error).
- Tests: `VideoRecoveryTests` (queue sizing, gate after loss, failed IDR,
  repeated loss). `swift test`: 29 pass.

The Rust OYN2 reorderer already drops delta frames after a gap and restarts at
the next keyframe, so `skippedFrames` stayed 0 in every run. The gate is a
backstop. The gain is that a lost frame no longer destroys the decoder.

Runs (iPhone 15 Pro Max, Wi-Fi, same Windows host settings as above; the
macOS host is the live nightly host, paired, 60 fps, 6 Mbps):

| Host | Length | fps at end | frames | dropped | iOS queue drops | decoder resets | decode ms | host notes |
|---|---|---|---|---|---|---|---|---|
| Windows, VBV cap (6a0b697) | 30 s | 30.0 | 982 | 0 | 0 | 0 | 9.2 | 335 retransmits |
| Windows, VBV cap (6a0b697) | 60 s | 29.9 | 1924 | 0 | 0 | 0 | 10.6 | 251 retransmits, largest frame 48 KB |
| Windows, VBV cap removed (stress) | 60 s | 21.9 | 1717 | 18 | 0 | 0 | 6.7 | frames up to 277 KB, 2999 retransmits, sender dropped 54 frames, ABR fell to 1 Mbps |
| macOS, paired UDP | 30 s | 57.8 | 1956 | 1 | 0 | 0 | 6.7 | |
| macOS, paired UDP | 60 s | 57.6 | 3692 | 1 | 0 | 0 | 6.7 | |

The stress host is 6a0b697 with the VBV write set to 0 (the NVENC default
before the fix). It was built only for this run and not committed. It
reproduces the bursts behind "before, run 3" (2.0 fps, 1158 queue drops,
68 ms decode). With the new client, the same bursts caused no queue drops and
no decoder rebuilds, and decode time stayed at 6.7 ms. The remaining loss was
on the host: its sender dropped frames under backpressure, and ABR still
lowered the bitrate. The VBV cap fixes that on the host side.

Rig note: when you restart a Windows host, check that port 5901 is listening
first. If the bind fails, `/tmp/ios-run.sh` pulls the metrics file of the
previous app instance, which keeps updating until its own host goes away.

### Follow-up runs: motion, injected loss, paired

All against the Windows host with the VBV cap, `--fps 30 --bitrate 8000`.

| Run | Length | fps at end | frames | dropped | iOS queue drops | decoder resets | decode ms | host notes |
|---|---|---|---|---|---|---|---|---|
| High motion, UDP | 60 s | 25.8 | 1895 | 1 | 0 | 0 | 9.1 | capture 36-38 fps, frames 11-33 KB, 802 retransmits, 9 ABR decreases to 1.85 Mbps |
| Injected burst loss, UDP | 54 s | 29.9 | 1565 | 11 | 0 | 0 | 5.1 | 29 packets dropped after repair, 727 retransmits, ABR to 1 Mbps and 640x360 |
| Paired, TLS 1.3 + AES-GCM UDP | 71 s | 29.9 | 2128 | 0 | 0 | 0 | 7.9 | 110 retransmits, 7 ABR decreases to 2.56 Mbps |

- High motion: a full-screen WinForms window redrew scrolling stripes and 40
  random coloured blocks every 16 ms on the captured monitor.
- Injected loss: a throwaway host build (not committed) dropped paced
  datagrams in `send_paced`. Each one had a 0.5% chance of starting a
  30-datagram burst drop, about 15% of packets, retransmits included. Each of
  the 11 lost frames went through `awaitKeyframe()`, and none rebuilt the
  decoder. The resolution change to 640x360 brings new parameter sets, so the
  decoder makes a new session for it. That is expected and is not counted in
  `decoderResets`.
- The Swift gate still skipped 0 frames. The OYN2 reorderer releases frames
  only from a keyframe after a gap (`receiver.rs` `push`/`flush`), so the gate
  cannot see a delta frame after a loss on this path. It can still matter
  after a decode-error reset, or if the reorderer changes.
- Paired: the pairing code came from a new scratch identity created with
  `--pairing-key-file`. No failures on the client side.

Open issue (host ABR, not the client): in the motion and paired runs, the
host's ABR kept lowering the bitrate (7-9 times, down to 1.9-2.6 Mbps) while
the phone lost 0-1 frames. Fixed below in "Host ABR: loss-free decreases".

Rig notes: the phone screen must stay on. In one run the app launched but
connected 70 s later, and `/tmp/ios-run.sh` returned the previous instance's
metrics. Check that the host log's session start matches the run window.

## Host ABR: loss-free decreases (2026-10-24)

Branch `claude/abr-loss-free-decreases`, on top of 6e59cb0.

### Cause

The host now logs which input fired (`trigger`, `loss_per_mille`,
`nack_per_mille`, `rtt_ms`, `rtt_floor_ms`, `gap_p95_ms`, `received` on
"ABR reconfiguring NVENC"). On a 60 s static run with the old controller, 10
decreases took 8 Mbps to 1.57 Mbps with 0 dropped frames:

- 6 x `Rtt`: one report at 45-70 ms between reports at 15-25 ms. The iPhone
  reports one TCP ping per second (`StreamEngine`, kind 7/8), unsmoothed and
  timed after the app's event queue. The spikes kept coming at 1.5-3 Mbps, so
  a lower bitrate does not remove them. The Wi-Fi radio's power save is the
  likely cause.
- 4 x `Loss` at 21-68 per mille: 5-13 packets in one report. `lost_packets`
  is filled by `Receiver::nack_candidates` when a NACK goes out, before the
  repair, so it measures pre-repair loss. NACK repaired all of them.
- Arrival gap never fired: the iOS receiver reports the excess over the
  33 ms frame interval, and it was 0 throughout.
- "Clean" needed RTT < 15 ms, which the iPhone's ~20 ms idle ping rarely
  meets, so the bitrate almost never climbed back.

### Fix (`AbrController::update`)

- A severe report lowers the bitrate only if the previous report was also
  severe, or if loss is >= 100 per mille (heavy loss still acts at once).
- The RTT checks use the lowest RTT of the last 3 reports (`rtt_floor_ms`),
  and only once 3 reports are in. A queue the sender builds keeps every ping
  high. A run of single slow pings (71, 46, 88 ms in a row on the rig) does
  not.
- Since 2026-12-22 the window is the last 4 pings, not reports. A client
  repeats its last ping in every report until the next one returns, so one slow
  ping used to fill the window by itself.
- "Clean" RTT bound 15 -> 30 ms.
- `ReceiverReport::lost_packets` is documented as pre-repair loss.
- Tests: one slow ping, a run of slow pings, sustained RTT (cuts on the 4th
  report), one repaired loss burst, heavy loss (cuts at once), the 60 s rig
  sequence replayed (no decrease), recovery at 20 ms pings.

### Runs (iPhone 15 Pro Max, Wi-Fi, unpaired UDP, Windows host `--fps 30 --bitrate 8000`, 60 s)

| Controller | Content | fps at end | frames | dropped | iOS queue drops | ABR decreases | lowest target | host retransmits |
|---|---|---|---|---|---|---|---|---|
| old | static | 30.0 | 1922 | 0 | 0 | 10 (6 Rtt, 4 Loss) | 1.57 Mbps | - |
| 2-in-a-row only | static | 25.9 | 1924 | 0 | 0 | 2 (Rtt) | 5.78 Mbps, back to 6.69 | 150 |
| final | static | 29.9 | 1930 | 0 | 0 | 0 | 8 Mbps | 109 |
| final | high motion | 30.0 | 1923 | 0 | 0 | 0 | 8 Mbps | 1008 |

The high-motion run received 7.8 Mbps. Its reports had up to 26 NACKed
packets (about 30 per mille) and two pings over 50 ms, all single reports. The
static run receives about 1.8 Mbps because a still desktop needs no more.
Each host log's session start matched its run window.

Not rerun on the rig: injected burst loss. At about 15% pre-repair loss it is
above the 100 per mille immediate threshold, so it still lowers the bitrate
from one report (`heavy_loss_lowers_the_bitrate_at_once`).
