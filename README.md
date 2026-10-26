# OrchardPane 🍎🪟 (v1.0.0 Complete Codebase)

**OrchardPane** is a lightweight, native-performance, cross-platform open-source VNC / Screen Sharing client built specifically to control multiple headless **Apple Mac Minis** from a **Windows** PC using macOS's built-in Screen Sharing (`TCP :5900`).

## Two Ways to Run OrchardPane

### 1. Instant Zero-Setup Mode (Pure Python — Works Immediately on Windows)
Want to control your two Mac Minis right now without waiting for Rust or C++ build tools? Run the complete standalone application included in the root folder:
```bash
python orchardpane/orchardpane_standalone.py
```
This launches a multi-threaded RFB 3.8 + Apple Remote Desktop (`RFB 003.889` / Security Type 30 Diffie-Hellman + AES-128 & Security Type 2 VNC DES) client engine and opens the interactive **OrchardPane Stage Manager UI** in your browser at `http://127.0.0.1:8765`.

### 2. Native Desktop App Mode (Rust + Tauri v2 + React 19 + WebGPU)
To compile the native `.exe` / `.msi` desktop application with [Rust](https://rust-lang.org/tools/install) and [Node.js](https://nodejs.org/):
```bash
cd orchardpane

# 1. Run all Rust unit tests
cargo test --workspace --exclude orchardpane-tauri

# 2. Launch the native Tauri v2 desktop window (from root or ui/)
npm run tauri:dev
# (or: npm run tauri -- dev)

# 3. Build an optimized standalone Windows .exe / .msi installer
npm run tauri:build
```

### 3. Android Presenter (`android-client/`)

A native Android client for the OrchardStream host. It negotiates H.264 by
default (HEVC is opt-in) and decodes with `MediaCodec` into a `SurfaceView`, and
supports OPV1/TCP plus OPV2/UDP media through the shared Rust FEC/reorder
receiver. Fresh installs start at 1080p60, CQ 84, with an 8 Mbps ceiling; a
Stream quality dialog offers resolution presets filtered by the hardware
decoder, frame rates derived from the active display (30/60 on a 60 Hz phone,
up to the panel maximum), CQ 60/72/84/92, codec, and a 70/150/300 ms latency
vs. smoothness playout profile. Frame-rate and bitrate-only changes apply live
through host controls 3/2 without reconnecting. A live HUD (long-press the
status text or pass `showStats`) exposes source/target fps, stutters, network
gaps, jitter buffer, decoder queue, and NACK counters, and can copy a snapshot
to the clipboard. Source PTS cadence also feeds the playout quantum and
presentation-stutter threshold, so a genuinely slower source is not mistaken
for lost 60 fps frames. A 1440p profile that the
phone cannot decode automatically steps down to 1080p; unsupported presets are
not offered. UDP sessions use a one-second host heartbeat and renegotiate after
three seconds of silence or a default-network change; three failed recoveries
fall back to TCP. Source-limited frame rates no longer trigger that fallback
unless the receiver also saw real packet loss.
Pointer moves are coalesced while gamepad/wheel deltas accumulate, so a TCP
retransmission burst cannot replay stale input. It also supports optional pinned
TLS 1.3 pairing, host capabilities, 48 kHz PCM audio, bidirectional text
clipboard, display switching, physical mouse/wheel, gamepad sticks/buttons,
IME/hardware keyboard, and relative game mode. Codec selection offers H.264,
HEVC, and manual AV1; a rejected decoder steps down AV1 -> HEVC -> H.264 and
then the resolution ladder, and AV1 stays out of automatic quality.

```bash
# Build the optional OPV2 native library first (Rust + NDK + cargo-ndk):
.\android-client\build-native.ps1

cd android-client
./gradlew :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n dev.orchardpane.mobile/.MainActivity \
  --es host 192.168.1.5 --ei port 5901
```

Without the native library the app still works over TCP. See
[`android-client/README.md`](android-client/README.md) for controls, extras,
mock-host verification, and limits.

### 4. iPhone and iPad Presenter (`docs/ios-client/`)

The [SwiftUI + VideoToolbox client](docs/ios-client/README.md) supports paired TLS,
H.264/HEVC/AV1, reconnect and decoder recovery, touch/trackpad/zoom, keyboard input,
saved hosts, Bonjour discovery, live metrics, adaptive local decode/thermal
bitrate, audio, text clipboard, and display switching. The Stream quality view
sets resolution, frame rate (up to the display's maximum), bitrate ceiling,
constant-quality target, and codec. The host owns network ABR from receiver
reports; the client controller now reacts only to decode latency and
low-power/thermal pressure so the two do not lower bitrate for the same event.
OPV2 UDP supports AES-256-GCM authenticated datagrams in paired mode and
plaintext in explicit Compatibility mode. It shares framing and Annex-B code
with the macOS Swift spike.
Build with `bash docs/ios-client/build.sh`; see the client README for mock-host
tests and signed iPhone deployment. Requires Xcode 27 / Swift 6.4 and iOS 27+.

### 5. Windows NVENC host enhancements

The native `crates/windows-host` host now advertises OPV1 capabilities and
supports:

- bidirectional UTF-8 clipboard (control 23 / type 14);
- WASAPI loopback system audio converted to 48 kHz stereo PCM (type 13);
- HEVC parameter-set caching across reconnects, so a second session gets
  VPS/SPS/PPS even when NVENC omits them from a new IDR;
- NVENC capability probing at startup and per-session codec selection
  (AV1, then HEVC, then H.264) from the client's hardware-decode mask. AV1
  (RTX 40-series and newer, per the driver's own codec list) sequence headers
  are cached across reconnects like HEVC parameter sets. See
  `docs/design/av1-negotiation.md`;
- OPV2/UDP media and the existing Windows absolute/relative input;
- receiver-report ABR with a 100/75/50% resolution ladder, plus live client
  bitrate and frame-rate controls. Because the NVENC wrapper has no in-place
  reconfigure call, the capture thread rebuilds the encoder session when
  bitrate, resolution, or fps changes and reuses the last captured texture;
- opt-in pinned TLS 1.3 + `OPA1` pairing via `--pairing-key-file`.

The Windows viewer consumes that audio with Web Audio scheduled on the video
PTS clock, and offers explicit host-clipboard fetch/copy/send controls. The
default remains trusted-LAN Compatibility mode; pairing is opt-in. Paired OPV2
is available with AES-256-GCM authentication, while legacy OPV2 stays plaintext.

The Windows native presenter decodes AV1 with Media Foundation's
`MFVideoFormat_AV1` decoder (Microsoft AV1 Video Extension) and presents it on
the DXGI swapchain; the macOS presenter builds an `av1C` description from the
keyframe's sequence-header OBU and feeds VideoToolbox. AV1 is manual-only on
every client until the reported HEVC-vs-AV1 bitrate gap is addressed. The
client matrix was verified on the Windows RTX 40 viewer, a Mac mini M4, an
iPad Air M3, and an iPhone 15 Pro Max (A17 Pro). See
`docs/design/av1-negotiation.md` for the full matrix, the UDP loss caveat, and
the host-side forced-IDR mitigation.

## Low-latency video: OrchardStream (macOS host)

Apple's built-in Screen Sharing is a pixel protocol: one full 1080p frame is
8.29 MB, so video tops out at 4-5 fps over Wi-Fi. The `macos-host/` directory
contains a native Swift host that captures with **ScreenCaptureKit**, encodes
with **VideoToolbox HEVC or H.264**, and uses content-adaptive constant quality
by default. The bitrate selector is a ceiling, not a target (CQ allows a short
1.15x burst headroom), so desktop/text scenes stay far below it while a complex
scene can still use the full budget. HEVC uses roughly 2.5x fewer bits than
H.264 at the same quality, and H.264 is the automatic fallback.

On the Mac:

```bash
cd macos-host
swift build -c release
.build/release/orchardpane-host --encodetest --codec hevc --seconds 2  # no permission needed
.build/release/orchardpane-host --selftest --seconds 5                # needs Screen Recording
caffeinate -u -t 2                                                    # wake a sleeping panel
caffeinate -d -i -m .build/release/orchardpane-host --port 5901 --fps 144 --bitrate 80000
```

In the Windows app, click **OrchardStream β** (bottom right). The host
advertises `_orchardpane._tcp` over Bonjour, so the Mac appears by name and the
address/port fill in automatically. **Auto-connect** is on by default; the
manual **Scan → Connect** flow and a typed IP still work. Choose
**1080p / 1440p / 4K**, **30 / 60 / 90 / 120 / 144 fps**, a bitrate ceiling, a
quality target (**Efficient / Balanced / Sharp**), and
**Auto / AV1 / HEVC / H.264** (H.264 is the default for new installs; AV1 is a
manual choice until its rate control is tuned).
**Match Mac refresh** is enabled by default: the host switches the Mac panel to
the selected rate before capture, so 120 fps is 120 real frames rather than
duplicated 60 Hz frames. If the panel cannot reach the requested rate, the host
keeps the closest supported mode, clamps the stream, and reports the actual fps
in the handshake. Settings persist across launches. See `macos-host/README.md`
for permissions and `macos-host/PROTOCOL.md` for the wire format.

The viewer's **P95 HUD** reports p95 host-capture-to-draw latency, p95
receive-to-draw, aggregate/p95 packet loss, RTT, transit, and encode time.
Those are software-path numbers. Use
[`docs/verification/latency-and-fuzz.md`](docs/verification/latency-and-fuzz.md)
for the external-camera glass-to-glass and A/V measurement procedure, the OPV2
fuzz targets, and the real Android/iPhone smoke scripts.

Requirements: macOS 13+, Screen Recording and Accessibility permissions.
Constant-quality mode needs macOS 27; older systems automatically use VBR. The
host package is compiled against a real macOS 14 SDK in CI on every push. The
Windows client has been verified end-to-end at **2560x1440 @ 60 fps HEVC** and
**2560x1440 @ 30 fps**, with automatic H.264 fallback (verified by pinning the
host with `--codec h264`). The current hardware-CQ fallback is verified, but
high-refresh performance still needs a real-content benchmark. A locked-screen
cursor probe capped near **110 fps** at a 120 fps target and delivered **~80 fps**
at 90 fps on a 120 Hz panel (which has no native 90 Hz mode). 1080p120 and
1440p90 remain safer encoder-load targets on the base M4; 1440p144 is an
experiment. The existing RFB session path is unchanged.

The 25 October 2026 Android/2.4 GHz matrix measured **1080p60 H.264 CQ 84 at
60 fps, 2.6 Mbps, and 1-2 queued decoder frames** on a real Honor phone, with
H.264 CQ 84 replacing the former 720p60 default on fresh installs. The same
phone's H.264 and HEVC decoders reject 1440p and now fall back to 1080p. 90 fps
was validated with a 90 fps replay after switching the vendor refresh setting
from Auto to High; 120 fps needs a 120 Hz panel, and this phone is 90 Hz. See
[`docs/verification/quality-matrix-2026-10-25.md`](docs/verification/quality-matrix-2026-10-25.md).
Performance hardening details are in
[`docs/verification/performance-optimizations-2026-10-25.md`](docs/verification/performance-optimizations-2026-10-25.md).

## How it compares

OrchardPane already has the pieces that are hard to retrofit: native
ScreenCaptureKit capture, hardware VideoToolbox encoding, HEVC, an efficient
constant-quality desktop mode, and one-click LAN discovery with auto-connect.
The current TCP transport is the reliable baseline for a trusted LAN.

- **Versus Moonlight/Sunshine:** Moonlight is the stronger game-streaming
  stack today. It uses UDP with Reed-Solomon FEC, NACK/retransmission,
  pacing, reference-frame invalidation and a small jitter buffer, plus audio
  and HDR/10-bit. OrchardPane's next milestone is the same UDP + FEC/NACK +
  pacing path; the detailed plan is in
  [`macos-host/STREAMING-ROADMAP.md`](macos-host/STREAMING-ROADMAP.md).
- **Versus RustDesk:** RustDesk is stronger on reach and trust: NAT traversal,
  relay, file transfer, and cross-platform installers. OrchardPane now supports
  opt-in pinned TLS 1.3 pairing on macOS and Windows hosts, plus text clipboard
  and system audio, but it still targets a trusted LAN and has no relay.
- **Where OrchardPane wins:** it is a native macOS host with no GPU-vendor
  lock-in, an efficient constant-quality HEVC desktop mode, selectable
  90/120/144 fps with automatic panel-refresh matching, local-cursor input
  latency, and a simple Bonjour + auto-connect setup.

The roadmap is explicit about the remaining gaps: UDP/FEC/NACK/pacing on the
mobile and legacy paths, bounded sender queue and adaptive bitrate, HDR/10-bit/
4:4:4, NAT traversal/relay, and a signed Mac `.app`. None of those are claimed
as finished today.
