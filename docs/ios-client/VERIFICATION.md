# Verification — 23 October 2026

Xcode 27.0, Swift 6.4, iOS 27.0 target. Native code uses Swift 6 language mode
and complete concurrency checking. Simulator signing is required for Keychain.

## Automated checks

- 18 shared Swift tests, including a live TLS integration test. Valid certificate
  pin/token accepted; wrong pin and wrong token rejected. Boundaries include TCP
  fragmentation, Annex-B delimiters/parameters, audio formats/lengths, Unicode
  clipboard limits, ACK transport, exact input bytes, hardware key release,
  letterboxing, zoom transforms, secondary-display origin, retry caps and adaptation.
- 44 Rust transport tests, including new C-adapter FEC loss recovery, frame
  reordering, ownership, feedback, null pointers and malformed datagrams.
- 126 repository Rust tests with `--exclude orchardpane-tauri`; 135 with the
  complete workspace. No failures. Transport Clippy and workspace formatting pass.
- Existing web UI typecheck, lint and production build pass. macOS Swift spike,
  macOS host, generic simulator (arm64/x86_64) and signed arm64 iPhone builds pass.
- AV1 was verified on two physical M3/A17 Pro devices with Xcode 27.1 and
  OS 27.0.1:
  - **iPad Air 11-inch (M3):** 1280x720@60 TCP reported 240 decoded frames,
    0 dropped, 0 reconnects; 2560x1440@60 UDP/OPV2 reported 450 decoded
    frames, 0 dropped, 0 reconnects, decode p50 3.9 ms / p95 4.4 ms.
  - **iPhone 15 Pro Max (A17 Pro):** 1280x720@60 TCP reported 12,780 decoded
    frames, 0 dropped, 0 reconnect, decode p50 2.6 ms / p95 3.5 ms. A
    2560x1440@60 TCP run at a 20 Mbps ceiling reported 4,108 decoded frames over
    about 68 s with 0 dropped, 0 skipped, 0 reconnects, video 19.5 / total
    19.5 Mbps, RTT 26.5 ms and decode p50 4.1 ms / p95 4.8 ms. The captured
    screen matched the Windows desktop at 1440p60.
  The Windows NVENC host selected AV1 in every case, and VideoToolbox created
  the `av1C` format description and decode session (status 0).
- An earlier 1280x720@60 UDP session lost one sender-side frame and AV1
  concealed the broken reference chain into corrupt deltas. The host now
  forces an IDR after a sender frame drop; the subsequent 1440p60 UDP run had
  zero drops and was clean. A targeted single-drop recovery test is still
  needed before treating AV1 over lossy UDP as reliable.
- The macOS Tauri presenter was built and run on the Mac mini M4, macOS
  27.0.1, Xcode 27.1. AV1 at 2560x1440@60 reached 366+ frames with zero
  failures at both the 80 Mbps and 20 Mbps ceilings, and the opt-in probe
  decoded and wrote a 1280x720 frame of the Windows desktop. The test used a
  loopback TCP proxy because the locked GUI session could not grant Local
  Network permission to the development bundle.
- Nine native UI cases cover H.264 touch/drag/text/special keys/Control+A,
  HEVC, HEVC rejection/fallback, discovery, paired audio and both clipboard
  directions, display switching, trackpad/scroll/right click, pinch/reset,
  full screen/landscape, persisted Keychain credentials, foreground resume,
  OPV2 playback, corrupt video recovery, dropped TCP and frozen video with live
  control traffic. `test-mock.sh` also checks the input wire log.

Final complete harness run: all nine UI cases passed (zero failures), followed
by a passing wire check for click/drag/release, `hello`, Tab, Escape, Control+A,
and key releases. The result bundle is
`.build/Logs/Test/Test-OrchardMobile-2026.10.23_05-12-16-+0500.xcresult`.

The harness creates real VideoToolbox H.264/HEVC clips at 1280×720/30 fps.
Legacy replays split TCP writes into 257/251-byte chunks. Credentials are temporary,
kept out of launch arguments and logs, imported into Keychain, and removed with
fixture cleanup. No Screen Recording or Accessibility permission is needed for mocks.

## Device and live-host observations

- Installed and launched on the connected iPhone 15 Pro Max, iOS 27.0.1, using
  development signing. Paired TLS replay on Wi-Fi produced approximately 30 fps,
  8.6 ms average decode time and 15.2 ms control RTT in one sampled interval.
  At 1,055 decoded frames: zero observed decoder/recovery errors or reconnects,
  1,046 completed audio playback callbacks, and one audio queue reset. A longer
  sample reached 4,693 frames and 4,684 playback callbacks with the same single
  queue reset, zero video recovery errors and zero reconnects. The final installed
  build was launched again and produced fresh paired video/audio diagnostics.
- The initial client also verified H.264/HEVC on this iPhone and received actual
  touch/drag/release packets from the phone. Enhanced gestures and keyboard
  layouts have simulator UI coverage; see the remaining manual checks below.
- iPad Pro 11 simulator: OPV2 mock playback held around 30 fps, 4.3 ms decode,
  zero observed decoder/recovery errors and no reconnects in the retained sample
  at 1,084 frames. An earlier load test exposed event-queue pressure; the client
  now retains TCP reads until consumed and coalesces timer wakeups.
- A real ScreenCaptureKit/VideoToolbox Mac host streamed over paired TLS to the
  iPad simulator: 1114×720, about 30 fps in a changing desktop sample, with audio
  packets and completed playback callbacks. At 1,141 frames, zero observed
  decoder/recovery errors or reconnects. The host advertised 60 fps; observed
  desktop/capture cadence was lower. This is not a 60/120 fps benchmark.
  Later the capture source became unavailable and the host closed the session;
  busy/unavailable capture responses are treated as retryable by the client.
