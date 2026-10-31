# 09 — Rust host engine shared by Mac and Windows

Decision: D1 in the [design](../../design/phase-1-mac-mini-from-windows.md)
(owner-approved: all-Rust host engine, SwiftUI only for the menu bar).
Dependencies: 03-M1 (`crates/protocol`), spike S5. Unblocks 01 Part B, 02,
05-M1+, 06-M4, 07-M2+.

## Goal

One Rust host engine that both desktop hosts run. On the Mac it calls Apple's
media and input frameworks directly from Rust, so the protocol, sessions, ABR
and every new feature exist once. The Swift host is deleted when the Rust Mac
host matches it on the rig.

**User-visible outcome:** none by itself. The Mac host behaves the same or
better: same pairing, same picture, lower or equal CPU and latency. After this
lands, Phase 1 features arrive on Mac and Windows hosts together.

**Non-goals:** Android or iOS hosts (Android `MediaProjection` stays Kotlin,
the iOS broadcast extension stays Swift); new features during the move (they
land after parity); QUIC; changing any wire format.

## Current state (verified)

- **Windows host** `crates/windows-host`: `host.rs` (1,712 lines) has the
  engine-shaped code: `run_with_shutdown`, `handle_connection`,
  `admit_and_serve`, a `FrameSink` trait (`MediaSink`), `serve_client<S>`
  generic over the stream, `handle_control`, parameter-set helpers
  (`ensure_parameter_sets`, `ensure_av1_sequence_header`). It accepts through
  `oyna_device::HostAcceptor` (device TLS, pairing, one-off, legacy
  `OPA1`/`OPA2`). `capture.rs` (2,226 lines): WGC/DXGI capture, NVENC/AMF/QSV/MF
  probing, a WGC worker process. `audio.rs`, `opus.rs` (opus-rs, 192 kbps),
  `clipboard.rs`, `consent.rs`.
- **Mac host** (Swift, `macos-host/Sources/OynaHost`, ~5,100 lines):
  `CoreListener` terminates device TLS from the Rust core and **proxies
  plaintext over loopback** to the Swift backend with an `OYI2` preamble;
  `Server.swift` parses OYN1, drives `Capturer` (ScreenCaptureKit), `Encoder`
  (VideoToolbox, CQ 0.72, VBR fallback, low-latency encoder retry),
  `FramePacer`, `AudioCapture` + `OpusEncoder`, `Input` (CGEvent, keysym map),
  `HostClipboard`, `DisplayMode` (refresh match), `Advertiser` (Bonjour),
  `ApprovalRelay`, `ReplayClip` (`--mock-stream`); OYN2 through the C ABI of
  `crates/oyna-transport` (`COYN2/opv2.h`).
- Discovery: `crates/bonjour-discovery` uses `mdns-sd` (its own responder).
- Keystore: Swift implements `PlatformKeyStore` (Keychain) for `core-ffi`;
  Windows uses `oyna_device::DpapiKeyStore` (TPM/CNG + DPAPI).
- Workspace lints: `unsafe_code = "deny"`, `undocumented_unsafe_blocks = "deny"`.

## Design

### Crates

```
crates/host            engine, platform-neutral (tokio)
crates/host-macos      macOS backends (objc2), cfg(target_os = "macos")
crates/windows-host    Windows backends + the existing oyna-win-host binary
crates/host-ffi        UniFFI control API for the SwiftUI menu-bar app (and later WinUI hosting)
```

**`crates/host` (`oyna-host-engine`)**

- `HostEngine::start(config, backends, prompter, observer) -> EngineHandle`;
  `EngineHandle::{stop, pause, resume, open_pairing_offer, close_pairing_offer,
  trusted_devices, revoke, stats}`.
- Owns: accept loop through `HostAcceptor` (no loopback proxy, no `OYI2`; the
  TLS stream is served directly), admission (viewer slots, busy ack, view-only,
  one-off timer and 10 s control delay, headless approvals), OYN1 session loop
  via `crates/protocol`, OYN2 `ThreadedSender`, ABR, NACK/feedback handling,
  timing/pong, capabilities JSON, trust record sync, and later files (06),
  viewport (05), refinement/LTR (07).
