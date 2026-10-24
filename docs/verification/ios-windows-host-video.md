# iPhone video from the Windows host (2026-10-24)

Rig: iPhone 15 Pro Max on Wi-Fi, unpaired OPV2 UDP, H.264, Windows host debug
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
- OPV2 sender stats are logged every 10 s and at session end.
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
