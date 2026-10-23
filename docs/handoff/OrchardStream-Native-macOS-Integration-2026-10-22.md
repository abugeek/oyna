# OrchardStream: native macOS video surface and keyboard verification

*Implementation record, 22 October 2026*

This revision closes two of the gaps in the v8 handoff:

1. The macOS Tauri client presents HEVC through a native
   `AVSampleBufferDisplayLayer` inside the Tauri window instead of WebCodecs.
2. Keyboard injection is verified end to end against a focused Windows window,
   and a real modifier bug was found and fixed.

The WebCodecs/Canvas path remains the fallback.

## Native video

### Architecture
```
Windows NVENC host
  -> OPV1/TCP HEVC access units
  -> src-tauri/src/stream_client.rs
  -> native_video.rs (Rust, C ABI)
  -> src-tauri/native-video/OrchardNativeVideo.mm
  -> AVSampleBufferDisplayLayer
```

- `src-tauri/native-video/OrchardNativeVideo.mm` is an Objective-C++ layer with
  a narrow C ABI. It is compiled by `src-tauri/build.rs` with `cc` and links
  AppKit, AVFoundation, CoreMedia, CoreVideo, VideoToolbox, QuartzCore, and
  libc++.
- The layer is an `NSView` added above the WKWebView. `-hitTest:` returns `nil`,
  so all pointer, wheel, and keyboard events continue to reach the React UI.
  Runtime verification: `hit test at 800,406 -> WryWebView`.
- The Rust client routes complete HEVC access units to the native layer when it
  is active; otherwise frames go to the webview channel unchanged.
- React controls and input are unchanged. A `Native video` checkbox (macOS
  only, default on) and a native stats row are added to the stream panel.
- Native enables request a fresh IDR. Reconnects reset the format description.
- H.264 is supported by the same layer via
  `CMVideoFormatDescriptionCreateFromH264ParameterSets`; codec id 1 is H.264
  and 2 is HEVC. Both OPV1/TCP and OPV2/UDP feed the same native path.
- If native creation fails, the UI keeps/reconfigures the WebCodecs path and
  shows a notice. A mid-session stall or repeated failures trigger an automatic
  reconnect through WebCodecs (verified below).

### Verification (Mac mini M4, macOS 27.0.1, Windows RTX 5070 host)

Connected over TCP at 2560x1440, 120 fps, HEVC, 80 Mbps:

```text
native video view attached at 101,38 1398x758
HEVC format description ready (2560 x 1440)
frames=1212 keyframes=6 status=1 ready=1 failures=0
probe frame=1230 pts=10293512 mean=48.6 min=22 max=231 delta=0.01
```

`status=1` is `AVQueuedSampleBufferRenderingStatusRendering`. The probe is an
opt-in second VideoToolbox decode that samples the decoded luma plane, so this
proves real pixels, not only that enqueue calls returned.

Input verification on the same session:

```text
hit test at 800,406 -> WryWebView
input: key peer=192.168.1.3 down=true  keysym=0x0061   # AppKit key -> React
input: mouse peer=192.168.1.3 x=1280 y=720 buttons=1 action=1  # React pointer -> host
input: mouse peer=192.168.1.3 x=1280 y=720 buttons=0 action=2
```

The AppKit mouse click itself could not be delivered while the app was not the
active/key window under SSH launch (`active=0 key=0 main=0`); the hit test above
proves the overlay does not block the webview. The DOM pointer probe exercises
the remaining React -> Tauri -> host path.

### H.264 and UDP

The same native path was exercised with the host's H.264 encoder:

```text
connected 2560x1440@120 codec=h264 transport=tcp
H.264 format description ready (2560 x 1440)
frames=1934 keyframes=9 status=1 ready=1 failures=0
probe frame=1350 pts=11284258 mean=16.0 min=16 max=16 delta=0.00
```

The UDP/OPV2 path was verified with the same layer:

```text
connect request ... transport=Some("udp")
connected 2560x1440@120 codec=hevc transport=udp
native frames and luma probes continue with status=1 and failures=0
```

### Automatic fallback

`touch /tmp/orchard-native-force-fail` stops the native layer after 240 frames
and increments its failure counter. The client detects the stall and reconnects
without native presentation. Verified sequence:

```text
simulated native failure at frame 240
[ui] native-fallback
connect request address=192.168.1.5:5901 codec=Some(2) transport=Some("tcp")
connected 2560x1440@120 codec=hevc transport=tcp
[ui] webcodecs-first-frame
```

The native log shows no second enable request, proving the new session really is
on WebCodecs. A stale-closure bug in the first reconnect attempt was found here
and fixed: the fallback now calls the newest `connect` callback through a ref.

### Decoded-frame visual proof

