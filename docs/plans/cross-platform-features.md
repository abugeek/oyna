# Cross-platform feature implementation plan

Reviewed against `ios/session-screen` at `edff34b6`. This is a proposal based on source inspection and platform documentation. No hardware results or delivery estimates are implied. Numbers refer to the December 24 research note. iPhone and iPad share a client but need separate layout and lifecycle tests.

**First experiment** — stream Mac audio to a locked iPhone without opening a display session. This tests the core promise and the riskiest listener lifecycle at once. **First independent release candidate** — local text selection on Apple viewers. It needs no peer upgrade. Build Windows Drop alongside these before camera requests.

## First implementation and device checks

This section records the current code. The proposal below describes further work.

- **Listen here** — Update both peers. From My Devices open the source device’s menu and choose Listen here. Use Stop listening to disconnect. The [wire format](../../macos-host/PROTOCOL.md#listen-here-type-51) uses the existing device TLS port. The source must grant view and control. The stream carries audio only. There is no separate audio permission yet.
- **Sources** — macOS and Windows use desktop audio capture. Android requires active screen sharing with playback capture enabled and content that permits capture. iPhone and iPad can receive audio only.
- **Copy text from picture** — Open the viewer’s session menu and choose the text action. Select and copy from the transcript. Recognition runs locally on one frame and works with older hosts. Apple uses Vision. Android bundles the Latin ML Kit model. Windows expects `%ProgramFiles%\Tesseract-OCR\tesseract.exe` with at least one of `eng`, `rus`, `spa`, `uzb` or `uzb_cyrl` in its tessdata folder.

### Before release

1. Build and test Windows on x64, including the native presenter and ABI 26 library. Exercise both presentation modes with and without Tesseract.
2. Play speech on a Mac and listen from each client. Lock each phone, interrupt playback with a call, change headphones, then stop from system controls. Check that capture ends and no video session opens. Repeat with Windows and an actively sharing Android source.
3. Try a view-only peer, a one-off peer and an older host. Confirm refusal. Revoke trust during playback and verify teardown on both ends.
4. Show a known error code on a remote screen. Copy just the digits, confirm the remote clipboard is unchanged with sync enabled, and repeat after rotation or resize. Check blank frames and cancel during recognition. Measure first use separately from repeat runs.

## Wave B implementation and device checks

**Battery indicators.** Open My Devices on either peer. A card can read the other device when both peers classify each other as personal and the source is advertising Drop. Enable receiving on the source and leave Oyna open on a phone. Screen sharing can stay off. Older peers, guests and one-time connections supply no readings. Battery data stays inside device TLS.

- The badge shows the percentage when available. A lightning bolt means charging and a plug indicates external power. A clock and elapsed minutes mark an older percentage. The apps keep these readings in memory by public key for up to a day. They can disappear earlier when the app or service stops.
- The source samples once a minute. Visible clients refresh on a one- to two-minute interval. The first discharge crossing to 20% or less warns the user. After a warning, reaching 25% arms it again. There are no background notifications.
- Check low power, charging, full and a desktop without a battery. Close a phone and check the clock badge, reopen it, then remove the pairing and verify the reading disappears. Where possible change the wall clock during the test. Elapsed time uses a monotonic clock.

**Windows Drop.** Install the WinUI build and its matching ABI 26 DLL. One Drop listener handles files, screen requests and device actions. The Receiving row controls who can send files. Settings lets the user choose a folder when Drop is idle. The default is Downloads/Oyna.

1. With screen sharing off, send a photo from a paired phone. Personal devices can deliver automatically under the existing access rules. For a Saved peer, test decline and accept when prompted. Check the file bytes and the download zone marker on Windows.
2. On Windows, choose **Send Files** on a device that is ready for Drop, or drag files onto its card. Confirm that the desktop stays closed. Repeat with an older nearby host that has no Drop support and check the session transfer path.
3. Cancel during a large transfer and check that no partial file remains. Repeat with a duplicate filename, insufficient space and a revoked pairing. Test both phone platforms, including a phone whose screen is unavailable.
4. Test the animated preview and **Show my screen here**. Decline once, then accept. Only acceptance should open the viewer. Native Windows testing and real network checks remain outstanding.

## Wave C implementation and device checks

**Quick actions.** Open a nearby personal device’s menu while Drop is running. Select an action, confirm the named target and approve on the receiving device within 45 seconds. A request uses the control permission. A camera request uses file permission. Every request gets a fresh approval. There are no persistent per-action grants or automatic retries.

| Target | Available requests |
| --- | --- |
| Windows | Lock, mute, unmute, volume presets, play, pause, sleep, restart, shutdown |
| macOS | Output controls, Music play and pause, sleep, restart, shutdown. Apple Events may need approval. |
| Android | Lock with accessibility enabled, media volume, play and pause |
| iPhone and iPad | Send quick actions and receive camera requests |

**Camera request.** From macOS or Windows, request a photo from an unlocked Android or Apple mobile device with Oyna open on the devices screen. Approve, capture, review or retake, then send the re-encoded JPEG to the requester via Drop. The capture has a two-minute deadline. Check the Drop receipt separately. Acceptance only covers opening the camera flow. Scanned PDFs, background notifications and automatic transfer correlation remain open.

**Point and draw.** In a viewer’s More menu, turn on drawing. Strokes fade and the viewer can draw locally even when the host declines remote marks. Enable the host switch on macOS, Windows or Android for remote marks from trusted controllers. Android requires its accessibility service. Windows targets display zero on the primary screen. Apple mobile broadcasts have no system-wide overlay. Use Mark up a still for a separate local picture. Apple and Android provide the system share sheet. Windows saves a PNG with a grayscale background. Choose the recipient separately. Live strokes have no capability negotiation or geometry version yet.

### Before release

1. Check rejection, expiration, a second simultaneous request, trust revocation and reconnect. Confirm a disconnected power request is never replayed. Use a disposable desktop session for power tests.
2. Try denied camera access, retake, cancellation, expiration and lost connectivity. Verify the returned JPEG has no GPS metadata and the selected device receives it exactly once.
3. Test dots and long strokes at the edges under zoom, rotation and display changes. Confirm no clicks reach the remote app. Disable marks during a stroke, disconnect, and check the overlay clears. Check screen capture feedback and export a marked still without surrounding windows.

## Wave D implementation and device checks

Under **My Devices**, open **Shared files and windows** for a nearby paired device on both ends. Keep Drop receiving enabled. Each publisher can share with one personal device at a time. Stop sharing removes its files, window and pending alert. Closing the panel stops local capture and clears shared files. A fired alert can still appear on the recipient when they reopen the panel during the original 15-minute period.

### Read-only files

Select individual files or a folder on the source. The other device lists the names and sizes and can download a file with a system save picker. All five platforms can be sources or viewers. The files are snapshots. Editing a file later does not change what the recipient can download. To refresh, stop and reselect. Up to 32 files fit in a share, 8 MiB each and 16 MiB total. A rejected addition leaves earlier selections visible. Use normal Drop for larger transfers.

Folder imports cover the top level only. Desktop and Apple mobile imports exclude symbolic links, hard links and hidden entries. Android uses the system document provider and checks tree membership. No path from the remote device is resolved locally. Both devices must grant file and control access. Persistent folder mounts, recursive browsing, paging, streaming large files and background mobile access are future work.

### A single window

On macOS 14+ choose **Window**, select the application window, then choose **Share one window**. On Windows 10 build 19041+ select a main window from the list and start sharing. On the recipient select **View shared window**. The dedicated read-only preview uses 640 × 360 snapshots at roughly one frame per second. System audio, desktop thumbnails, remote control and source switching are absent. It is designed for checking a window, not motion video. Closing or minimizing the window ends capture. On Windows, resizing also ends capture.

On Android 14+ use **This phone → Share one window**. Choose an app in the system picker. This uses the existing screen stream with audio and control disabled. The OS may also offer the entire screen. Oyna cannot verify the selected scope, so check the system selection before sharing. Apple mobile devices receive a remote window.

### Task alerts

On Windows or macOS, select a window and choose the whole window or one of its horizontal thirds. Select **Alert when area changes** or **Alert when area stops changing**. Leave the source panel open. The host checks local grayscale samples every 1.5 seconds. A change needs three consecutive changed samples. Idle needs activity followed by six quiet samples. Either is a visual hint. An unchanged screen cannot prove a task succeeded.

Keep the recipient panel open for a live in-app alert, or reopen it within the share lifetime to check the latest event. Both devices must allow Notifications. The watch runs without a remote desktop session. There is no background notification service or closed-app push. The recipient can see the same latest event on reopening. Freeform rectangles, alert history and acknowledged delivery remain open.

### Before release

1. Pair two devices. Check link rejection, changes after publication, permission removal, stopping mid-read, duplicate save names, interrupted writes, empty files and a folder over the limits.
2. Cover the chosen window with sensitive content from another app. Verify only the chosen window is visible, no sound or input reaches the viewer, and closing, minimizing, locking and changing the source cannot reveal the desktop.
3. Test a blinking cursor, a progress bar, a stalled task and a completion dialog. Disconnect the viewer before the alert and reopen it before expiry. Verify that watch-only operation exposes no frames. Repeat with Notifications off.

## Delivery order

| Work | First demonstrable result | What it unlocks |
| --- | --- | --- |
| A • #1 and #3 | Locked-phone audio, local text selection from a frozen frame | Isolated audio path and one-frame readback |
| B • #8 and Windows Drop | One authenticated battery reading on a card, one phone photo saved on Windows | Requests outside a screen session and a tested file receiver |
| C • #2, #6, #4 | Lock My PC, request a photo, draw a fading arrow | Device actions, explicit prompts and overlay geometry |
| D • #5, #7, #9 | Fetch one chosen file, share one window, alert on a changed region | Broader integrations after containment and reliability tests |
| Separate review • #10, curtain, microphone | Trusted browser entry, local recovery, virtual audio input | Each ships independently after its own safety checks |

### Shared decisions to make once

- Keep native UI and OS permissions in the apps. Put wire types and fixtures in [protocol](../../crates/protocol/src/), durable access rules in [core features](../../crates/core/src/features.rs) and session actions in the [host permission table](../../crates/host/src/permissions.rs). Update the [tier matrix](../tasks/27-device-tiers-once-saved-my-devices/FEATURE_MATRIX.md). Android's Kotlin host and client also need equivalent handling and fixture tests. Regenerate affected bindings and test the Windows C ABI separately.
- For #1, #2, #5, #6, #8 and #9 propose a versioned device service, initially LAN-only and My Devices only. Use a dedicated advertised endpoint on devices that can receive while screen sharing is off. Reuse [trusted session verification](../../crates/device/src/host.rs), including the trust lookup on resume. Accept only the new service name there. Reject legacy, nearby, one-off, plaintext and unknown versions. Do not route a failed attempt into a screen session. Discovery indicates reachability only.
- First implement a single purpose per connection. Exchange version, supported operations, request ID and bounded payload, then return accepted, denied, unavailable or expired. Give long operations cancellation and explicit completion. Check local switches, lock state and peer rights again before acting. Close on revocation. Never infer rights from a request flag or change tiers. Keep [Drop](../../crates/drop/src/lib.rs) limited to its existing purpose. Avoid a general command interpreter.
- Keep existing view-only and one-off delay ceilings. Controller-only always narrows to pads. Require the corresponding control or file grants for sensitive actions even when no screen is open. Treat locked listening as continuation of a user-started session, never permission to start another. Default new sharing switches off. No status in public beacons, no sensitive payloads in logs.
- For in-session additions use [capability extensions](../../crates/protocol/src/capabilities.rs) and explicit opt-in. The hello flag byte is occupied. Bound counts, bytes, time and concurrent work before allocation. Test old/new pairs in both directions, malformed input, revoked credentials, duplicate requests and unsupported features. Keep native windowing out of shared Rust crates.

## 1. Listen here

**Send first from macOS and Windows. Listen on all five platforms.** The [host session](../../crates/host/src/session/mod.rs) already starts an AudioSource and uses control 21 to select PCM or Opus. It prepares video too, and permanently watch-only peers cannot select audio. [PowerHold](../../crates/host/src/power.rs) also holds the display awake.

1. Extract the audio producer lifetime, bounded writer, codec selection and stop guard. For the prototype use existing framed Opus over authenticated TCP, with a fixed playout budget. Start only after My Devices, control, AudioControl and local consent checks. Keep local speakers unchanged by default. Never open a display lease, encoder, video sink, clipboard, file or input handler. Use a system-only sleep assertion if needed.
2. Feed the existing players directly, without waiting for video timestamps or a first frame. Start with [AudioPlayback](../../ios-client/Sources/Audio/AudioPlayback.swift), then Mac ViewerAudio, WinUI AudioPlayer and Android AudioPlayer. Test loss and long stalls before deciding whether to add the existing UDP transport.
3. In [ClientRootView](../../ios-client/Sources/App/ClientRootView.swift) preserve only active audible playback across backgrounding. Keep ordinary session suspension and Drop shutdown. Add [background audio](https://developer.apple.com/documentation/AVFAudio/AVAudioSession/Category-swift.struct/playback) alongside screen-capture in project.yml, a playback session, Now Playing and remote play/stop controls. Handle calls, unplug, route changes and prolonged pause.
4. Android needs a user-started [media playback foreground service](https://developer.android.com/media/media3/session/background-playback) with a MediaSession and player adapter. The current manifest declares mediaProjection for hosting. For Android sending, separate PlaybackAudioCapture from video in ScreenHostService. Respect [projection consent and app capture policies](https://developer.android.com/media/platform/av-capture). Report unavailable capture honestly.
5. iPhone/iPad sending is experimental. The active [SharedScreen](../../ios-client/Sources/Share/SharedScreen.swift) handles only screen samples, starts from a picture and [phone-host-ffi](../../crates/phone-host-ffi/src/lib.rs) has no audio backend. Test [ScreenCaptureKit audio](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/capturesaudio) on supported hardware before adding a bounded PCM bridge. Check if a visible capture session is required. Never substitute microphone audio or widen the existing view-only host.

**Exit test** — 30 minutes locked, Bluetooth handoff, interruption, Wi-Fi loss and immediate stop from either end. Measure latency, battery and underruns. Assert zero Oyna video packets and zero display captures on desktop senders. Reject attempts to open a stream or inject input over this connection.

## 2. Quick actions

Start with Windows lock from any client. Add a receiver-owned allowlist and separate permissions for media and power. Send explicit lock, set-muted, set-volume, play, pause, sleep, restart and shutdown requests. Prefer desired state over toggles. Require unlock and fresh confirmation naming the target for disruptive actions. Expire and deduplicate IDs, never retry power actions on reconnect. Distinguish accepted from confirmed completion if the host goes offline.

- Windows uses [LockWorkStation](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-lockworkstation) in the interactive session. Reuse the audio output adapter for volume where possible. Prototype system media sessions and graceful OS power requests without forced app termination.
- Mac starts with audio output controls. Test consented Apple Events for sleep/restart and player-specific controls on signed builds. Leave unsupported actions hidden, including lock until a supported route is proven.
- Android can test [GLOBAL_ACTION_LOCK_SCREEN](https://developer.android.com/reference/android/accessibilityservice/AccessibilityService#GLOBAL_ACTION_LOCK_SCREEN) in the enabled RemoteInputService and AudioManager volume. Check service availability and distribution policy. Omit privileged power operations. iPhone/iPad send only.

Expose cards first, tray and widgets later with the same checks. Keep Wake-on-LAN separate. Test duplicate taps, canceled confirmation, locked targets and unsaved documents.

## 3. Copy text from the picture

Freeze one displayed frame locally while decoding continues. Use the Apple decoded image before presentation, Android PixelCopy for a SurfaceView or a TextureView snapshot, and a one-shot staging copy in [win-presenter](../../crates/win-presenter/src/) exposed via oyna-win-ffi. Normalize rotation, content bounds and HDR. Disable remote gestures during selection. Copy only on tap and suppress automatic clipboard forwarding for this copy. Discard the image on exit.

- Apple uses [VisionKit](https://developer.apple.com/documentation/visionkit/imageanalyzer) where supported, with Vision word boxes as fallback. Android can use [ML Kit](https://developers.google.com/ml-kit/vision/text-recognition/v2/languages) for supported scripts.
- [WinUI](../../windows-app/Oyna.WinUI/Oyna.WinUI.csproj) sets WindowsPackageType to None. [Windows.Media.Ocr requires package identity](https://learn.microsoft.com/en-us/uwp/api/windows.media.ocr). Prototype [Tesseract](https://github.com/tesseract-ocr/tesseract/blob/main/doc/tesseract.1.asc) on the existing unpackaged build. Evaluate optional local eng, rus, uzb and uzb_cyrl models for other platforms with coverage gaps.

Benchmark word accuracy, selection alignment, memory and cold start using small UI text, error dialogs, rotated screens, mixed scripts and Uzbek apostrophes. Keep the normal render path free of continuous readbacks.

## 4. Point and draw

Add a negotiated annotation action with its own host permission and local switch. Start with authorized controllers. Allow a helper to draw without taking input only after a separate consent design passes review. Local-only markup remains available for restricted sessions.

Send bounded begin, point batch, end and clear messages with stream ID, geometry generation, stroke ID, normalized coordinates, palette index and expiry. Drop stale generations. Draw locally immediately and map through the same crop and rotation as input. Never synthesize pointer events. Render via click-through Windows and Mac overlays and test Android [accessibility overlays](https://developer.android.com/reference/android/view/WindowManager.LayoutParams#TYPE_ACCESSIBILITY_OVERLAY) only when enabled. Check capture feedback before showing both local and remote marks. iPhone/iPad can draw as viewers. For an iOS source offer an explicitly shared annotated still via Drop.

Test mixed DPI, external displays, resize, lost end messages, stroke floods, immediate Stop and absence of accidental clicks.

## 5. Open files on another device

Start with a read-only in-app browser, desktop sources and all viewers. Require My Devices, explicit per-peer roots and file/control grants. Implement list-roots, paged list and fetch by short-lived opaque IDs scoped to peer and root. Never accept an arbitrary client path. Resolve relative to held directory handles, reject symlinks, junctions and reparse escapes, recheck access at open and stream from that handle. Invalidate cursors on changes.

Reuse [file codecs, limits, receiver and name checks](../../crates/protocol/src/files/) for download, with temporary writes, cancellation, collision handling and explicit local Open. Keep bulk traffic off interactive queues. Test traversal, swapped directories, huge lists, disk-full and revoked grants during transfer.

Add Android [document trees](https://developer.android.com/training/data-storage/shared/documents-files) and Apple [user-selected directories](https://developer.apple.com/documentation/uikit/providing-access-to-directories) through native handles. Revalidate persisted permissions after restart. Show mobile sources offline when suspended. Defer Finder/Files and Explorer providers until the in-app path is reliable.

## 6. Photo into this computer

**Original Windows Drop proposal.** The [Windows host](../../crates/windows-host/src/host.rs) sets drops to None. [MacDrop](../../macos-host/App/Sources/HostApp/MacDrop.swift) runs independently. Mirror that design via a Windows adapter over the existing DropService and sender, following [core-ffi](../../crates/core-ffi/src/drop.rs) start_drop_receiver and start_drop. Include discovery, trust refresh, destination selection, progress, cancel and safe save. Verify both directions with Android and iPhone before adding camera UI.

A desktop sends a short-lived photo or scan request. The unlocked phone shows who asked, lets the user open the camera, preview, retake, strip location metadata and explicitly send. Return one image or scanned PDF through Drop. Bind completion to the expected peer and transfer ID, never a matching filename. If necessary negotiate a correlation field before claiming automatic completion. iOS requires the app open. Android should offer a notification to open the app when its receiver is active. Test refusal, permission denial, expired requests, wrong peer and interrupted saves.

## 7. Open just one app

Start with one locally chosen window, view-only, on Mac and Windows. All clients can receive normal video. Extend the display-oriented [backend](../../crates/host/src/backend.rs) with a scoped window lease. Never expose raw window handles. Exclude desktop thumbnails, other streams, source switching, system-wide sound and automatic full-screen fallback.

- Mac uses a [desktop-independent SCWindow filter](https://developer.apple.com/documentation/screencapturekit/sccontentfilter/init%28desktopindependentwindow%3A%29). Windows needs a [CreateForWindow](https://learn.microsoft.com/en-us/windows/win32/api/windows.graphics.capture.interop/nf-windows-graphics-capture-interop-igraphicscaptureiteminterop-createforwindow) capture path beside [DXGI desktop duplication](../../crates/windows-host/src/capture.rs). Gate on Windows 10 1903 or newer because the app still targets build 17763.
- Android 14 QPR2 introduced [user-selected app sharing](https://developer.android.com/media/grow/media-projection). Test the system picker and resize callbacks. If the selection cannot be verified, describe it as system-selected sharing. Keep accessibility input off. iPhone/iPad remain viewers for this feature.

Fit the stream locally first. Pause on minimize, stop on close, reject reused handles and test unrelated overlapping windows, dialogs and password prompts. Later allow opt-in resize with restoration. Enable control only if focus, hit testing and keyboard routing stay within the chosen app.

## 8. Battery of all devices

Use this as the first small device service request. [Viewer power](../../crates/viewer/src/power.rs) detects mains for preconnection. Add local readings via GetSystemPowerStatus, macOS IOKit power sources, Android BatteryManager and [UIDevice battery monitoring](https://developer.apple.com/documentation/uikit/uidevice/batterylevel). Return optional percentage, state and reading age. Distinguish unknown, no battery, charging and full.

Refresh on card open and meaningful changes during a connection. Cache by trusted identity with local receipt time, show stale age, clear on unpair and avoid polling sleeping phones. Alert once on a fresh low crossing with hysteresis. Test desktops, unknown values, clocks changing, closed iOS, stale reconnects and idle drain against the roadmap budget.

## 9. Tell me when it’s done

Windows and Mac watch, all platforms receive. Begin with an explicit “Alert when this area changes” rule. Let a person select a region and expiration, then keep a visible, cancellable watch on the computer after the viewer leaves. Take sparse local samples of a small crop, compare downscaled luminance and require a sustained change. Ignore cursor motion. Add a separate “stopped changing” rule armed only after activity. Neither proves a job succeeded. Later test local OCR for user-specified phrases.

Stop on lock, lost capture, target change, expiry or revocation. Reuse the Notifications switch with extra watch consent. Store only bounded event IDs, rule IDs and times. Deduplicate acknowledgments and deliver missed events on reconnect. Keep pixels and recognized text local. Test blinking cursors, spinners, dark mode, stalled progress, dialogs and network outages.

Desktop apps can notify while running. Android needs a permitted, user-enabled receiver and notification permission. The [Drop plan](../tasks/29-drop/IMPLEMENTATION_PLAN.md) describes Ready to receive, but the current [manifest](../../android-client/app/src/main/AndroidManifest.xml) lacks that service. Verify vendor power restrictions. iPhone/iPad receive live events while open. A closed-app push option requires a separate provider and privacy decision. [Apple local push](https://developer.apple.com/documentation/NetworkExtension/local-push-connectivity) targets restricted networks without APNs access.

## 10. Watch in a browser

**Prototype implemented.** The [security review](browser-watch-security.md) rejects the HTTP guest proposal. The [desktop helper](../../tools/browser-watch/README.md) provides trusted HTTPS guest delivery, one-use QR invitations, a single six-digit approval attempt and one-way browser video. Loopback mode is for local tests. Desktop shortcuts are opt-in. Android and Apple mobile sources can be shown through an existing desktop viewer window. Direct mobile publishing and release remain gated.

Share the [G-S9 review](phase-3/14-beyond-the-competition.md) with the guest controller proposal. Keep the two offers mutually exclusive. The proposed HTTP controller page is unsafe for confidential viewing because modified page code could read the invitation or forward video. [WebRTC security](https://www.rfc-editor.org/rfc/rfc8827.html) depends on trustworthy application code and signaling.

Prototype one desktop sender and one browser on a controlled LAN with a trusted HTTPS origin and authenticated signaling. Decide whether production can supply a browser-trusted host certificate or needs a hosted page and signaling service. If neither fits the serverless product, defer release. Never ask guests to bypass certificate warnings.

Use a single-use expiring QR invite, explicit host approval, a visible viewer indicator and immediate revocation. Bind the approved invitation to the signaling exchange. Send video only via WebRTC with LAN candidates, no input/data channel, clipboard, files, lasting trust or tier upgrades. Try negotiated H.264 packetization from the encoder, measuring any re-encode cost. See [ICE connectivity](https://developer.mozilla.org/en-US/docs/Web/API/WebRTC_API/Connectivity).

Test Safari, Chrome, Edge and Firefox, then TV browsers. Reject replay, wrong origin, expired invites and a second viewer. Verify Stop closes media immediately. Add Android projection and iOS active sharing only after measuring battery, memory and capture lifecycle.

## Related roadmap work

- **Privacy curtain** — follow [Mac plan 20](phase-1/20-shared-mac-use.md). First verify physical versus injected input arbitration, accessible local Stop, all-display coverage and capture exclusion. Tear down on disconnect, display change, crash and permission loss. Test Windows separately with its actual DXGI path. Keep unavailable where local escape or remote visibility fails. Describe the curtain as visual privacy only.
- **Microphone passthrough** — separate reverse audio from Listen. Require explicit microphone permission, host approval, a persistent recording indicator, mute and immediate teardown. Prototype phone to desktop with an existing user-selected virtual audio device. Verify another application can select it as input and test echo and route changes. Evaluate a macOS virtual audio plug-in and [Windows driver signing](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/driver-signing) before distributing drivers. Do not assume a specific cost.
- **Scope** — Windows Drop is included in #6. Keep remote unlock, automatic folder synchronization and SMS outside this proposal as the research excluded them. Competitor popularity figures were not re-audited.

## Verification when implementing

Use the commands in [AGENTS.md](../../AGENTS.md). For shared changes run Rust format, workspace lint/tests, repo invariants and self-test, log checks, affected FFI consumers and platform builds. Add cross-language golden vectors and fuzz new decoders. Benchmark fragment and latency when transport changes. Run native lifecycle checks on signed devices, including iPad multitasking and Android service termination. Test every supported sender/receiver pairing plus at least one old peer per platform. Localize new strings in all supported locales and check Windows resources and design tokens. Record hardware, OS, build, permissions, measurements and failed cases before advertising support.