- **Backend traits** (one implementation per platform):
  ```text
  trait DisplaySource   { list() -> Vec<DisplayInfo>; open(id, CaptureConfig, Arc<dyn FrameSink>) -> CaptureHandle }
  trait CaptureHandle   { reconfigure(CaptureConfig); request_keyframe(); set_bitrate(kbps);
                          set_fps(fps); refine_now(); stop() }
  trait FrameSink       { on_encoded(EncodedFrame<'_>) }   // borrowed bytes, no copy
  trait InputSink       { pointer(..); key(keysym, down); scroll(..); release_all() }
  trait AudioSource     { start(AudioConfig, Arc<dyn AudioSink>) -> AudioHandle }
  trait Clipboard       { read() -> Option<String>; write(&str); watch(callback) }
  trait Advertiser      { register(name, port, txt); unregister() }
  trait HostPrompter    { confirm_pairing(..); enter_code(..); ask_one_off(..) }  // async
  trait HostObserver    { session_started(..); session_ended(..); permission_problem(..); stats(..) }
  ```
  Capture and encode are one backend on purpose: hardware encoders want the
  capture surface directly (IOSurface / D3D11 texture) with no copy between them.
- `EncodedFrame` carries `&[u8]` Annex-B/OBU bytes, PTS, key flag, capture
  timestamp, LTR token (07). Parameter-set and AV1 sequence-header helpers move
  here from `windows-host`.

**`crates/host-macos` (`oyna-host-macos`)**

- Bindings: `objc2`, `objc2-foundation`, `objc2-screen-capture-kit`,
  `objc2-core-media`, `objc2-core-video`, `objc2-video-toolbox`,
  `objc2-core-graphics`, `objc2-app-kit` (pasteboard), `block2`,
  `security-framework` (Keychain), `objc2-local-authentication` (unlock).
  Missing declarations are written by hand in `sys.rs`. `unsafe` is allowed only
  in `sys.rs` and the `ffi_*` modules (`#![allow(unsafe_code)]` there), every
  block with a `// SAFETY:` comment.
- **Capture + encode (zero copy, [gpu-media-path.md](../../design/gpu-media-path.md)):**
  `SCStream` is configured for IOSurface-backed NV12 (`420v`) output in sRGB
  (`colorSpaceName = kCGColorSpaceSRGB`, owner decision; P3 and HDR come in
  Phase 3) with `queueDepth` 3, so the display pipeline converts colour in hardware and the
  encoder needs no conversion; buffers arrive on a dedicated serial dispatch
  queue and the same callback hands them to `VTCompressionSessionEncodeFrame`.
  The VideoToolbox output callback passes the `CMBlockBuffer`'s memory (a list
  of contiguous ranges) to `FrameSink::on_encoded` as a borrowed AVCC view with
  the parameter sets; the packetizer writes Annex-B start codes while it copies
  and encrypts into datagrams, so that pass is the only CPU write of the
  bitstream. No allocation per frame.
  Ports the Swift encoder settings exactly first (CQ 0.72 with
  `DataRateLimits`, VBR fallback, low-latency spec retry, keyframe interval),
  including the current `AllowTemporalCompression` value, so parity is measured
  like for like; 07 changes it afterwards.
- **Real-time threads:** encoder output and the OYN2 sender run on threads
  with `pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE)`; the tokio
  runtime handles control I/O only.
- **Input:** `CGEventCreateMouseEvent`/`CGEventCreateKeyboardEvent`/scroll
  events posted at `kCGHIDEventTap`; keysym → `CGKeyCode` table ported from
  `Input.swift` (`KeyMapping`) with its unit tests; modifier tracking and
  `release_all` identical to Swift.
- **Audio:** ScreenCaptureKit audio output (`capturesAudio`,
  `excludesCurrentProcessAudio`), 48 kHz stereo float → Opus with `opus-rs`
  (same encoder as Windows; replaces `OpusEncoder.swift`). PCM mode kept.
- **Clipboard:** `NSPasteboard.generalPasteboard` `changeCount` polled every
  250 ms on the main thread (as AppKit requires), text only, 64 KB.
- **Displays:** `SCShareableContent` + CoreGraphics mode switching (port of
  `DisplayMode.swift`, `--match-refresh`).
- **Advertising:** `DNSServiceRegister` from `dns_sd.h` (system mDNSResponder;
  `mdns-sd` would run a second responder on port 5353 and fights Local Network
  privacy), behind the `Advertiser` trait.