The probe optionally writes a 1280x720 24-bit BMP of the decoded luma plane to
`/tmp/orchard-native-probe.bmp`. It was fetched and inspected: the Windows
desktop, file manager, terminal, and code editor text are all legible. This is a
decoded frame from the client pipeline, not a host screenshot.

### Test hooks

These are gated and off in normal launches:

- `touch /tmp/orchard-auto-stream` opens the stream panel at startup.
- `echo 192.168.1.5 > /tmp/orchard-stream-host` seeds the host.
- `echo udp > /tmp/orchard-stream-transport` and
  `echo h264 > /tmp/orchard-stream-codec` select the transport and codec before
  the automatic connect. `ORCHARD_STREAM_*` environment variables work too.
- `touch /tmp/orchard-native-probe` enables the decoded-luma probe and the BMP
  dump. It doubles VideoToolbox decode work and is only for verification.
- `touch /tmp/orchard-native-force-fail` injects a controlled native stall to
  exercise the fallback path.
- `/tmp/orchard-app.log` and `/tmp/orchard-native.log` are written because a
  LaunchServices-launched app has no attached stderr.

## Windows native presenter

The Windows viewer now has a native presentation path:

- `src-tauri/native-video-windows/OrchardNativeVideoWindows.cpp` creates an
  owned popup overlay with a DXGI flip-model swapchain, activates the Media
  Foundation HEVC/H.264 decoder MFT with a DXGI device manager, converts NV12
  through `ID3D11VideoProcessor`, and presents BGRA.
- The overlay is excluded from capture with `WDA_EXCLUDEFROMCAPTURE`, so the
  host never records the video back into itself.
- Verified at 2560x1440@120: decoded and presented counters advance at ~120 fps,
  and a backbuffer dump (`%TEMP%\orchard-native-windows-frame.bmp`) shows the
  real Windows desktop with legible text.
- Mouse input is bridged as `native-pointer` events, converted to framebuffer
  pixels using the actual client size and 16:9 letterboxing, and sent through
  `send_orchard_pointer`. A center click maps to `1280,721` on a 2560x1440
  stream, exactly once.
- Keyboard is captured by the overlay (`WM_KEYDOWN`/`WM_KEYUP`), translated to
  X11 keysyms, emitted as `native-key`, and sent through the new
  `send_orchard_keysym` command. Host logs show injected key down/up.
- Overlay position follows Tauri window moves via `WindowEvent::Moved`.
- When DXGI only wakes at 60 Hz, the host encodes one duplicate frame with the
  next frame's PTS so the stream still runs at the negotiated 120 fps.
- A successfully decoded IDR clears the keyframe request. Without that, one
  decoder failure made the client drop every delta and decode only periodic
  keyframes (observed as ~1 decoded fps); the fix restores full-rate decoding.
- Presentation uses `Present(1, DXGI_PRESENT_DO_NOT_WAIT)`. Occluded or
  still-drawing presents are counted as skipped instead of blocking the decode
  thread. Verified with the viewer visible, minimized, and fully covered by a
  topmost fullscreen window: decoded/presented stayed near 120 fps, the skipped
  counter advanced, and there were zero `Present failed` entries. The skipped
  count is included in the native stats log.
- Lock/unlock was exercised with the host and native viewer running (Win+L,
  then unlock). Capture stayed connected: capture_fps fell to ~2 fps while the
  lock screen was static, encode_fps stayed ~120, and the native viewer
  continued at ~120 decoded/presented with no reconnect. The DXGI AccessLost
  retry path is present as a fallback but was not triggered by this run.
- The <=60 fps WGC path now runs under a supervisor: `on_closed` or a capture
  start failure retries a fresh WGC session, and all capture attempts share one
  PTS epoch so timestamps do not jump backwards. A 30 fps WGC session held
  through Win+L/unlock, a 1280x720 -> 2560x1440 mode switch, and monitor
  power-off without closing; disconnect/reconnect stopped and restarted WGC
  cleanly. The `on_closed` restart branch itself was not triggered because WGC
  retained the monitor through every reversible test.
- Native video is now the default on Windows.
- Native relative mouse is implemented: the overlay captures the cursor, hides
  and recenters it, and sends action-4 packets with signed pixel deltas,
  buttons, and wheel. Esc (or focus/capture loss) releases the pointer, shows
  the cursor, emits `native-relative-released`, and unchecks the UI. Host logs
  verified deltas (`25,-9`, `-30,1`), button down/up, wheel `-120`, and a single
  Esc down/up on release.
- Input synthesized by our own host is tagged with a `SendInput` extra-info
  magic (`0x4F524348`, "ORCH") and ignored by the overlay. This prevents
  same-machine (loopback) injection from feeding back into the viewer; remote
  clients are unaffected because the host's injected events happen on another
  machine.

## Keyboard injection: verified, with a modifier fix

New ignored integration test:

```text
cargo test -p orchardpane-windows-host --test keyboard_injection -- --ignored --nocapture
```

