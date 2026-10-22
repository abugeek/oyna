# OrchardStream Low-Latency Diagnostic and Engineering Handoff

*1440p120 Mac-to-Windows and Windows-to-Windows streaming: measurements, root cause, current implementation, and next steps*

22 October 2026  |  Revision 8: macOS client builds; local-network permission and Apple signing gate LAN  |  Repository: orchardpane  |  Base commit: 7869895

## Revision 8 update: macOS client

The Tauri client now builds and runs on the Mac mini (macOS 27.0.1, Apple Silicon). The first direct LAN attempts failed with connect to 192.168.1.5:5901: No route to host (os error 65), while loopback to the Mac host worked. The cause was macOS local-network privacy: outgoing TCP/UDP and Bonjour traffic to LAN addresses requires the Local Network privilege, and an unsigned or ad-hoc-signed app can be denied without a usable prompt.

Revision 8 adds src-tauri/Info.plist with NSLocalNetworkUsageDescription and NSBonjourServices (_orchardpane._tcp and _rfb._tcp). Signing the .app with the Mac's Apple Development identity made the Local Network prompt appear; approving it immediately let the Mac client connect directly to the Windows NVENC host. The verified direct connection is:

```text
macOS client: 192.168.1.3
Windows host: 192.168.1.5:5901
hello: 2560x1440, HEVC, 120 fps, 80 Mbps, UDP/OPV2
host: 120 encode fps, ~4.6 ms encode
client: live, Disconnect shown
```

A loopback TCP relay was also used before the permission was granted; it proved the Mac Tauri client, WebCodecs path, and host handshake can work without LAN access. It is a diagnostic workaround only, not the product path.

The DMG bundling step currently fails in a headless SSH session at bundle_dmg.sh; the .app is still produced. Build with node scripts/tauri.js build --bundles app on the Mac, then sign from a GUI session with the login keychain unlocked. Signing over SSH can fail with errSecInternalComponent when the keychain is locked.

Mac input automation is not fully verified yet. Synthetic AppleScript clicks reached toolbar controls, but clicks over the video canvas did not produce a host mouse event. This needs a physical click/pointer-lock test, or a small client-side event trace, before treating Mac mouse input as complete. Video transport and handshake are confirmed.

For iPadOS, iOS, and Android, the durable architecture is to extract the OPV1/OPV2 transport, handshake, input encoding, and reconnect logic into a platform-agnostic client core. Windows and macOS can keep the Tauri UI; iOS/iPadOS should use SwiftUI + VideoToolbox; Android should use Compose + MediaCodec. Shared Rust is appropriate for transport/protocol, not for the native video presentation layer.

## Revision 7 update: pointer-locked relative mouse

Revision 7 adds the input path that makes the Windows host usable for first-person and competitive games. The viewer now has a Relative mouse (games) control. Clicking the video requests pointer lock with unadjustedMovement, hides the local cursor, scales movement to native framebuffer pixels, and sends mouse action 4 instead of absolute coordinates.

Action 4 keeps the existing 12-byte mouse payload: x and y are signed int16 pixel deltas encoded in the two big-endian u16 fields, buttons is the complete held state, and the scroll fields carry signed wheel deltas. The Windows host edge-detects buttons against the same state used by absolute mode, then injects relative movement with SendInput using MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE. Esc releases pointer lock and clears any held buttons.

```text
verification:
client pointer lock: active, hint changes to Esc releases
host relative injection: +120 px request moved cursor +120 px
absolute desktop mode: unchanged
stream while relative control is armed: 120/120, lag 20/20 ms, 0 drops
```

Absolute mouse behavior is unchanged for desktop control. The Mac host ignores action 4, so the games toggle is currently a Windows-host path. Keyboard input still uses the existing keysym-to-VK mapping; scancode or virtual-HID input for anti-cheat and DirectInput titles remains the next input milestone.

A same-PC viewer cannot use relative injection: the host moves the physical cursor, the pointer-locked viewer reads that as fresh movement, and the loop drives the cursor to a screen edge. The host now detects loopback clients by peer address and skips action 4; the viewer disables the toggle for loopback addresses and explains why. Before the guard, a +120 px relative packet from 127.0.0.1 moved the cursor 120 px; after the guard the same packet produced a 0 px cursor delta. This also fixed an in-flight LAN scan overwriting the Host this PC address. The remote path was also exercised from the Mac mini at 192.168.1.3 over the LAN: it connected to the Windows host at 192.168.1.5:5901, received the HEVC helloAck, sent the same action 4 +120 packet, and the Windows cursor moved +120 px. The Mac mini did not have the Tauri GUI or node_modules built, so this was a protocol-level remote-client test; the pointer-lock UI itself was exercised in the Windows viewer.

## Revision 6 update: Windows NVENC host live

Revision 6 closes the Windows game-host gap. A new standalone host binary, orchardpane-win-host.exe, captures the selected monitor with DXGI Desktop Duplication, encodes with NVENC H.264 or HEVC, and transmits through the same OPV2 UDP core. The Windows viewer exposes a Host this PC button that starts the bundled host on 127.0.0.1:5901 and sets the panel to UDP/OPV2.

Windows.Graphics.Capture was tested first and rejected for this use: it delivered 51-67 capture fps on the 240 Hz desktop and only 32-43 encoded fps after throttling. DXGI Desktop Duplication delivered 240 fps capture and a steady 120 fps encode at 1440p. The host copies the BGRA8 duplication texture into a persistent D3D11 texture registered once with NVENC, avoiding per-frame resource registration.

The Windows WebView2 H.264 hardware decoder added roughly 100 ms of output latency in the same client that showed 19-21 ms with HEVC. HEVC is therefore the preferred Windows-host codec; H.264 remains a fallback. At 1440p120 HEVC on the RTX 5070, the local loopback result was:

```text
host: 240 capture fps, 120 encode fps, 4.4 ms encode
client: 119-120 decoded, 120 shown, 240 Hz
cadence: +/-0.5 ms
lag: 19/20 ms
net: +/-0.6 ms, q1, drop 0/0
pipe: 24 ms (capture-to-canvas estimate)
```

The host injects input through the existing SendInput crate, handles keyframe requests, NACKs, receiver reports, ping/pong, and timing samples, and keeps OPV1 TCP video as a fallback. The Tauri app excludes its own window from capture on Windows so a local loopback stream cannot mirror the viewer into itself.

The host advertises _orchardpane._tcp with its name, codecs, and fps. Some APs filter wired-to-wireless multicast; on this network the Windows advertisement was not visible from the Mac even though the Mac advertisement reached Windows. The viewer scan therefore also probes TCP port 5901 across the local /24. From the Mac, that fallback found OrchardStream Host (192.168.1.5) without any manual address entry.

The Tauri build now builds the Windows host and bundles it as a Windows sidecar. The MSI and NSIS installers include orchardpane-win-host.exe, so Host this PC works for installed users rather than only from the cargo target directory.

**Table 2. Windows host implementation**

| Layer | Windows host implementation |
|---|---|
| Capture | DXGI Desktop Duplication, BGRA8, native monitor refresh |
| Encode | NVENC H.264/HEVC, low-latency P3, CBR, 2 s GOP |
| Transport | OPV2 UDP with FEC/NACK/pacing; OPV1 TCP fallback |
| Input | Win32 SendInput via orchardpane-input-injector |
| Discovery | mDNS _orchardpane._tcp plus a TCP 5901 /24 fallback |

Current limitations: the host encodes the full selected monitor without scaling or display-mode switching; NVENC rate control is fixed for the session; HDR, audio, authentication, and mDNS advertising are not implemented yet. The host is trusted-LAN only.