- **Keystore:** `PlatformKeyStore` implemented in Rust over Keychain with the
  existing mode-0600 file fallback when no Keychain is available (headless/SSH),
  so the identity directory written by the Swift host opens unchanged.
- **Permissions:** `CGPreflightScreenCaptureAccess`, `CGRequestScreenCaptureAccess`,
  `AXIsProcessTrustedWithOptions`, reported through `HostObserver`.

**`crates/host-ffi` (`oyna_host_ffi`, staticlib for the Mac app)**

UniFFI over `EngineHandle`, `HostPrompter` and `HostObserver` as foreign
traits (Swift implements them with SwiftUI windows), `HostConfig` record.
Control only; no media crosses it.

**Binaries**

- `oyna-host` (Rust, in `crates/host-macos/src/bin/`): CLI with the same
  flags as the Swift CLI (`--port`, `--device-dir`, `--pair-device`,
  `--pair-typed`, `--accept-pairing`, `--accept-one-off`, `--require-consent`,
  `--view-only`, `--max-viewers`, `--list-devices`, `--revoke-device`, `--fps`,
  `--bitrate`, `--codec`, `--rc`, `--quality`, `--match-refresh`,
  `--steady-cadence`, `--show-cursor`, `--mock-stream`, `--selftest`,
  `--encodetest`, `--list-displays`, `--pairing-key-file`), so rig scripts and
  the rig keep working. Flags parsed with `clap`.
- `oyna-win-host` keeps its binary name and arguments.

### Process and thread model (Mac)

```
SCStream queue (serial, user-interactive) ─► VTCompressionSession ─► VT output callback
   ─► Annex-B in pooled buffer ─► FrameSink (engine) ─► OYN2 ThreadedSender thread ─► UDP
tokio runtime (2 workers): accept, TLS, OYN1 control read/write, ABR, trust sync
main thread: AppKit/SwiftUI (menu bar), pasteboard polling, permission probes
```

### Data and compatibility

Wire output must be byte-compatible with the Swift host for every existing
packet type and with OYN2 (same `oyna-transport` sender); capabilities
JSON keys identical (`HostFeatures`). The `OYI2` loopback preamble disappears
because nothing proxies any more; it was internal to the Swift host.

### Failure and recovery

- SCStream stops (`-3801` permission, display gone) → observer
  `permission_problem` / capture restarted on the next display; session gets a `notice`.
- VideoToolbox session invalidated (sleep, GPU reset) → recreate, force key frame.
- Backend panic: release profile is `panic = "abort"`; capture/encode
  callbacks never unwrap; errors are logged with `tracing` and surface as
  observer events.

## Spike S5 (2 days, before M2)

