# Phone hosting spike

Question: can an Android or iOS phone share its own screen to the OrchardPane
desktop app (and to other viewers), instead of only watching?

## Android: proven with a prototype

`android-client` now contains a prototype host:

- `HostActivity` asks for the system screen-capture consent (MediaProjection)
  and starts `ScreenHostService`.
- `ScreenHostService` is a foreground service of type `mediaProjection`. It
  captures a VirtualDisplay into a `MediaCodec` H.264 encoder (surface input,
  1280 px on the long side, 30 fps, 8 Mbit/s) and listens on TCP 5901.
- It speaks the existing OPV1 handshake and video packets, so the **desktop
  app's stream tile connected to it unchanged** and showed the phone's screen.

Verified on a real phone (Honor, Android 13) over Wi-Fi: connect screen on the
desktop, handshake, live picture, viewer slot freed on disconnect.

What the prototype does not do:

- Input (touch, keys): ignored. Remote control needs an AccessibilityService
  the user enables by hand, and `dispatchGesture` only covers taps and swipes.
- Audio: none. Playback capture needs `AudioPlaybackCaptureConfiguration` and
  apps can opt out of it.
- UDP/OPV2, pairing/TLS, discovery (mDNS), more than one viewer.
- Resilience: the projection ends if the user taps "Stop" in the status bar,
  and Android 14+ shows a recurring consent and a status-bar chip.

Things the spike found:

1. **One VirtualDisplay per projection token.** The encoder must run for the
   life of the service; a viewer attaches to it. A new viewer cannot restart
   capture.
2. **Idle screens produce no frames.** `KEY_REPEAT_PREVIOUS_FRAME_AFTER` did not
   produce output on this device, and a sync-frame request does nothing without
   a new input frame. The service therefore keeps the newest keyframe and every
   frame after it and replays them to a new viewer.
3. **SPS/PPS arrive as a separate config buffer.** They must be prepended to
   each keyframe, as the desktop decoder needs them in-band.
4. The consent dialog is the OS's and cannot be skipped. It can be tapped
   through `adb` in tests, which is how this was driven.

Work to turn it into a product: reuse the Rust OPV2 sender over JNI for UDP
FEC/NACK, add pairing/TLS and mDNS advertising, the consent/view-only controls
the desktop hosts have, optional Opus audio capture, and an accessibility
service for input. Estimate: a few weeks, most of it transport reuse and input.

## iOS: not prototyped; assessment only

Nothing below was run. It is from the platform's documented behaviour and
should be confirmed on a device before anyone commits to it.

- Capturing the whole screen needs a **ReplayKit Broadcast Upload Extension**.
  `RPScreenRecorder.startCapture` inside the app only captures the app's own
  content.
- The extension runs in a separate process with a small memory limit (about
  50 MB), is started by the user from the system broadcast picker (no
  programmatic start), and is stopped by the system if it misbehaves.
- It receives `CMSampleBuffer`s. H.264/HEVC encoding with VideoToolbox is
  possible inside the extension, so no raw frames need to leave it.
- Serving viewers means a listening socket inside the extension (or relaying
  through the main app via an App Group, which backgrounding makes unreliable).
  Local-network permission and a Bonjour entry are required for LAN viewers.
- There is no input injection on iOS for third-party apps, so an iOS host would
  be view-only for the foreseeable future.

Risk: the memory ceiling and the lifecycle rules, not the encoding. A first
spike should confirm that a Broadcast Upload Extension can hold a VideoToolbox
session and a TCP listener under 50 MB on a current device.

## Recommendation

1. Build the Android host properly. The prototype shows the shape works and the
   desktop app needs no change.
2. Spike iOS separately on a real device, with the memory ceiling as the single
   question to answer.
3. Keep both view-only at first. Remote control on phones is a separate, harder
   project (Android accessibility only; none on iOS).
