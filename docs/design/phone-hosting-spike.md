# Phone hosting spike

Question: can an Android or iOS phone share its own screen to the Oyna
desktop app (and to other viewers), instead of only watching?

## Android: working host, partly verified

`android-client` contains a screen host that the desktop app watches with no
changes to the desktop side:

- `HostActivity` asks for the system screen-capture consent and shows the
  settings and the pairing code. `ScreenHostService` is a foreground service of
  type `mediaProjection`: VirtualDisplay -> `MediaCodec` H.264 (1280 px long
  side, 30 fps) -> the viewer.
- **Transport.** OYN2 UDP through the shared Rust sender (`Opv2Sender`, JNI
  bridge in `crates/oyna-transport/src/android_sender_jni.rs`): FEC, pacing,
  NACK repair and adaptive bitrate. OYN1 TCP is the fallback.
- **Pairing.** Pinned TLS 1.3 with a certificate in the Android Keystore plus the
  `OPA1` token, the same 64-byte pairing code as the desktop hosts. The token
  also keys the UDP datagrams (`tls+udp`).
- **Discovery.** Advertised as `_oyna._tcp` through `NsdManager`; the
  desktop app lists it as `STREAM - PAIRED`.
- **Consent.** A heads-up notification with Allow control / Watch only / Refuse;
  no answer in 25 s refuses. A viewer from the same address reconnecting during a
  sharing session is not asked again and replaces its stale session.
- **Input.** `RemoteInputService` (accessibility) turns pointer events into
  taps, long presses, swipes and scrolls, and a few keys into Back/Home/Recents.
  The user must enable it in Settings; watch-only blocks it.
- **Audio.** `PlaybackAudioCapture` records playback audio (needs RECORD_AUDIO)
  and encodes 48 kHz stereo Opus; sent over UDP when the viewer asks for Opus.

Verified on a real phone (Honor, Android 13) from the desktop app: discovery,
pairing code entry, TLS handshake, consent notification, live picture over
`tls+udp`, adaptive bitrate reacting, and a same-address reconnect.

Verified later on the same phone, from the desktop tile (2026-10-26), once the
owner had enabled the accessibility service and microphone: a swipe scrolled the
host screen, a tap toggled a checkbox, Escape and Home each left the host app
for the launcher (Back and Home land on the same screen, so they were not told
apart), and Opus audio negotiated over UDP and delivered 388 packets in 10 s
with no loss. Audio *content* was not checked (nothing was playing).

Findings: reinstalling or force-stopping the app switches its accessibility
service off, so it has to be re-enabled after every deploy. "Watch only" used to
apply only to later viewers; the host now applies a change to the connected
viewer at once (verified: ticking it blocked a remote swipe, unticking it let
the next swipe scroll).

Not built: clipboard, several viewers at once, HEVC/AV1, following screen
rotation (capture size is fixed when sharing starts), and a UI to revoke a
remembered approval short of stopping sharing.

Things found while building it:

1. **One VirtualDisplay per projection token.** Capture runs for the life of the
   service and a viewer attaches to the running encoder.
2. **Idle screens produce no frames.** The service keeps the newest keyframe and
   the frames after it and replays them to a new viewer.
3. **SPS/PPS arrive as a separate config buffer** and are prepended to keyframes.
4. **Keystore ECDSA keys need the NONE digest** as well as SHA-256, or TLS signing
   fails with "Operation not supported".
5. **Notification actions merge** when their Intents differ only by extras. Each
   answer needs its own data URI and request code, and the receiver's filter must
   name that scheme.
6. **mDNS from Android can take a couple of seconds to answer**; the desktop scan
   waits 3.5 s.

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

### iOS spike result (iPhone 15 Pro Max, iOS 27, 2026-10-26)

`ios-client/BroadcastSpike` is an app plus a Broadcast Upload Extension
that encodes the screen with VideoToolbox H.264 (native 886x1918, 8 Mbps) and
serves it from an `NWListener` on TCP 5905, advertised over Bonjour, with a
stats line on 5906. Started from the system picker, it ran on a real device:

- **Memory:** `phys_footprint` stayed at about 4.7 MB, peak 7.3 MB, with the
  encoder, the listener and one connected viewer. The 50 MB ceiling is not a
  problem at this resolution.
- **LAN serving:** the extension's listener and Bonjour entry were reachable
  from the Mac after Local Network was allowed for the app.
- **Not checked:** that the received stream decodes, behaviour over many
  minutes, motion-heavy content (the screen was mostly static; frames only
  arrive when it changes), HEVC, and the OYN1/OYN2 protocol itself.
- Gotchas: the system picker's own button is nearly invisible in dark mode, so
  the app needs its own visible button; the extension needs `CFBundleVersion`
  or installation fails.

### iOS as built (2026-12-23)

iOS 27 brings ScreenCaptureKit to the iPhone and marks the broadcast extension
"No longer supported". Oyna needs iOS 27 anyway, so sharing runs inside the app:
Apple's picker, an `SCStream`, the `screen-capture` background mode, one
VideoToolbox encoder per viewer (`ios-client/Sources/Share`), and the same host
engine as the Mac (`crates/phone-host-ffi`). View only, no sound, three viewers
at most. The Simulator has no ScreenCaptureKit, so this part is tried on a phone.
If iOS turns out to suspend the app while it captures, the extension above is
the way back.

Tried on an iPhone 15 Pro Max on 2026-12-24: sharing kept running behind
Calculator for about three minutes, the longest run so far. When the phone turns,
iOS keeps sending upright 1290x2796 pictures with the screen lying sideways in
them. The direction (`SCStreamFrameInfo.videoOrientation`) is an attachment on
the sample buffer itself, read with `CMGetAttachment`; it is not in the
attachments array where the other frame information is. `PictureTurner` turns
the picture from it.

## Recommendation

1. Finish the Android host: verify touch input and audio on a device, then add
   clipboard, rotation handling and a proper UI.
2. Spike iOS separately on a real device, with the memory ceiling as the single
   question to answer.
3. Keep both view-only at first. Remote control on phones is a separate, harder
   project (Android accessibility only; none on iOS).