- Existing Windows host `192.168.1.5:5901` accepted TCP connections but returned
  no OPV1 response to either TCP or UDP requests during this run. Its live
  streaming path could not be validated. It has not received the new macOS
  pairing/audio/clipboard/display extensions.

All timing samples are local diagnostic observations, not glass-to-glass latency
or a controlled performance comparison. Queue resets differ from individual
lost audio buffers; decoder recovery counts do not count every network loss.

## iPad Air 11-inch (M3), iPadOS 27.0.1 — 26 October 2026

- Installed and launched over USB with `docs/ios-client/run-device.sh`; the iPad UDID
  was registered in the team profile automatically. Developer Mode and Local
  Network access were already enabled. The iPad panel is 60 Hz, so the 120 fps
  request negotiates to 60.
- Live Windows NVENC host, 1080p60 HEVC, CQ 72/84, paired TLS 1.3 + AES-GCM UDP:
  59.8–61 fps, decode p50 6.7–6.9 ms / p95 11.0–12.4 ms, 0 dropped or skipped
  frames, 0 reconnects over 3,249 frames including a background/foreground
  round trip. Total ingress was 6.1–10.7 Mbps; decoded video payload was
  3.5–6.5 Mbps. Audio remained silent because the Windows host had no captured
  audio in this run.
- An early 1440p60 HEVC run on the same iPad decoded at about 24.6 ms and fell
  to 32 fps under a high-motion test page. AV1 hardware decode is much cheaper
  (p50 3.9 ms / p95 4.4 ms at 1440p60), so `Quality` now starts at 1440p30 and
  climbs to 1440p60 after clean samples; `Balanced` keeps the 1080p60 start.
- A reconnect loop was observed once: the host reported 244 frames per ~4 s
  session while the client showed 1 fps, 0 decoded frames, and 88 reconnects.
  The fixes are: request an IDR immediately after the hello ACK, reset a stale
  VideoToolbox session after a 3 s video stall without tearing down the
  transport, raise the video-stall reconnect watchdog to 30 s, complete partial
  keyframe parameter sets on the host, and deduplicate saved hosts by endpoint.
  Subsequent runs were stable with zero reconnects.
- Shared policy shadow/active runs: the policy chose
  `1920x1080@60 HEVC CQ84 8000kbps`. The hello carried
  `requested_width=1920 requested_height=1080 bitrate_kbps=8000 quality=84`;
  the host streamed at 1080p60; decode p50 6.9 ms / p95 11.0 ms; 0 drops,
  0 reconnects. Shadow reason was `hold`.
- Metrics now report video payload and total ingress separately, plus decode
  p50/p95. This makes the iOS HUD directly comparable with Android's
  video-only HUD and exposed the earlier cross-platform mismatch.
- Automatic quality is now the default. The connection form shows an
  `Automatic quality` toggle and a `Saver / Balanced / Quality / Latency`
  profile picker; manual resolution, frame rate, CQ, and bitrate moved under
  Advanced. With Automatic on, the policy selects the initial mode and applies
  fps changes through the host control channel. A geometry or codec change
  performs a controlled reconnect and resumes the policy at the chosen mode.
- `Balanced` on the same iPad held 1080p60 HEVC CQ84 8 Mbps at 60.5 fps,
  decode p50 6.9 / p95 11.0 ms, 0 dropped frames, 0 reconnects.
- An earlier `Quality` run, before the 1440p start change, exercised the live
  path: 1080p60 start, climb to 1440p60, then a fallback to 1080p60 when the
  measured decode budget was exceeded. Both geometry changes were controlled
  reconnects (2 total). The final 1080p60 run held 57 fps, decode p50 7.0 /
  p95 20.0 ms, video 4.2 / total 6.9 Mbps, and 0 dropped frames. Audio played
  344 buffers with 118 dropped during the two reconnects.
- The ladder is now sorted by pixel rate. Before the fix, a nominal down-step
  from 1440p30 to 1080p60 increased decode cost and the same client could
  backslide into 720p60. The cost-monotonic ladder and the presented-fps
  signal keep down-steps genuinely cheaper.

## Remaining manual/release checks

- Physical external keyboard, Bluetooth audio route changes/calls, VoiceOver,
  largest accessibility text sizes, freely resized iPad windows, multiple active
  audio windows, and long physical-device landscape sessions need hands-on QA.
- Thermal/power adaptation has controller coverage and live frame-rate support;
  no device was deliberately overheated. No sustained 120 fps or WAN-loss claim.
- Audio is uncompressed PCM with bounded buffering and approximate A/V sync.
  Secure UDP, compressed audio, file clipboard, microphone return, Internet
  rendezvous and independent per-client token revocation are separate extensions.
- Workspace Clippy still fails on pre-existing non-Windows input-injector stubs:
  unused x/y/delta/keysym parameters and an unnecessary return in
  `crates/input-injector/src/lib.rs`. The changed transport target is Clippy-clean.
- Xcode emits internal test-runner QoS/debugger/accessibility-bundle warnings.
  Automatic diagnostic collection is disabled because it previously hung after
  successful tests. The audio-session main-thread activation warning was fixed
  by using asynchronous activation/deactivation with shared window leases.

Evidence is retained locally in `.build/verification/`, `.build/Logs/Test/`,
`.build-signed/UpgradeFinal.xcresult`, and temporary build/test logs. These are
ignored by Git. Reproduce with `bash docs/ios-client/test-mock.sh SIMULATOR_ID`.