Rust-only prototype on the Mac mini: `SCStream` → `VTCompressionSession` →
Annex-B → file, 1440p60, 60 s. Check: the objc2 crates cover the needed
APIs (list what had to be hand-declared), no per-frame allocation (Instruments
Allocations), CPU vs the Swift host's `--selftest` on the same scene (target:
equal or lower), Screen Recording prompt attributed to the binary. Record in
`docs/verification/phase-1-spike-rust-mac-capture.md`. If a framework cannot be
bound reasonably, that single backend function may be a small Objective-C file
compiled by `cc` in `crates/host-macos/native/` (still no Swift on the hot path).

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| S5 | Spike above | n/a | Record |
| M1 | `crates/host` engine extracted from `windows-host/src/host.rs` with backend traits; Windows host runs on it, behaviour-neutral | Unit: admission (busy, view-only, one-off delay), control handling, capabilities JSON golden; existing windows-host tests; `crates/device` tests | Phase 0 flows on the Windows host (Tauri, Honor, iOS viewers) unchanged |
| M2 | `crates/host-macos` capture + encode backend; Rust `oyna-host --encodetest`, `--selftest`, `--list-displays` | Annex-B conversion and parameter-set unit tests; the Rust `--encodetest`/`--selftest` run next to the Swift ones locally and nightly | Byte stream decodes in the Tauri viewer; CPU ≤ Swift host |
| M3 | Input, clipboard, audio (Opus/PCM), display selection and refresh matching | Keysym table tests ported from Swift; Opus frame tests (existing decoder check) | Typing/clicking/scroll/clipboard/audio from Tauri and iOS |
| M4 | Keychain keystore + file fallback, LocalAuthentication unlock, dns-sd advertiser, permission probes; full CLI flag set | Keystore round-trip opens a Swift-created identity dir fixture; flag parsing tests | Rust host opens the Mac mini's existing identity: already-paired viewers connect without re-pairing |
| M5 | Parity pass: every row of the parity list below, side by side with the Swift host | Compat matrix in plan 08 | Rig numbers: first frame, latency, CPU, idle traffic equal or better |
| M6 | `crates/host-ffi`; menu-bar app (01 Part B) switches to the Rust engine; a week of daily use | Swift app tests against the generated bindings | Daily use on Rust engine |
| M8 | Windows encoder backends for AMD and Intel called directly: **AMF** (AMD) and **oneVPL** (Intel) from Rust, input = the captured D3D11 texture (no copy), H.264/HEVC/AV1 where the GPU supports them, low-latency presets, intra-refresh and reference-frame invalidation exposed through the same `CaptureHandle` API as NVENC; Media Foundation (`wmf.rs`) stays as the fallback for anything else | Unit: config builders, capability probe parsing; `#[ignore]` hardware tests per vendor | AMD and Intel machines (borrowed if needed): codec list, encode latency, 3% loss behaviour equal to NVENC |
| M9 | Windows host zero-copy pass (audit W2–W6 in `gpu-media-path.md`): Desktop Duplication in-process as the primary capture (dirty/move rects exposed for still detection), WGC in-process where duplication is unavailable (worker process and loopback removed); NVENC reads the captured texture directly (registered resource, encode before `ReleaseFrame`, GPU ring only per the register); GPU fences/queries instead of the 1×1 staging `Map`; packetize from the locked bitstream (no `to_vec()`); transport sender borrowed path everywhere with pooled datagram buffers | Counting-allocator steady-state test for the sender; `MediaPathStats` counters asserted in `#[ignore]` hardware tests (0 CPU pixel bytes, 0 GPU copies, 0 blocking waits) | GPUView/PIX trace shows no copy or CPU wait per frame; host encode-to-send p95 lower than before |
| M7 | Delete the Swift host (`macos-host/Sources/OynaHost`, `COYN2`), README, packaging; keep `apple-client-core` (viewers use it) | Local checks green; nightly rig run green | Fresh install from the new bundle |

### Parity list (M5 gate)

Device TLS sessions, pairing by comparison and typed, one-off with 10 s
control delay and 1 h cap, headless approvals, trust record sync and
revocation, legacy `--pairing-key-file` `OPA1` + `OPA2` upgrade (12-month
window), OYN1 TCP and OYN2 UDP with per-session keys, H.264/HEVC with CQ and
VBR fallback, frame-rate and bitrate control, match refresh, steady cadence,
display list and selection, cursor show/hide, PCM and Opus audio, clipboard
both ways, view-only, max viewers, consent prompt, `--mock-stream`,
`--selftest`, `--encodetest`, `--list-devices`, `--revoke-device`.

### Windows encoders (owner decision: vendor SDKs directly)

Today NVENC is called directly (`capture.rs`, patched `third_party/nvenc`),
while AMD and Intel GPUs go through Media Foundation's H.264 encoder
(`crates/windows-host/src/wmf.rs`), which hides low-latency and recovery
controls. M8 adds direct backends:

- **AMF:** the runtime (`amfrt64.dll`) ships with the AMD driver and is loaded
  at run time; Rust declarations for the needed AMF interfaces (component
  factory, `AMFVideoEncoderVCE_AVC`, `AMFVideoEncoder_HEVC`, `AMFVideoEncoder_AV1`)
  written by hand from the MIT-licensed AMF headers. Low-latency usage, no
  B-frames, intra-refresh (`IntraRefreshNumMBsPerSlot`), LTR where supported.
- **oneVPL:** the dispatcher loads the Intel runtime shipped with the driver
  (`libmfx64-gen.dll`); bindings generated from the MIT-licensed oneVPL headers.
  `MFX_TARGETUSAGE_BEST_SPEED`, low-latency (`AsyncDepth = 1`), D3D11 surface
  input, intra-refresh (`mfxExtCodingOption2::IntRefType`), reference list
  control for invalidation.