It starts the real host binary, connects as an OPV1 client, and verifies two
independent Windows paths: a `WH_KEYBOARD_LL` hook with the `LLKHF_INJECTED`
flag, and a focused probe window that records `WM_KEYDOWN` / `WM_CHAR`.

Observed before the fix: Shift+A produced `a`. The host injected
`VK_LSHIFT` (0xA0), which the low-level hook sees but Windows does not use for
`ToUnicode` translation. The fix injects shift/control/alt/command as the
generic modifier VK with the physical scan code (`VK_SHIFT` + 0x2A and so on).
Verified sequence:

```text
chars:       ['a', 'A', '\r', 'é']
keydowns:    [65, 16, 65, 13, 37, 112, 231]
```

This covers a letter, Shift+A uppercase, Return, Left arrow, F1, and the
Unicode fallback (é). The test also proves delivery to an application, not just
that `SendInput` was called.

## Windows host fixes found during this work

- **Intermittent black frames.** The BGRA duplication path copied the frame
  texture and released the duplication frame before NVENC consumed the copy.
  The frame now stays alive until after `encode_picture` returns, and the copy
  is flushed. This eliminated the black-stream state observed after a display
  wake.
- **Static desktop repeat.** When duplication times out, the host re-encodes the
  last owned texture, so a static desktop still streams at the target cadence.
  120.0 encode fps measured with no desktop changes.
- **DXGI diagnostics.** The host logs acquisition/timeout counts at debug level
  and no longer hides a permanently starved capture loop.
- **Input diagnostics.** `ORCHARD_LOG_INPUT=1` logs clicks, keys, and a sampled
  subset of mouse moves for end-to-end tests.

## Test utilities

- `scripts/desktop-motion.ps1` moves a topmost window to force desktop updates.
- `scripts/keep-awake.ps1` holds `ES_DISPLAY_REQUIRED`, wakes the monitor, and
  keeps a long test run from entering display power save.
- `scripts/screen-animation.ps1` full-screen animated window for WGC tests.
- `crates/windows-host/tests/keyboard_injection.rs` keyboard delivery probe.

## Known limits

- The native view covers the video stage. In-stage HUD overlays are hidden while
  native video is active; codec, frames, failures, rtt/encode/transfer, and the
  pointer-lock hint are shown in the toolbar rows instead. Moving the native view
  below a transparent WKWebView would restore the in-stage HUD.
- The Windows presenter supports absolute mouse, keyboard, native relative
  mouse, wheel, and window-move tracking. The UI checkbox drives the native
  relative mode on Windows; on macOS it still uses browser pointer lock.
- Local loopback clients skip relative injection in the host, and the native
  overlay ignores tagged injected input, so same-machine tests do not create a
  cursor/keyboard feedback loop.
- Native mode supports HEVC and H.264. H.264 with the Windows NVENC host was
  verified on TCP; UDP was verified with HEVC.
- A mid-session native stall now falls back to WebCodecs automatically. The
  fallback is verified with a controlled stall, not with a real decoder fault.
- The decoder probe writes a grayscale luma BMP. A color frame dump would need a
  BGRA conversion of the decoded bi-planar image.
- Remote relative injection was verified from the Mac (192.168.1.3) to the
  Windows host: action-4 deltas `(40,25)` and `(-15,-10)` were logged and the
  host cursor moved exactly `+25,+15`. See
  `OrchardStream-Remote-Input-and-Latency-2026-10-22.md` and
  `scripts/remote-relative-probe.py`.
- Capture-to-present latency on the loopback native path measured a 14.4 ms
  median (min 12.3, max 15.5) at 2560x1440@120 HEVC: ~5.7 ms capture age,
  ~5.4 ms encode, ~0.3 ms transport, ~8.6 ms receive→present. True
  glass-to-glass still requires an external camera; the flash pattern and
  procedure are in `scripts/latency-flash.ps1` and the note above.
- Android now has a working presenter in `android-client/`: Kotlin 2.4.21 with
  coroutines/Flow and AndroidX, OPV1/TCP H.264/HEVC auto-selection,
  `MediaCodec` + `TextureView`, absolute touch, relative game mode (action 4),
  two-finger wheel scrolling, hardware keysyms, and an IME-backed soft keyboard.
  Verified with synthetic 1280x720@30 H.264 and HEVC streams (color-bar render,
  touch/key packets, REL deltas, HEVC CSD) and against the real Windows host at
  1440x1080@61 (live game screen rendered, 450+ frames, touch moved the host
  cursor). Android limits: TCP only, no audio or clipboard.
- iOS is still unimplemented. Xcode 27.1 and an iPhone 15 Pro Max are available
  on the Mac, but the device is currently unavailable and no iOS app exists.
- The Windows desktop must be awake for any capture path. The host's repeat
  logic keeps the stream at the target cadence but cannot invent changed pixels.