## Revision 5 update: RF gate passed, OPV2 runtime live

This revision is an addendum to the Revision 4 diagnostic record. The v4 measurements below describe the original channel-36 link. They remain useful as the before state, but where they conflict with this update, this section wins.

The original 90-96 ms TCP arrival tail was caused by co-channel interference on 5 GHz channel 36, not by the encoder or client. A neighboring AP at -56 dBm shared the channel. The AP was moved to channel 149 at 80 MHz, and the Mac was re-associated to it. During active streaming, 200 pings to the Mac measured avg 4.3 ms, p95 7 ms, p99 11 ms, max 13 ms, with zero samples over 20 ms. Idle pings still show power-save spikes; they disappear when the stream keeps the link awake.

**Table 1. RF before and after the channel change**

| Check | Before (channel 36) | After (channel 149) |
|---|---|---|
| Active-stream ping p95 | 90-114 ms | 7 ms |
| Active-stream ping p99 | 90.7 ms | 11 ms |
| Samples over 20 ms | 2-3 per second | 0 of 200 |
| Mac link | 802.11ac, 80 MHz, 780 Mbps PHY | 802.11ac, 80 MHz, 234-260 Mbps PHY |
| Wi-Fi band | 5 GHz (but briefly fell back to 2.4 GHz) | 5 GHz, channel 149 |

The host and viewer now have an opt-in OPV2 UDP path. The viewer offers Transport: TCP (compatible) and UDP OPV2 (beta); TCP remains the automatic fallback when the host does not accept UDP. The host links the shared Rust transport static library through the COPV2 SwiftPM target. The bounded sender queue, Reed-Solomon FEC, NACK retransmission, microburst pacer, and receiver-report ABR all run in Rust; the Swift encoder callback only copies encoded bytes into the queue.

The viewer also has a Low latency playout profile: an 8 ms PTS anchor, a two-frame target, and an 8-frame hard cap. The Smooth profile keeps the previous 25 ms anchor and four-frame target. At 1440p120 HEVC on the 240 Hz Windows panel, the Low profile measured:

```text
120 decoded - 120 shown - 240 Hz - +/-1.7 ms cadence jitter
lag 12-21 ms (settled 12/13) - net +/-2.5 ms - q1 - drop 0/0
1080p120 Low: 120/120 - lag 19/21 ms - net +/-2.5 ms - q2 - drop 0/0
1440p90 Low: 80/80 - lag 26/30 ms - net +/-6.1 ms - q2 - drop 0/0
```

The 1440p90 result is limited by the panel/capture path: this 120 Hz panel has no native 90 Hz mode, and the host produced about 80 fps. The 120 fps modes are the recommended targets on this hardware. The low-latency switch is a user-visible profile, not a global default, because a weaker RF link may need the Smooth buffer.

Revision 5 also adds clock-sync and timing instrumentation. The viewer reports RTT and an estimated capture-to-canvas latency (`pipe`); on the test link RTT is 4-6 ms and pipe is 27-32 ms at 1440p120. This is not glass-to-glass: it excludes Windows compositor and panel scanout.

A development-only `ORCHARDSTREAM_UDP_LOSS_PERCENT` test drops incoming datagrams before reassembly. At 2% and 5% loss the viewer still held 120 decoded / 120 shown with zero output drops; the 5% run made ABR lower the encoder target, while two parity shards covered the loss.

The C ABI is documented in crates/orchard-transport/include/opv2.h. NACK and receiver reports use OPV1 TCP packet types 9 and 10; video and parity use the 40-byte OPV2 UDP header with per-frame K/M. The current test suite has 40 passing tests, and cargo clippy -p orchardpane-transport --all-targets -- -D warnings is clean. The Windows viewer and macOS host were rebuilt and connected over UDP/OPV2 for the measurements above.

## Executive summary

This document is a technical handoff for the native Tauri OrchardStream path. It covers the current 2560x1440 at 120 fps HEVC stream from an Apple M4 Mac mini to a Windows RTX 5070 client. It does **not** describe the older RFB path, which remains separate and unchanged.

The client-side playout path was reworked during this session. The old fixed 12-frame buffer produced very stable cadence but held 25-75 ms of decoded frames. The new path anchors presentation to the host capture PTS, snaps timestamps to the negotiated frame grid, and drains excess frames at the 240 Hz callback rate instead of dropping them. Revision 5 adds a Low profile with an 8 ms anchor and a two-frame target; the Smooth profile keeps the 25 ms anchor and four-frame target. A naive 25 ms buffer without catch-up was tested and rejected because it dropped about 100 frames per second.

> **Bottom line (Revision 5):** The v4 diagnosis was correct for the original channel-36 link. Moving the AP to channel 149 at 80 MHz removed the active-stream tail, and the opt-in OPV2 UDP runtime is now live. With the Low playout profile, 1440p120 holds 120 decoded / 120 shown, 0 drops, 12-21 ms client lag (settling to 12/13 ms), and p95 active-stream ping of 6-7 ms.

Current measured client result at 1440p120 HEVC, 240 Hz display:

```text
2560x1440 @ 120 - HEVC - UDP/OPV2 - Low profile
120 dec - 120 shown - 240 Hz - +/-1.7 ms
lag 12-21 ms (settled 12/13) - net +/-2.5 ms - q1 - drop 0/0
200-ping (active stream): avg 4.3 ms, p95 7 ms, p99 11 ms, max 13 ms, 0 >20 ms
```

The p50 number is the time from JavaScript receipt of a compressed access unit to the canvas draw call. It excludes host capture/encode, network time before receipt, and final display scanout. In the Revision 5 Low profile the p95 tail is no longer a 90 ms Wi-Fi stall; it is the residual client render/queuing tail around 12-21 ms after settling. The v4 tail explanation in the historical sections below applies to the original channel-36 link.

Since Revision 4, the OPV2 core has been wired into the runtime as an opt-in UDP media path: the macOS host links the Rust static library through a narrow C ABI, the Windows client receives and reorders OPV2 datagrams, and NACK/feedback stay on the existing TCP control channel. The host binds a per-session UDP socket, fragments each encoded access unit into 10+2 Reed-Solomon groups, paces microbursts at 2.75x the target bitrate, and keeps a bounded retransmit cache. The client reassembles FEC-first, requests only the deficit, and restores frame-id order before WebCodecs. The crate now has 40 passing tests and clippy is clean.

The next actions are, in order: (1) validate OPV2 under injected loss and on a congested 5 GHz link, (2) add end-to-end latency instrumentation and clock sync, (3) move the Windows renderer to a native D3D11 flip-model path, and (4) build the Windows NVENC game host. The immediate RF and runtime gates are closed on this link.

## Reviewer feedback: disposition

An independent reviewer reviewed Revision 1 and agreed with the central diagnosis: the Mac host, encoder, Rust forwarding, Tauri IPC, decoder, and playout code are not the cause of the 80 ms p95 tail. The reviewer also proposed a shared Rust transport crate and identified several OPV2 details worth correcting. The table below records what is accepted, what is modified, and what is rejected after checking the code and Apple's documented behavior.