- One `HardwareEncoder` trait in `crates/windows-host` over NVENC, AMF and
  oneVPL, chosen by probing in that order for the GPU that owns the captured
  output; Media Foundation last.
- No encoder code of our own is shipped: these SDKs drive the GPU vendors'
  hardware encoders (architecture rule on patent-encumbered encoders).

## File map

New: `crates/host/{Cargo.toml, src/lib.rs, src/engine.rs, src/admission.rs,
src/session.rs, src/backend.rs, src/capabilities.rs, src/parameter_sets.rs,
src/prompter.rs, src/observer.rs, src/tests.rs}`;
`crates/host-macos/{Cargo.toml, build.rs, src/lib.rs, src/sys.rs,
src/capture.rs, src/encoder.rs, src/annexb.rs, src/input.rs, src/keymap.rs,
src/audio.rs, src/clipboard.rs, src/displays.rs, src/advertiser.rs,
src/keystore.rs, src/permissions.rs, src/bin/oyna-host.rs, native/ (only if S5 needs it)}`;
`crates/host-ffi/{Cargo.toml, src/lib.rs, src/bin/uniffi-bindgen.rs, README.md}`;
`crates/windows-host/src/encoder/{mod.rs, nvenc.rs, amf.rs, amf_sys.rs, onevpl.rs, onevpl_sys.rs}` (M8);
`docs/verification/phase-1-spike-rust-mac-capture.md`.

Modified: `Cargo.toml` (members); `crates/windows-host/src/{host.rs, lib.rs,
main.rs}` (backends over `crates/host`); `macos-host/App/*` (01 Part B);
`macos-host/build.sh` → builds the Rust host and `host-ffi`; `docs/packaging.md`;
`scripts/prepare-win-host.js` (unchanged output name); `AGENTS.md`.

Deleted (M7): `macos-host/Sources/OynaHost/*`, `macos-host/Sources/COYN2/*`,
`macos-host/Package.swift` host targets, `macos-host/oyna-host.command`
(replaced), and `macos-host/PROTOCOL.md` moves to `docs/protocol/opv1.md`.

## Test plan

- Unit: engine logic with fake backends (deterministic clock); Annex-B,
  parameter sets, keysym tables, capabilities golden JSON against the Swift
  host's output captured on the rig.
- Integration: `crates/e2e-tests` runs the engine with a fake capture backend
  and `crates/viewer` (03) over loopback: handshake, OYN2 frames, input,
  clipboard, trust sync, one-off, busy.
- Hardware: every viewer (Tauri, WinUI, iOS, Android, macOS viewer) against
  the Rust Mac host; the Windows host against Tauri/Honor/iOS after M1.
- Measure: host CPU at 1440p60 < 5% and ≤ Swift host; first frame ≤ 1 s;
  glass-to-glass ≤ 35 ms; memory; no per-frame allocations (Instruments).
- Commands: `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace --exclude oyna-tauri`, `npm run check:ipc`
  (Tauri's host commands keep their signatures), `macos-host/build.sh`.

## Compatibility and rollback

No wire change; viewers cannot tell the hosts apart except by the `notice`
version string. The identity directory format is unchanged, so pairings carry
over. Until M7 the Swift host stays buildable and the menu-bar app can choose
either engine (setting "Engine: Swift / Rust", debug only). Tauri's Windows host
commands (`start_hosting`, `start_oyna_windows_host`) keep their IPC
signatures; `check:ipc` passes.

## Risks

- `objc2` framework crates incomplete for ScreenCaptureKit/VideoToolbox → S5;
  hand declarations or a minimal Objective-C shim.
- Behaviour drift during the Windows extraction → M1 is behaviour-neutral and
  verified with the Phase 0 flows before the Mac backend starts.
- Two Bonjour stacks (dns-sd on Mac, mdns-sd on Windows) → both behind the
  `Advertiser` trait; TXT encoding shared and tested.
- Long path delays visible Phase 1 features → the interim menu-bar wrapper (01
  Part A) carries daily use meanwhile (owner decision).

## Open questions / decisions for the user

Decided (2026-10-31): AMD and Intel encoders are called directly through AMF
and oneVPL (M8), Media Foundation as the fallback.

Decided (2026-10-31): port the encoder settings exactly first, so parity is
measured like for like; plan 07 M1 changes them afterwards.