| Reviewer point | Disposition after review |
|---|---|
| Diagnosis and 'do not rewrite the Mac host in C++' | Accepted. The RF link remains the first gate. The Mac host stays Swift + ScreenCaptureKit + VideoToolbox. |
| Build one shared Rust transport crate for macOS and Windows hosts | Accepted. Create `orchard-transport` with a C ABI. Swift keeps capture/encode and passes compressed access units across the FFI boundary; the Windows NVENC host will link the same crate. |
| Pace at 2.5x-3x the negotiated bitrate instead of 1.0x | Accepted with a cap. Use a frame-aware micro-burst, but do not blindly release a large keyframe faster than the AP queue can absorb. Measure p99, not just average. |
| NACK immediately after a 3-packet sequence gap | Modified. A 1-2 ms reorder grace is still required on Wi-Fi. Use FEC-first recovery, a short gap timer, and a 1-2 ms tail timer; suppress NACKs once the frame deadline has passed. |
| Use Reed-Solomon 10+2, never span FEC groups across frame IDs | Accepted. XOR cannot produce two parity packets. Use a SIMD RS implementation, adaptive parity, and close the final group at each frame boundary. |
| Use wrapping u32 timestamps and put PTS in every packet | Accepted. Use a 32-bit relative PTS in every packet and `wrapping_sub` for RTT/pacing. A 32-bit microsecond clock wraps every 71.6 minutes. |
| Disable periodic IDR with MaxKeyFrameInterval = 0 | Rejected as stated. Apple documents 0 as 'encoder chooses', not 'no keyframes'; HEVC on Apple Silicon is reported to emit none unpredictably. Use VideoToolbox LTR for cheap recovery, plus a rare safety IDR and a host-side keyframe watchdog. |
| Set DataRateLimits over a 0.1 s window | Test, do not assume. The current host already sets DataRateLimits with a 1.0 s window. A tighter window may clamp keyframe bursts but can also damage CQ quality; A/B it with LTR and keyframe-size measurements. |
| Lower playout to 4-6 ms and target 1-2 frames immediately | Accept only after the RF gate, and as a profile, not a global default. At 120 fps, 4 ms is less than half a frame; use a 6-8 ms anchor with target 1-2 and prove it with p99 arrival gaps first. |
| Run an awdl0 watchdog because macOS re-enables it | Accepted with caution. Use a root LaunchDaemon or supervised loop, log every re-enable, and change one RF variable at a time so the result is attributable. |
| Audit VideoFrame.clone() and Tauri Channel serialization | Code audit: the Channel already sends `InvokeResponseBody::Raw` and the JS side receives `ArrayBuffer`; no JSON array path. `clone()` is a reference-count operation, not a texture copy; keep it until a repro proves it unnecessary, and audit all close/reset paths. |

The reviewer's most valuable architectural correction is the shared Rust transport crate. Writing the pacer, fragmentation, FEC, NACK cache, and ABR controller twice - once in Swift and once in C++/Rust - would create two subtly different state machines and two debugging surfaces. A single Rust crate with a narrow C ABI is the better boundary. The Mac host still owns ScreenCaptureKit and VideoToolbox; it only hands compressed bytes and metadata to the transport.

> **Correction to the reviewer's keyframe advice:** Apple's `MaxKeyFrameInterval = 0` means the encoder chooses keyframe placement, not that keyframes are disabled. VideoToolbox also does not expose the rolling intra-refresh (GDR) mode that NVENC provides. The Apple-native recovery mechanism is Long-Term Reference (LTR): enable LTR, require acknowledgement tokens, and force an LTR refresh after loss. Keep a rare safety IDR and a watchdog for the case where LTR is unsupported or the feedback path is lost.

### Reviewer follow-up: LTR and FEC corrections

A second review round confirmed the three pushbacks and supplied implementation-level detail that is now part of the design. It also found a real flaw in the Revision 2 OPV2 header: a partial final FEC group did not carry its own K/M dimensions, so losing the last data fragment could leave the receiver unable to initialize Reed-Solomon.

- LTR is the Mac recovery path, but the hardware has only a small pool of LTR slots. If acknowledgement tokens are not returned, the encoder can silently stop producing LTR frames. Ack a token only after the complete frame has been reassembled and the decoder has emitted output for it; never ack at send time or merely when decode() returns. If the decoder errors or resets, request a full IDR and do not reuse the old LTR token.
- A WebCodecs LTR refresh is still a delta chunk. On a network-deadline skip, discard the incomplete GOP and request an LTR refresh; do not call decoder.reset(). On a decoder error, startup, or missing reference, request a full IDR with in-band VPS/SPS/PPS. OPV2 feedback must distinguish PLI_LTR_REFRESH from PLI_FULL_IDR.
- FEC-first receiver rules: run RS as soon as any K packets of a group arrive and cancel that group's NACK timer; arm the 1-2 ms reorder timer only when the missing count exceeds M or the next FEC group arrives before the current group has K packets; suppress a NACK if now + RTT exceeds the frame deadline.
- Use an in-process staticlib plus rlib, not a separate transport process. A separate process adds IPC, scheduler wakeups, and TCC lifecycle problems; the Swift callback should call the Rust sender directly and copy the compressed bytes once into the bounded queue.

> **FEC header fix, with one correction:** the reviewer's four-u8 fields make each partial group self-describing, but a u8 group id caps a frame at roughly 255 groups (about 3 MB at 1200-byte fragments). A 4K keyframe can exceed that. Use a 16-bit group id, u8 group index, u8 K, u8 M, and one reserved byte. That is 6 bytes versus the old 4, for a 40-byte header. Every packet, including parity, carries K and M; the receiver never has to infer the group shape from a missing tail fragment.

## 1. Goal and constraints

- Make native OrchardStream feel as close as possible to a direct HDMI connection over 5 GHz Wi-Fi.
- Baseline is 60 fps; target is 1440p120 for desktop and 90-120+ fps for games.
- Smoothness, clarity, and input latency matter more than average FPS.
- Mac mini is Wi-Fi-only in the current setup; the Windows client is on 1 Gbps Ethernet.
- RFB remains the stable fallback path. OrchardStream is a separate beta overlay.
- OrchardStream beta is trusted-LAN only and currently unauthenticated. Port 5901 must not be exposed to an untrusted network.
- The Mac host must be launched from Terminal so macOS TCC grants ScreenCaptureKit permission.

## 2. System under test

### 2.1 Topology

```text
macOS host (Mac16,10, M4, macOS 27.0.1)
  display: 2560x1440 panel, modes 60 / 120 / 144 Hz
  capture: ScreenCaptureKit, 1440p120
  encoder: VideoToolbox HEVC Main, hardware CQ path
  transport: OPV1 over TCP, port 5901
        |
        |  5 GHz Wi-Fi, 80 MHz, channel 36, -62 dBm, 780 Mbps PHY
        |  (the only wireless hop)
        v
Windows client (RTX 5070, 2560x1440 @ 240 Hz)
  interface: Realtek 1 Gbps Ethernet
  app: Tauri 2 + React/WebView2
  decode: WebCodecs HEVC, hardware, optimizeForLatency
  render: 2D canvas, requestAnimationFrame
  input: Tauri commands -> OPV1 mouse/key packets
```

The Mac is associated at 802.11ac, 5 GHz, channel 36, 80 MHz, signal -62 dBm, noise -94 dBm, transmit rate 780 Mbps, MCS 8. Another AP is visible at -56 dBm on the same channel 36. AWDL is active (`awdl0` up). Power settings: sleep 0 (prevented by caffeinate), powernap 1, lowpowermode 0, tcpkeepalive 1, womp 1.

### 2.2 Software components

| Layer | Implementation | Notes |
|---|---|---|
| Host capture | ScreenCaptureKit | 420v bi-planar CVPixelBuffer, queueDepth 8, minimumFrameInterval = 0.9 / fps |
| Host encode | VideoToolbox HEVC/H.264 | RealTime, no B-frames, no temporal layers, CQ + cap or VBR |
| Host transport | Swift TCP server, OPV1 | TCP_NODELAY, SO_SNDTIMEO 5 s, synchronous send on encoder callback |
| Client transport | Rust stream_client.rs | Reads OPV1 packets, forwards video via Tauri Channel |
| Client decode | WebCodecs VideoDecoder | Prefer hardware, optimizeForLatency true |
| Client playout | React/StreamView.tsx | PTS-anchored queue, target 4 frames, catch-up instead of drops |
| Client render | 2D canvas + rAF | 240 Hz WebView2 compositor |
| Fallback | RFB path | Untouched by this work |

The wire protocol is documented in `macos-host/PROTOCOL.md`. Each packet has a 16-byte header: magic `OPV1`, type, flags, reserved, 32-bit sequence, and 32-bit payload length. A video payload starts with an 8-byte microsecond PTS and a 4-byte flags/reserved field, followed by H.264 or HEVC Annex-B data with in-band parameter sets at each keyframe. The host serves one client at a time.

The hello request carries protocol version, codec, flags, requested width/height, fps, bitrate cap, and an optional quality byte. The host clamps the request to its display and to operator limits, then answers with the actual codec, size, fps, display ID, and point size.

## 3. Measurements

### 3.1 Current end-to-end client status

This status line is from the running release build, with the Mac host at 1440p120 HEVC, CQ target 85, 80 Mbps cap, and the Windows panel at 240 Hz:

```text
2560x1440 @ 120 - HEVC
120 dec (+/-7.7) - 120 shown - 240 Hz - +/-4.3 ms
lag 35/80/h36 - dly 1 ms - arr +/-7.6 / max 96 / 2 late
sp 25/25 - hit 100% - q4 - drop 0/0
```

**Table 1. Current 1440p120 client measurements**

| Metric | Value | Meaning / caveat |
|---|---|---|
| Host capture | 119.8-120.3 fps | PTS gaps are mostly 8.33 ms; one 66.7 ms startup gap observed |
| Host bitrate | ~60-77 Mbps | CQ is content dependent; cap is 80 Mbps |
| Decoded | 120 fps | WebCodecs output; decode intervals p95 +/-7.7 ms |
| Shown | 120 fps | Canvas draws; not merely decoded |
| Drops | 0 output / 0 draw | No queue-overflow or draw drops in the measured window |
| Playout queue | 4 frames (~33 ms) | Target queue; observed q4 most of the time |
| Decode age | p95 1 ms | Compressed chunk receipt -> decoder output |
| Client lag | p50 35 ms / p95 80 ms | JS receipt -> canvas draw; excludes host encode and scanout |
| Cadence jitter | p95 4.3 ms | Includes occasional 240 Hz catch-up frames after Wi-Fi stalls |
| Arrival gaps | p95 7.6 ms, max 90-98 ms | 2-3 gaps >20 ms per second at the JavaScript boundary |
| Real display | 240 Hz | Changed from an accidental 300 Hz mode before measurement |

The client lag is not glass-to-glass latency. It measures only the client-side compressed-frame-to-pixels interval. Host capture, VideoToolbox encode, network transit before JavaScript receipt, Windows DWM composition, and display scanout are outside this number.

### 3.2 Direct transport probes

Two Python probes bypassed the Tauri app and connected directly to the OPV1 server. Both sent a 1440p120 HEVC hello and measured video packet arrival times.

**Table 2. TCP arrival gaps with and without the wireless link**

| Probe | Frames / rate | Arrival gap p50 | p95 | p99 | Max | Gaps >20 ms |
|---|---|---|---|---|---|---|
| Mac loopback TCP (127.0.0.1:5901) | 1440 / 120.1 fps | 8.19 ms | 9.56 ms | 10.13 ms | 11.36 ms | 0 |
| Windows -> Mac over Wi-Fi | 2385 / 119.9 fps | 8.06 ms | 9.8 ms | 90.69 ms | 96.97 ms | 2-3 per second |

The loopback result proves the host capture/encode/send path is smooth. The Windows result proves the wireless hop is introducing the stalls. The Windows probe uses the same TCP protocol and the same host, but does not use Tauri, Rust forwarding, WebView2, WebCodecs, or canvas. Therefore the 90 ms stalls are not Tauri IPC, JavaScript, the decoder, or the client playout algorithm.

The Windows probe also showed that video PTS gaps were almost always 8.33 ms, with one 66.7 ms startup gap. The source is producing frames at the requested rate. The arrival gaps are network-side.

### 3.3 Ping evidence

An idle ping from Windows to the Mac, with no stream running, produced a baseline of 2-4 ms and repeated spikes of 70-160 ms, including one 387 ms sample. There were no request timeouts in the sample. This is consistent with airtime contention, Wi-Fi power-save behavior, or AWDL channel activity, not with bandwidth exhaustion.

```text
Reply from 192.168.1.3: time=2ms
Reply from 192.168.1.3: time=3ms
Reply from 192.168.1.3: time=118ms
Reply from 192.168.1.3: time=39ms
Reply from 192.168.1.3: time=163ms
Reply from 192.168.1.3: time=115ms
Reply from 192.168.1.3: time=3ms
Reply from 192.168.1.3: time=387ms
```

Because the ping test was idle, the spikes are independent of encoder bitrate and TCP stream load. They are the primary reason the client p95 tail remains around 80 ms even after the playout buffer was reduced.

### 3.4 Test matrix status

**Table 3. Benchmark coverage**

| Mode | Status |
|---|---|
| 1440p120 HEVC, 240 Hz | Measured; current configuration |
| 1440p60 / 1440p30 | Not rebenchmarked on hardware CQ in this session |
| 1440p90 | No native 90 Hz mode on the Mac panel; 2:3 cadence on 120/240 Hz |
| 1080p120 | Pending |
| HEVC 4:4:4 / higher CQ | Untested at high refresh |
| H.264 fallback | Functional; quality/latency not rebenchmarked |

## 4. Root cause

### 4.1 What is already proven not to be the bottleneck

- Host capture timing: ScreenCaptureKit delivers a steady ~120 fps after the 90%-of-interval and queueDepth=8 fix.
- Host encode timing: VideoToolbox is not buffering multiple frames; the loopback probe sees packets on time.
- Host TCP send: the loopback probe sees p99 10.1 ms with the same synchronous sender.
- Tauri/Rust forwarding: direct TCP over Wi-Fi shows the same 90 ms gaps as the app, while loopback does not.
- Client decode: p95 decode age is 1 ms, so WebCodecs is not sitting on frames.
- Client playout: q4 and zero drops; the old 12-frame buffer has been removed.

### 4.2 The actual fault domain

The only unique hop between the smooth loopback probe and the stalled Windows probe is the Mac's Wi-Fi link. The current RF environment has three risk factors:

1. Co-channel contention: the Mac is on channel 36 at 80 MHz, and another AP is visible at -56 dBm on the same channel. The Mac is at -62 dBm, so its signal is weaker than the competing AP.
2. AWDL: `awdl0` is active. AWDL is used by AirDrop/Handoff and is a known source of periodic ~100 ms latency spikes on macOS Wi-Fi.
3. Power management/airtime: powernap is enabled and lowpowermode is off; Wi-Fi power-save behavior cannot be inspected without root. Even with caffeinate preventing system sleep, the radio may still enter power-save between bursts.

The 90-100 ms stall interval is consistent with a radio/airtime scheduling event rather than packet loss. TCP hides the stall by holding later packets, then delivering a burst. The client sees a gap followed by a group of frames, fills the playout queue, and catches up at 240 Hz. That is why the p50 remains low while p95 rises.

> **Immediate experiment:** disable AWDL and move the 5 GHz AP away from channel 36. If the direct Windows TCP probe's p99 drops below ~20 ms, the rest of the pipeline is ready for transport work. If it does not, do not spend time rewriting the encoder or client in C++; fix the RF first.

## 5. What changed in this session

### 5.1 ScreenCaptureKit capture fix

The previous capture request used exactly 1/fps as the minimum frame interval. ScreenCaptureKit quantized that to an internal cadence and produced 108.5 fps on a 120 Hz display, which caused visible judder and a false ceiling. The host now requests 90% of the frame interval and uses `queueDepth = 8`, matching the workaround used by OBS.

```text
let frameInterval = CMTime(value: 1, timescale: CMTimeScale(max(1, fps)))
configuration.minimumFrameInterval =
    CMTimeMultiplyByFloat64(frameInterval, multiplier: 0.9)
configuration.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
configuration.queueDepth = 8
configuration.scalesToFit = true
```

Result: steady 119.8-120.3 fps on the host instead of the old ~108.5 fps ceiling.

### 5.2 PTS-based client playout

The old client used a fixed 120 fps deadline and a 12-frame target. It achieved excellent cadence (0.6-0.9 ms p95 jitter) but held 25-75 ms of decoded frames. The new path:

- Records the JavaScript arrival time for each PTS in a map.
- Anchors the first frame of a timeline at `now + PLAYOUT_BUFFER_MS`.
- Quantizes each subsequent PTS to the negotiated frame interval before computing its deadline. This keeps 120 fps exactly 2:1 on a 240 Hz panel instead of following 119.8-120.3 fps into occasional three-vblank gaps.
- Uses `queue.length > TARGET_PENDING_FRAMES` to present one frame per 240 Hz callback when catching up. It never drops frames merely because the deadline passed.
- Re-anchors to the latest frame only if the head is more than 200 ms late, which handles long stalls without a permanent latency step.
- Caps the queue at 16 frames as a safety valve; measured overflow drops are zero.

```text
const PLAYOUT_BUFFER_MS = 25;
const MAX_PENDING_FRAMES = 16;
const TARGET_PENDING_FRAMES = 4;
const PRESENT_LEAD_MS = 1.5;

const frameInterval = Math.max(1, frameIntervalMsRef.current);
const deadlineOf = (pending) => {
  const steps = Math.round(
    (pending.ptsUs - playoutBasePtsRef.current) /
      (frameInterval * 1000),
  );
  return playoutBaseAtRef.current + steps * frameInterval;
};

const due = now + PRESENT_LEAD_MS >= deadlineOf(head);
const backlog = queue.length > TARGET_PENDING_FRAMES;
if (due || backlog) {
  // draw head and shift it; no discard for lateness
}
```

The decoder uses `optimizeForLatency: true` and `hardwareAcceleration: "prefer-hardware"`. `frame.clone()` is a VideoFrame reference-count operation, not a pixel copy; the original frame is closed immediately and the clone is closed after draw. This fixed an observed `VideoFrame has been closed` race and holds at most 16 frames. After the RF gate, add a separate low-latency profile (6-8 ms anchor, target 1-2) rather than lowering the global constants to 4 ms; at 120 fps, 4 ms is less than half a frame interval.

### 5.3 Experiments and rejected approaches

**Table 4. Client playout experiments**

| Experiment | Observed result | Decision |
|---|---|---|
| Old cadence accumulator, target 12 | 0.6-0.9 ms jitter, q3-9, 25-75 ms buffer | Stable but too much latency |
| PTS buffer 40 ms, no target catch-up | 0 drops, p50 ~72 ms, jitter ~4.1 ms | Tail too high |
| Naive 25 ms buffer, late-drop policy | 17 shown, ~100 drops/s | Rejected |
| 25 ms buffer, target 4, catch-up | 120 shown, 0 drops, p50 35, p95 80 | Current |
| VideoTrackGenerator -> <video> | All 120 frames presented, worse cadence | Prototype removed |
| Queue cap 8 | 3-4 drops/s during bursts | Raised cap to 16 |
| Quantized PTS deadlines | p95 improved from ~100 to ~80 ms | Kept |

## 6. Review of the external low-latency report

A four-page report titled "Low-Latency Video Streaming suggestion" (Gemini, 22 Oct 2026) was reviewed. Its central architectural claim is correct: Rust versus C++ is not the algorithmic bottleneck, and native hardware APIs matter more than language speed. However, it describes a generic pipeline and several of its recommendations are already implemented in this host.

**Table 5. External report versus measured pipeline**

| External recommendation | Assessment for this project |
|---|---|
| Keep Rust core; use C++/ObjC only as thin hardware bridges | Agree. The Mac host is already native Swift/ObjC with ScreenCaptureKit + VideoToolbox. |
| Eliminate CPU-to-GPU copies | Already done on macOS: CVPixelBuffer/IOSurface goes directly into VideoToolbox; no pixel Map. |
| Disable B-frames/lookahead; RealTime | Already done: RealTime, AllowFrameReordering=false, no temporal layers, MaxFrameDelayCount=0, PrioritizeEncodingSpeedOverQuality. |
| Use MaxFrameDelayCount=0 | Already set on the low-latency encoder path. |
| Avoid CPU color conversion | ScreenCaptureKit delivers 420v bi-planar directly; no CPU BGRA->NV12 conversion. |
| Use UDP/FEC/NACK/adaptive bitrate | Valid next transport step. It will not remove a 90 ms RF pause, but it removes TCP head-of-line blocking and enables loss recovery. |
| Native D3D11 client with SetMaximumFrameLatency(1) | Worth doing later. Current decode age is 1 ms; the 80 ms tail is not compositor overhead. |
| LTR / intra-refresh / CBR | Apple has no public rolling intra-refresh; VideoToolbox LTR is the Mac-native recovery path. NVENC intra-refresh is valid for a future Windows host. Neither fixes the measured RF stalls. |
| C++ + cxx for NVENC/Desktop Duplication | Correct for a future Windows host. Not needed for the Mac host and not the current bottleneck. |

The report's "sub-15 ms glass-to-glass" target is not realistic over a link that currently produces 90-160 ms RTT spikes. A realistic budget after RF stabilization is roughly 30-50 ms glass-to-glass on a clean 5 GHz LAN, with 20-35 ms of that in capture/encode/network/decode/playout depending on tuning. A wired connection or a clean 6 GHz channel would be required for consistently lower numbers.

## 7. Remaining bottlenecks, ranked

1. **Wi-Fi RF stalls (dominant).** 2-3 gaps of 90-100 ms per second; idle ping spikes up to 160-387 ms. This sets the current p95 ceiling.
2. **TCP head-of-line blocking and no pacing/ABR.** A delayed TCP segment stalls every later frame. There is no FEC, NACK, congestion signal, or bitrate adaptation. Host sends synchronously from the encoder callback.
3. **No true end-to-end latency instrumentation.** We can measure client receipt -> draw, but not host capture -> photon. Clock domains are not synchronized.
4. **WebView2 canvas render path.** Decode age is low, but the browser compositor and canvas copy are not zero-copy. A native D3D11/NVDEC flip-model client is the eventual path for competitive latency.
5. **Encoder bitrate and keyframe bursts.** CQ spends 60-77 Mbps with 1.15x ceiling headroom; IDR every 10 s creates a large packet. LTR refresh, tighter rate limits, and CBR/ABR would smooth this.
6. **90 fps cadence.** The Mac panel has no native 90 Hz mode. 90 fps on 120/240 Hz necessarily uses a 2:3 cadence. 120 fps remains the smoothness target.
7. **4:4:4 / higher-quality high-refresh untested.** Current HEVC is chroma-subsampled. Clarity work is separate from the latency root cause.
8. **Windows game host absent.** PC -> Mac game streaming needs a Windows capture/encode host (NVENC + Desktop Duplication or WGC) and is a separate milestone.

## 8. Recommended plan

### Phase 0 - Stabilize the RF link (do this first)

- Temporarily disable AWDL: `sudo ifconfig awdl0 down` (re-enable with `sudo ifconfig awdl0 up`). Test AirDrop/Handoff impact.
- Move the 5 GHz AP to channel 149/153/157/161 at 80 MHz, away from the co-channel AP on channel 36. Verify the Mac stays on the new channel.
- Consider disabling powernap: `sudo pmset -a powernap 0`; keep caffeinate active. Do not change sleep settings that would let the Mac sleep.
- If any cable path is possible, use the Mac mini's built-in Ethernet. It removes the only wireless hop and is worth more than any encoder optimization.
- Measure before/after with `ping -n 200 <mac-ip>` and the direct TCP probe.

Acceptance gate for Phase 0: ping p99 < 15 ms, no 90 ms ping outliers in a 200-packet run, and direct TCP arrival gap p99 < 20 ms with zero >50 ms gaps per minute. If this gate fails, stop and fix RF; transport work will otherwise be tuned around a broken link.

### Phase 1 - Shared Rust transport crate and paced UDP

- Create a standalone Rust `orchard-transport` crate with a narrow C ABI. The Swift host and the future Windows NVENC host both link it; only compressed bytes and metadata cross the boundary.
- Pace frames as micro-bursts at 2.5x-3x the negotiated bitrate, with a cap for the AP queue. At 120 fps, 1.0x pacing spends the whole frame interval serializing one frame; 2.5x-3x drains a normal frame in about 3 ms.
- Fragment into ~1200-byte datagrams and use per-frame Reed-Solomon FEC (for example 10 data + 2 parity), with adaptive parity and no FEC group spanning frame IDs. Close the final group at each frame boundary.
- Use FEC-first recovery. NACK after a 1-2 ms reorder grace (gap >= 2-3 packets), with a 1-2 ms tail timer; suppress NACKs once the frame deadline has passed. An immediate NACK on every 3-packet gap is too aggressive on Wi-Fi.
- Add a receiver jitter buffer with an adaptive target: 20-30 ms on a clean LAN, grow after a link stall, then decay. Jump to the newest frame after a catastrophic gap instead of replaying stale motion.
- Feedback includes RTT, loss, NACK rate, arrival-gap distribution, decoder queue, and LTR acknowledgement tokens. Feed the bitrate/FEC controller and a keyframe/LTR policy.
- Keep TCP v1 as a selectable fallback until UDP survives the same RF conditions.

Do not assume UDP alone fixes latency. The measured problem is a radio pause; UDP improves recovery and removes TCP HOL blocking, but a 90 ms airtime gap still requires either buffering or a visible skip.

### Phase 2 - Native client renderer and end-to-end instrumentation

- Move decode/render out of WebView2 canvas into a native D3D11 path: NVDEC or D3D11VA decode to a GPU texture, flip-model swap chain, `SetMaximumFrameLatency(1)`, tearing/VRR where appropriate.
- Keep Tauri for control UI, discovery, settings, and input injection; use a narrow IPC/FFI boundary for the native video surface.
- Add clock synchronization (ping/pong or a monotonic handshake) and timestamp markers at host capture, encode submit, encode output, send, receive, decode output, present. Report p50/p95/p99 glass-to-glass.
- Instrument capture-to-encode and encode-to-send separately on the host. The loopback probe is a good baseline but not a substitute for per-frame markers.

### Phase 3 - Encoder and quality tuning

- Enable VideoToolbox LTR with an explicit 7200-frame / 60 s safety IDR ceiling, ack tokens only after complete reassembly and decoded output, and a watchdog for LTR-slot exhaustion. Apple has no public rolling intra-refresh (GDR); if LTR is unsupported or feedback is lost, force a full IDR with in-band parameter sets.
- Test `DataRateLimits` over 0.1 s versus the current 1.0 s window. A tighter limit may clamp keyframe bursts but can damage constant-quality output; measure both with LTR and keyframe-size telemetry.
- Compare CQ against CBR/ABR for game content. CQ is good for desktop clarity but produces unpredictable bitrate; a game mode may prefer a capped CBR or a quality ceiling.
- Add an app-level Windows refresh-match option so a 120 fps stream selects 120/240 Hz automatically. The manual 240 Hz setting is required today.
- Benchmark 1440p30/60/90 and 1080p120 on the hardware-CQ path; earlier numbers came from the software VCP path.
- Test HEVC 4:4:4 and higher CQ at 120 fps, and document the bandwidth/latency tradeoff.
- Add a separate low-latency playout profile after the RF gate: 6-8 ms anchor and target 1-2 frames, A/B against the current 25 ms/target-4 profile. Do not lower the global default to 4 ms.

### Phase 4 - Windows game host (separate milestone)

- Windows capture/encode host using Desktop Duplication or Windows Graphics Capture plus NVENC (HEVC or AV1), following the Sunshine/Moonlight model.
- Preferred integration: a narrow C++ module owned by a C++ class, exposed through `cxx`/FFI to the Rust core. Keep GPU resources and encoder session in C++; pass only compressed bytes and metadata across the boundary.
- Zero-copy D3D11 texture -> NVENC; no CPU map, no BGRA->NV12 CPU conversion.
- Game mode: input latency priority, VRR/tearing, adaptive bitrate, optional CAS/FSR1 upscaling, separately toggled frame interpolation later.

### 8.5 Indicative latency budget

These are engineering targets for a clean, stabilized LAN, not current measurements. The current client-side number is p50 35 ms / p95 80 ms from JavaScript receipt to draw; host and display stages are not yet instrumented.

**Table 6. Indicative latency budget after RF stabilization**

| Stage | Target | Current evidence |
|---|---|---|
| Capture (SCK) | 1-4 ms | Host loopback cadence is smooth; per-frame latency not measured |
| Encode (VideoToolbox) | 2-6 ms | Loopback packets arrive on cadence; encode latency not isolated |
| Network + pacing | 2-10 ms clean LAN | 90-100 ms p99 stalls on the current Wi-Fi link |
| Decode (WebCodecs) | 1-5 ms | p95 decode age 1 ms on the current client |
| Playout buffer | 15-30 ms | Target 4 frames (~33 ms); p50 client lag 35 ms |
| Compositor + scanout | 0-8 ms | 240 Hz panel; not instrumented |
| Glass-to-glass | ~25-60 ms | No end-to-end clock sync yet |

## 9. Reproduction and handoff notes

### 9.1 Build and run

```text
# Mac host (from the repo root; launch from Terminal for TCC)
cd macos-host
swift build -c release
./.build/release/orchardpane-host \
  --port 5901 --fps 144 --bitrate 80000 --rc quality

# Windows client
npm run tauri:build
target\release\orchardpane-tauri.exe

# Host log
/usr/local/var/log/orchardpane-host.log   # or /tmp/orchardpane-host.log
```

SSH is available over the LAN with a dedicated key; do not put private keys or credentials in this document. RFB uses the saved Windows Credential Manager entry and is intentionally outside this workstream.

### 9.2 Probe methodology

The direct probes open a TCP socket to port 5901, send a 15-byte OPV1 hello (version 1, HEVC, 2560x1440, 120 fps, 80000 kbps, quality 85), read the 16-byte header plus payload in a loop, and record `time.perf_counter()` for every type-3 video packet. They also record the 64-bit PTS from the payload. Run one probe from the Mac against 127.0.0.1 to establish the host baseline, then one from Windows against the Mac's LAN address. The difference isolates the wireless link.

```text
# Minimal probe outline
s.sendall(header + hello_payload)
ack = read_packet(s)
while time.perf_counter() - start < 20:
    h = exact(16); typ, flags, seq, length = parse(h)
    body = exact(length)
    if typ == 3:
        pts = struct.unpack(">Q", body[:8])[0]
        record(time.perf_counter(), pts, length)
```

### 9.3 Key files

| File | Role |
|---|---|
| macos-host/Sources/OrchardPaneHost/Capturer.swift | SCK configuration: 90% frame interval, queueDepth 8 |
| macos-host/Sources/OrchardPaneHost/Encoder.swift | VideoToolbox session, rate control, low-latency properties |
| macos-host/Sources/OrchardPaneHost/Server.swift | OPV1 server, display matching, synchronous TCP send |
| macos-host/Sources/OrchardPaneHost/main.swift | Host defaults and CLI flags |
| macos-host/PROTOCOL.md | Wire format and lifecycle |
| src-tauri/src/stream_client.rs | Rust TCP reader and Tauri Channel forwarding |
| ui/src/components/StreamView.tsx | WebCodecs decode, PTS playout, canvas render |
| crates/orchard-transport/ | OPV2 framing, FEC, fragmentation, reassembly, pacing, NACK, retransmit, ABR |
| crates/orchard-transport/README.md | Implemented header layout and module boundaries |
| macos-host/STREAMING-ROADMAP.md | Prior probe results and benchmark plan |

## 10. Open decisions and risks

### 10.1 Decisions needed

1. Can AWDL be disabled and the AP moved to a clean 5 GHz channel? If not, the current p95 cannot be fixed in software.
2. Is a wired run to the Mac truly impossible? It is the highest-leverage single change.
3. Do we optimize for lowest p50 with occasional catch-up (current) or for maximum smoothness with a 60-100 ms jitter buffer? The product needs a policy per use case (desktop vs game).
4. UDP with custom FEC/NACK, QUIC, or WebRTC? Custom UDP fits the existing OPV1 design; QUIC/WebRTC bring congestion control and jitter buffering but add dependencies and protocol surface.
5. When do we invest in a native D3D11 client? It is not the current RF bottleneck, but it is necessary for competitive input latency.
6. What is the target latency budget and the acceptable behavior during a 100 ms RF stall: freeze, skip to live, or speed up?

### 10.2 Risks

- Disabling AWDL can affect AirDrop, Handoff, and Continuity; it may be re-enabled by macOS after certain events.
- A 5 GHz channel change may affect other clients on the AP; 80 MHz on 149-161 may not be available in every region.
- OPV1 TCP is unauthenticated and trusted-LAN only; do not expose port 5901. A beta authentication/device-pairing design is still required.
- The host currently serves one client at a time; UDP migration must preserve busy semantics and clean teardown.
- Synchronous TCP writes on the encoder callback can block capture under congestion; bounded queue work must preserve frame dependencies.
- Keyframe and CQ bursts can exceed the nominal bitrate ceiling; do not assume the 80 Mbps cap is a hard instantaneous limit.
- MaxKeyFrameInterval = 0 means the encoder chooses keyframe placement, not that keyframes are disabled. Use an explicit 7200-frame / 60 s ceiling, LTR with acknowledgement tokens, and a watchdog; Apple Silicon can silently stop LTR refresh when its small reference-slot pool is not acked.
- VideoFrame.clone() is reference counting, not a deep copy. Holding too many frames can still stall the decoder; keep the queue bounded and audit close/reset paths.
- Pacing above the average bitrate can overflow the AP queue. Cap the micro-burst and validate p99, not only average throughput.
- The Mac display may remain in the selected refresh mode after disconnect; document this for the operator.

---

## Implementation status: OPV2 transport core

The transport core is now a real crate at `crates/orchard-transport`, not only a design sketch. It builds as `orchardpane-transport`, has no platform dependencies, and is covered by 31 unit tests. `cargo test -p orchardpane-transport` and `cargo clippy -p orchardpane-transport --all-targets -- -D warnings` both pass. The runtime app still uses OPV1/TCP; no streaming behavior changed in these commits.

**Table 1. OPV2 core modules landed in this revision**

| Module | Implemented behavior |
|---|---|
| `packet` / `fec` | 40-byte OPV2 header with strict validation; GF(2^8) Reed-Solomon encode and missing-shard reconstruction |
| `fragment` / `reassembler` | Per-frame groups, no group spans a frame, tail K/M in every packet, FEC-first assembly and exact-size trim |
| `nack` / `retransmit` | 1.5 ms reorder/tail defaults, deficit-only requests, bounded retries and a byte/frame-bounded retransmit cache |
| `pacer` / `abr` | 2.5x-3x capped microbursts; fast decrease on loss/NACK/RTT/gap, slow clean-report increase, adaptive parity 2-4 |

> **Header correction from implementation:** the Revision 3 sketch placed a send timestamp after PTS. The implemented header carries `frame_size` instead. Every video and parity packet repeats the exact encoded frame length, so a recovered tail shard can be trimmed deterministically even when the original final shard was lost. Send timestamps were dropped because one-way delay cannot be interpreted without synchronized clocks; RTT is measured with ping/pong and feedback instead.

The remaining integration work is intentionally gated on the RF result: a narrow C ABI and bounded sender queue, UDP socket ownership and callback registration, LTR acknowledgement/refresh feedback, receiver-report transport, OPV1 fallback selection, and the client-side receiver bridge into WebCodecs. Those pieces should be wired behind a runtime option and compared against the same arrival-gap and shown-frame matrix before OPV1 is retired.

---

## Appendix A - OPV2 transport core and wire format

The packet, FEC, fragmentation, reassembly, pacing, NACK, retransmit, and ABR pieces are implemented in `crates/orchard-transport`. This appendix records the wire shape and sender/receiver behavior they enforce. Socket ownership, the C ABI boundary, and runtime fallback remain integration work, so the section is still a specification for wiring rather than a claim that OPV2 is live.

### A.1 Packet model

| Field | Size | Purpose |
|---|---|---|
| Magic / version | 4 B | `OPV2`; reject mixed versions |
| Type | 1 B | video data, FEC parity, hello, helloAck, NACK, feedback, ping/pong |
| Flags | 1 B | keyframe, last fragment, retransmit, FEC parity |
| Header length | 2 B | future extension |
| Session id | 4 B | reject stray packets from an older session |
| Packet sequence | 4 B | monotonic per sender; detects loss and reordering |
| Frame id | 4 B | associates fragments with one access unit |
| Relative PTS | 4 B | presentation timestamp in every packet, not only fragment 0 |
| Frame size | 4 B | exact encoded access-unit length; trims FEC padding after recovery |
| Fragment index / count | 2 B + 2 B | reassembly bounds |
| FEC group id | 2 B | per-frame group number; 16-bit for large 4K keyframes |
| FEC index | 1 B | 0 .. K+M-1 within the group |
| FEC data count K | 1 B | exact number of data shards in this group |
| FEC parity count M | 1 B | exact number of parity shards in this group |
| Reserved | 1 B | alignment; future use |
| Payload length | 2 B | bounded to keep datagrams below the path MTU |

Use datagrams of roughly 1200 bytes including the header so the UDP payload stays below a typical 1500-byte Ethernet/Wi-Fi MTU after IP and UDP headers. Do not rely on IP fragmentation. The PTS must be in every packet because a receiver cannot wait for fragment 0 to learn the frame deadline; use a 32-bit relative timestamp and wrapping subtraction. Every packet, including parity, also carries the exact frame size and its group's K and M, so a partial final group is self-describing even when its last data fragment is lost and zero padding can be trimmed exactly after recovery. The fixed header is 40 bytes with the reserved alignment byte.

### A.2 Sender behavior

- Build a shared Rust `orchard-transport` crate with a narrow C ABI. The Swift host's VideoToolbox callback copies compressed bytes and metadata into a bounded queue; it never blocks on a socket. The same crate will later serve the Windows NVENC host.
- Pace frames as micro-bursts at roughly 2.5x-3x the negotiated bitrate, with a cap based on the access-point queue. At 120 fps, 1.0x pacing would spend the entire 8.33 ms interval serializing one frame; 2.5x-3x drains a normal frame in about 3 ms and leaves airtime idle. Do not apply the same burst blindly to a multi-hundred-kilobyte keyframe.
- Split each access unit into ~1200-byte fragments. Use a per-frame Reed-Solomon group (for example 10 data + 2 parity), adaptive to measured loss, and never let a group span two frame IDs. Close the last group at the frame boundary even if it is partial, and put its K/M counts in every packet so the receiver can decode a tail loss.
- Put PTS, keyframe flag, and fragment metadata in every packet. The first fragment alone is not sufficient because losing it hides the frame deadline from the receiver.
- If the queue exceeds its latency budget, do not drop arbitrary P-frames. Request an LTR refresh or keyframe, discard the current dependent GOP, and resume from the newest complete reference.
- Use a receiver report every 100 ms to drive bitrate, FEC rate, and keyframe policy. Never increase bitrate based on send success alone.

### A.3 Receiver behavior

- Reassemble fragments into access units. Run Reed-Solomon as soon as any K packets of a (K, M) group arrive; cancel that group's armed NACK timer and push the recovered fragments to the frame assembler.
- Arm the 1-2 ms reorder timer only when a gap of >= 2-3 packets appears and the number of missing packets in the current FEC group exceeds M, or when packets from group N+1 arrive before group N has K packets. A gap that FEC can still heal must not trigger a NACK.
- For a 10+2 group that loses four data packets, request any two missing data fragments, then let RS reconstruct the other two. Do not wait for every original fragment. Suppress a NACK if now + RTT is already past the frame deadline.
- Use a 1-2 ms tail timer for losses on the final fragments of a frame. An immediate NACK on every 3-packet gap is too aggressive on Wi-Fi, where AMPDU block-ack retransmissions can reorder packets.
- If the missing fragment is recovered before the frame deadline, decode normally. If not, discard the frame and all dependent frames, then request an LTR refresh predicted from the newest acknowledged LTR token. Request a full IDR only after decoder error/reset or when no acknowledged LTR exists.
- Run an adaptive playout target: start at 20-30 ms on a clean LAN, grow after a detected link gap, then decay slowly. Keep the p95 target under 40 ms after the RF gate.
- After a catastrophic gap, jump to the newest complete frame rather than replaying stale motion. Log the skip explicitly.
- Never let NACK retransmissions create a storm; bound the history and suppress NACKs for frames that are already past their deadline.

### A.4 Congestion and adaptation

Feedback should include received packet count, unique/lost count, NACK count, RTT, arrival-gap p50/p95/max, decode queue depth, playout depth, LTR acknowledgement tokens, and separate PLI_LTR_REFRESH / PLI_FULL_IDR request counters. A simple controller is sufficient initially:

```text
if loss > 2% or nack_rate > 5% or rtt > 40 ms:
    target_bitrate *= 0.85          # fast decrease
elif loss < 0.2% and rtt < 15 ms and queue is healthy:
    target_bitrate *= 1.03          # slow increase, capped
clamp(target_bitrate, 8 Mbps, host_cap)
```

Keep OPV1 TCP selectable at runtime until OPV2 survives the same RF test matrix. The first OPV2 implementation should be judged by p99 arrival gaps, not average bitrate.

### A.5 Shared Rust transport crate

The transport crate should own packetization, pacing, FEC, NACK, feedback, and ABR; it should not own capture, encode, decode, or rendering. This keeps the same state machine on macOS and Windows and prevents a Swift implementation from drifting away from the Windows C++ host.

| Boundary | Responsibility |
|---|---|
| Swift host -> Rust (C ABI) | `push_frame(pts_us, keyframe, ltr_token, bytes)`; `ack_ltr`; `request_ltr_refresh`; `request_idr`; `set_bitrate` |
| Rust sender | Bounded queue, pacer, fragmentation, RS FEC, retransmit cache, feedback intake |
| Rust receiver | Reassembly, FEC/NACK, adaptive jitter target, frame output callback |
| Windows C++ host | Desktop Duplication/WGC + NVENC; calls the same Rust sender ABI |
| Tauri client | Uses the Rust receiver directly; no duplicate protocol state in JS |

Build the crate as `staticlib` plus `rlib`: link the static library directly into the Swift host, and import the rlib into `src-tauri`. Do not use a separate transport process; that adds IPC serialization, scheduler wakeups, and TCC lifecycle problems. The FFI boundary carries compressed bytes only; GPU textures and encoder sessions never cross it. Use an owned copy into the sender queue so the VideoToolbox buffer can be released immediately. Register C function-pointer callbacks for `on_request_ltr_refresh`, `on_request_idr`, and `on_target_bitrate_changed` so the Rust sender can signal the encoder without polling.

## Appendix B - Reviewer first-hour checklist

1. Run the Mac loopback probe first. Expect ~120 fps and p99 arrival gap under 15 ms. If it is not smooth, stop: the host changed or the probe is wrong.
2. Run the Windows LAN probe against the Mac. On the original channel-36 link this exposed the ~90 ms p99 fault; after the 149/80 change, expect p95 under 15 ms during an active stream.
3. Run `ping -n 200 <mac-ip>` from Windows while the Mac is idle. Confirm that the 70-160 ms spikes exist without streaming.
4. Check the Mac Wi-Fi: `system_profiler SPAirPortDataType` for channel, PHY, signal/noise, and transmit rate; `ifconfig awdl0` for AWDL status.
5. Try `sudo ifconfig awdl0 down`, then repeat steps 2 and 3. Re-enable AWDL when finished.
6. If possible, move the AP to channel 149/153/157/161 at 80 MHz and repeat. If the Mac has a usable Ethernet path, test it as the control case.
7. The RF gate is passed on this link. Rebuild and test the current client; verify 120 decoded / 120 shown / 0 drops and the Low profile p95 client lag near 20 ms.
8. OPV2 is wired behind the viewer transport selector and has been measured at 1440p120/1080p120. Keep both profiles and TCP fallback; next validate injected loss and add end-to-end latency instrumentation.

> **Control experiment:** a wired Mac would produce a direct comparison between the loopback result and the Wi-Fi result. If wired is smooth and Wi-Fi is not, no client-side algorithm can close the gap without adding buffer or skipping frames.

---

## Appendix C - Glossary and measurement definitions

| Term | Definition |
|---|---|
| PTS | Host capture presentation timestamp in microseconds; the client anchors playout to it. |
| Client lag | performance.now() at canvas draw minus JavaScript arrival time of that PTS. Not glass-to-glass. |
| Decode age | Decoder output time minus JavaScript arrival time of the encoded chunk. Measures decode queueing. |
| Arrival gap | Time between consecutive video packet receipts in JavaScript or in a direct TCP probe. |
| Shown | Number of frames actually drawn to the canvas in the last second; the metric that matters for visible smoothness. |
| Cadence jitter | p95 absolute deviation of presentation intervals from their median; includes catch-up frames. |
| q | Decoded frames waiting in the playout queue at status time. |
| SPS/PPS/VPS | HEVC parameter sets; sent in-band with each keyframe so a decoder can start at any IDR. |

End of document. The measurements in this report are from 22 October 2026 on the machine and network described above. Re-run the loopback and LAN probes after any RF change before drawing conclusions from client-side status alone.
