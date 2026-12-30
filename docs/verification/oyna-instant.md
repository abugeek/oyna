# Oyna Instant

## Shared windows

The sender renews the three-second freshness window on each capture. Unchanged pixels keep the same opaque `frameId`. A change, an interruption of three seconds or more, or a new share starts a new revision. Only the authorized viewer sees it. The viewer continues polling the index for withdrawal, files and alerts. It skips the frame request only while it displays that revision. Older peers can omit the field.

The Apple preview test counts 921,600 pixel bytes for twenty polls of an unchanged window, down from 18,432,000 with one 640 × 360 BGRA frame per poll. That saves 95% of the raw frame payload in this scenario. Index messages, TLS overhead, capture work and real network conditions are outside the test.

The Windows CPU sampler reuses its output and reads rows directly from a locked bitmap. A .NET 8 Release comparison on Apple silicon used preallocated BGRA input, four warmup iterations and forty measured iterations. The baseline copied the full surface before sampling, as the old managed capture path did. All 25 output comparisons matched across five input sizes and the preview and four watch modes.

| 3840 × 2160 input | Previous managed bytes per sample | After setup |
| --- | ---: | ---: |
| Window preview | 34,099,248 | 0 |
| Watch | 33,178,672 | 0 |

These figures exclude the GPU surface readback, native buffers, UI updates and encoding. The allocation regression test uses `GC.GetAllocatedBytesForCurrentThread` around the sampler alone.

## Windows device cards

Use the matching ABI 26 DLL. A return value of 1 from `oyna_session_pre_connect` means the worker has accepted the request. The worker waits 100 ms before attempting the handshake. An unclaimed hover is cancelled on pointer exit, window dismissal or another hover. A click during the delay dials immediately. Once the handshake starts, Mac and Windows viewers can claim it for an exact match on the request and device runtime. The foreground waits up to 80 ms before falling back to a normal connection with the same authentication. A ready connection expires after three seconds. A pointer exit after handoff cannot cancel it. Reconnects use the original foreground request.

## Repeatable checks

```sh
cargo test -p oyna-drop
cargo test -p oyna-viewer --test session preconnect
cargo test -p oyna-win-ffi --lib hover_returns
swift test --package-path apple-client-core --filter SharedPreviewTests
dotnet test windows-app/Oyna.WinUI.Tests/Oyna.WinUI.Tests.csproj --filter SharedPixelsTests
```

For a hardware comparison, use the same host, network, codec and display settings for each run. Record click to first presented frame with a cold click and after a 500 ms hover. Report median and p95 separately. Verify that crossing cards quickly, keyboard focus loss and battery power leave no standby session. Check a still window, movement, hiding and reopening it, and revoking view access during transfer. Record application CPU, managed allocations and network bytes separately.

## Click to first frame

Open a nearby paired device from its card. The viewer emits one `oyna_startup` line when the first picture reaches the endpoint below. All times are cumulative microseconds from a single local monotonic clock. The host clock and media presentation timestamps never enter the calculation.

| Platform | Log source | Endpoint |
| --- | --- | --- |
| macOS | App standard output | `metal` uses the drawable's presentation time. The AV1 fallback uses `layer` when it sets layer contents. |
| iOS | Launch with `--diagnostics` and collect Documents/oyna-debug.log | `metal` on hardware. The simulator SDK exposes only submission, recorded as `simulator`. |
| Android | Logcat lines containing `oyna_startup` | `surface` uses MediaCodec's render timestamp. `texture` uses the texture update callback. |
| Windows | `%LOCALAPPDATA%\Oyna\logs\winui.log` | `dxgi` records the first successful Present return using QueryPerformanceCounter. Occlusion and queue skips do not count. |

Use matching ABI 26 Windows binaries. The presenter records timestamps directly, so a delay in the statistics timer does not inflate the result. DXGI submission, layer updates and texture callbacks can precede physical scanout. Keep the endpoints separate.

Run the analyzer on one condition at a time. Save cold clicks and deliberate hovers in separate log files. For each condition, count all attempts independently and compare the sample count with that total. A failed or cancelled connection never emits a successful sample. Use at least 20 successful openings per condition and check tail latency as well as the median.

```sh
python3 scripts/measure-startup.py --selftest
python3 scripts/measure-startup.py cold.log
python3 scripts/measure-startup.py hover.log
```

The analyzer separates platform, origin and endpoint. `card` starts at opening a device, before session UI setup. A pairing or wake flow can start a separate open later. `connect` and `activity` mark launches without the original tap. A retry before the first picture keeps the original start time.

| Output | Interval |
| --- | --- |
| setup | Open action to starting the connection |
| negotiate | Connection start to accepted stream settings |
| video | Accepted settings to first encoded picture delivered to the viewer |
| decode | First encoded picture to first decoded output |
| present | Decoded output to the recorded endpoint |
| total | Original open action to the endpoint |

The earliest milestone in each stage wins. If the first drawable is skipped, the present interval includes the wait for a later successful display. Percentiles are computed per interval. Adding the per-stage percentiles will generally give a different number from the total percentile.

### Checking the 300 ms paired LAN budget

Use one viewer, one paired LAN host, one display endpoint and one connection condition per file. Verify the route and the pairing on the devices. The log has no network address or peer identifier and cannot establish either fact. Record at least 20 attempts. Keep host process launches, immediate clicks, and deliberate hovers separate. Record timeouts and retries even if a later open succeeds.

```sh
python3 scripts/measure-startup.py --origin card --expected-attempts 20 --budget-ms 300 paired-lan.log
```

The check requires all expected presentations and a nearest-rank p95 strictly below 300,000 microseconds. With 20 samples at least 19 must beat the deadline. Incomplete or unordered records, mixing endpoints or platforms, and missing or extra samples fail the check. The count alone cannot detect a duplicate masking a failed attempt. The same flags with `--origin link`, `connect` or `activity` measure their own paths and do not qualify as card results.

To automate an Android card run, install the debug app and test APK and specify the exact visible card name. Use a device whose card is visible without scrolling. The test waits for a single online, paired screen-sharing device, then invokes the normal Compose click and closes the session after presentation. A missing or ambiguous card stops the run. No dialog is approved. Save only the current run's timing lines.

```sh
adb shell am instrument -w \
  -e class 'oyna.abugeek.mobile.LiveStartupTest#pairedCardToFirstPresentation' \
  -e startupCard '"Office PC"' -e startupTrials 20 \
  oyna.abugeek.android.test/androidx.test.runner.AndroidJUnitRunner
```

Android loads the viewer and transport libraries on a worker when a nearby paired device appears or the confirmation for a pinned link opens. Automatic quality checks decoder limits there too. The worker initializes the viewer activity, decoder and audio player classes so ART can verify their code before the tap. This preparation does not allocate a decoder. The viewer creates its remote text editor only when the person opens the keyboard.

A My Devices preview uses its own authenticated host capture and Android decoder. The Devices screen waits 700 ms before requesting it. Leaving the screen cancels pending previews. The 30-second refresh interval starts when a fetch begins. A first eligible card can hold a low-latency Wi-Fi lock for up to 850 ms and hand it to a confirmed launch. The lock itself opens no connection.

For a separate preview check, add `-e startupWaitForPreview true` to the command above. Use a My Devices card with thumbnail permission. A view-only Mac refuses thumbnail requests. The test waits for the preview before tapping. Keep these results separate from immediate taps. The preview never counts as a session frame.

On Android a paired card tap or a confirmed pinned link can start TCP and TLS while the viewer activity opens. The tap still starts the timer. The viewer must claim the single-use launch ticket within 1.5 seconds with the same endpoint, identity and pairing mode. The confirmed dial can prove the token on a verified TLS channel. Only the claiming viewer can exchange identities or send HELLO. Scanned links, one-off access and file selection keep their existing flow. A failed device handshake still requires device TLS.

After a confirmed launch claims its ticket, Android can allocate one unconfigured MediaCodec while negotiation proceeds. On a cold open, the viewer looks up a hardware decoder for the requested H.264 or HEVC size. The host can scale or crop the picture. The decoder worker checks the codec and uses the selected component's capabilities to validate the actual dimensions from the ACK before taking ownership. A previous successful decode at the same endpoint still requires an exact size match and is the only source of a fixed buffer size hint. No headers or surface size are assumed from the cold request.

After resume the decoder observes negotiated settings independently of the UI. If the settings arrive first, it can take the component and wait for the actual surface while Android finishes layout. If the surface arrives first, the decoder can use it immediately after validating the format. A changed format cancels the previous input worker. Stopping the session cancels the observer and any pending handoff or surface wait. Only the first format can take the early component.

The first SurfaceView measurement can use the negotiated aspect ratio while the UI observer is still queued. The dimensions only affect how the view fits its container. The audio writer queries Wi-Fi when opening its first track. MediaCodec render reports use the session's display timing looper if it is ready. Otherwise the decoder starts its own callback thread during configuration.

When a confirmed SurfaceView open adopts an H.264 decoder before layout, the worker can configure and start it against a temporary SurfaceTexture. It waits for the real view and calls [setOutputSurface](https://developer.android.com/reference/android/media/MediaCodec#setOutputSurface(android.view.Surface)) before accepting any picture. A component that rejects setup or the surface switch is released and the worker retries directly on the view. The queued keyframe remains available. Cancellation also releases the private surface and unpublished component. The temporary surface never receives video and cannot end the presentation timer.

The handoff expires after 1.5 seconds. On mismatch, cancellation or expiry the component is released, including one that finishes allocating late. A failed handoff takes the ordinary allocation path. AV1, TextureView and unconfirmed launches skip this early allocation.

On a cold SurfaceView open with no matching headers, Android can start an H.264 or HEVC decoder once the ACK supplies geometry. When starting on the temporary surface or while waiting for video on the real surface it leaves codec-specific data out of the format. The first valid keyframe supplies the parameter sets in a [MediaCodec configuration buffer](https://developer.android.com/reference/android/media/MediaCodec#CSD) before any picture data. If setup or submission fails the viewer can retry with that same keyframe and the headers in the format.

After negotiation Android can configure MediaCodec using the last successfully decoded H.264 or HEVC headers for that endpoint, codec, geometry and frame rate. The process keeps one hint of at most 4 KiB. It checks the current keyframe's parameter sets before queuing any video. Different headers require a fresh decoder. The first picture skips backlog dropping and removes the opening cover without a transition. The timing endpoint is still the MediaCodec surface timestamp or texture update.

The Mac viewer can start a standby connection after 120 ms of hovering over a nearby My Device with a current preview. The Rust viewer declines on battery, expires a ready connection after three seconds and compares both the complete request and the identity runtime on click. Windows hands the standby off before activating the window, so a focus change from the click cannot cancel it. On both platforms include the immediate click case where no standby was available. Keep the pointer off the card for more than three seconds before each such trial.

The desktop viewer writes and flushes activation before calling native renderer setup. Any pending ACK and the activation write share the same 80 ms limit. A failed handoff drops the socket and opens a fresh session with the original authentication. During capture and audio startup, the Rust host handles only a leading activation command early. Other packets retain their wire order. UDP can release the cached keyframe while audio opens. TCP flushes the ACK, sends capabilities before media and flushes the first keyframe even if the screen stays still.

```sh
cargo test -p oyna-host-engine capture_overlaps_audio_but_tcp_video_follows_capabilities
cargo test -p oyna-host-engine preconnect
cargo test -p oyna-viewer --test session preconnect
cargo test -p oyna-viewer --lib standby
```

### Physical paired LAN results

These runs used temporary paired device identities on the LAN, view-only hosts and real screens. The baseline was `afffa7ed` with test instrumentation. Only the Android card trials include the device card action. Connect starts at the native viewer request. The desktop runs exclude UI navigation and any standby lead. Each complete row has 20 presentations. Values are median and nearest-rank p95 in milliseconds.

| Viewer → host | Start and endpoint | Under 300 ms | Median | p95 |
| --- | --- | ---: | ---: | ---: |
| HONOR X8 → Mac, builds running | Card to Surface | 18/20 | 246.0 | 329.1 |
| HONOR X8 → Mac, repeat | Card to Surface | 8/20 | 315.0 | 415.1 |
| HONOR X8 → rebuilt Mac, tests running | Card to Surface | 11/20 | 289.6 | 415.7 |
| iPad Air M3 → Mac | Connect to Metal | 19/20 | 190.9 | 283.7 |
| Windows → Mac, fresh viewer process | Connect to DXGI Present return | 0/20 | 739.9 | 877.2 |
| Mac → Windows, immediate | Connect to Metal | 8/20 | 319.7 | 377.1 |
| Mac → Windows, 500 ms standby | Connect to Metal | 20/20 | 78.9 | 121.7 |

Mobile viewers used H.264 over UDP with the Mac capped at 1280 × 720, 30 fps and audio off. The iPhone 15 Pro Max produced 20 authenticated connections and 20 first keyframes at the host. Its viewer log was lost during testing, so there is no presentation result. The WinUI test launched the native viewer directly using HEVC over UDP. The interval from first encoded video to decoded output took a median 456.2 ms. DXGI Present return does not measure physical scanout.

The Mac viewer used H.264 over TCP with a single viewer slot on Windows. An initial back-to-back run presented 16 frames, all over budget, then hit a busy host on attempt 17. The remaining three opens did not run. The two complete rows use `OYNA_RIG_INTERVAL_MS=600` between sessions. The interval precedes the optional standby and the timed request. Keep the zero default to exercise rapid slot reuse.

#### Wi-Fi and idle checks

The physical Android viewer stayed open through three 3-second Wi-Fi interruptions. Start recovery timing at the return of the Wi-Fi route. Match an IDR received after that event to a MediaCodec render callback by presentation timestamp. A queued picture from the previous connection can render first.

The original run lost the route for 5.51, 4.32 and 3.97 seconds. The first reconnect authenticated but sent zero video frames before the next interruption. The Mac reported a lost capture startup callback. The next two attempts displayed fresh frames 507.3 and 304.1 ms after route return. The Mac now tears down a stream whose startup callback disappears during the initial wait and tries once with a fresh descriptor for the same display. An explicit framework error or a timeout ends the attempt.

With the rebuilt Mac host under build and test load, the Wi-Fi route was absent for 6.93, 6.50 and 4.68 seconds. Fresh video appeared 1,125.3, 1,062.9 and 1,248.6 ms after route return. All three reconnects succeeded. None triggered the retry. The unit test `lost_start_callback_refreshes_once_without_requesting_a_still` exercises the missing callback path. The physical sessions do not establish a latency improvement from that change.

In a separate connected session the Mac showed a still panel, with audio off. After five seconds of settling, a fresh host process transferred 232,924 bytes out and 23,624 bytes in over 60 seconds, or 34.2 kbit/s combined. Process CPU averaged 0.68% of one logical core for the Mac host and 81.5% for the Android debug viewer. Samples used five-second deltas of macOS process time, Android process ticks and host network byte counters. Reject intervals with decreasing byte counters. This measures an open, visible stream. Disconnected standby, other viewers and long-run battery drain remain unverified. The phone was externally powered throughout the sample.

#### Windows decoder startup and Android idle CPU

These comparisons used `88f67e54` as the baseline and temporary paired identities over the LAN. The Windows PC had an RTX 5070. Each attempt launched a new Release WinUI process and used the normal device connection with HEVC over encrypted UDP. The test entry point skipped navigation and started the timer at `OpenDevice`. Each row includes 20 DXGI presentations. The decoder interval runs from encoded video arrival through the first D3D11 output texture. It includes any wait for the UI, device setup and queued input. Each timing column gives median / p95 in ms.

| Source | Viewer | Video to decoded | Connect to Present return | Under 300 ms |
| --- | --- | ---: | ---: | ---: |
| Replayed 1280 × 720 clip | Baseline | 155.1 / 205.8 | 208.4 / 272.5 | 20/20 |
| Same clip | Early creation | 97.2 / 147.5 | 153.4 / 216.9 | 20/20 |
| Live 1114 × 720 Mac desktop | Baseline | 82.0 / 164.6 | 242.2 / 344.8 | 16/20 |
| Same desktop | Early creation | 48.8 / 55.5 | 205.0 / 241.6 | 19/20 |

The viewer starts composition and decoder setup on a worker when the first negotiated format arrives. The UI owns attachment, resizing and fallback to the popup surface. Closing or renegotiating discards any unclaimed presenter. Capture exclusion keeps its window-bound setup. The previous 739.9 ms baseline did not reproduce in this comparison. The slowest updated live attempt took 415.7 ms, including 302.8 ms before the first video arrived.

The HONOR X8 ran an isolated Android debug build with H.264 over encrypted UDP, 30 fps, audio off and no controller. Each still-screen session used a fresh Mac host, five seconds of settling and 12 five-second samples of Android process and main-thread CPU ticks. The table reports fractions of a single logical core and combined host network traffic. The main thread is included in the process total.

| Viewer | Process CPU | Main thread CPU | kbit/s |
| --- | ---: | ---: | ---: |
| Baseline | 79.33% | 44.00% | 4.26 |
| Updated | 20.87% | 1.62% | 7.46 |

The updated run had one extra burst of video. No bandwidth or battery saving is inferred. The Android viewer stops polling absent controllers, starts pointer repeats on stick motion, samples vsync while frames are arriving and uses a 25 ms socket timeout after 150 ms of silence. Incoming packets wake the socket immediately. Startup, active media and pending NACK copies keep the 3 ms timeout. After the still panel closed, decoded frames reached the display again. Four additional authenticated Android opens failed during Mac capture startup before this final sample and provided no usable idle data.

In a separate run on the updated Android build, all 20 paired device card taps reached the first Surface render callback. The median was 249.2 ms and p95 was 366.3 ms. Only 15 of 20 taps finished under 300 ms. This test starts at the tap, while the Windows timings above start at the native connection call.

#### Mac capture recovery and Android card previews

The Rust Mac host reissues a shareable-content query once if ScreenCaptureKit drops the completion block. The two waits share the original ten-second deadline. A capture start callback lost after the still-image deadline now takes the same single restart path as an earlier loss. Explicit errors and timeouts do not request a retry.

On the Mac with Screen Recording access, run `cargo test -p oyna-host-macos --lib dropped_listing_recovers_a_live_screen_sample -- --ignored`. This test discards the initial lookup callback, then requires a fresh ScreenCaptureKit listing and a live screen buffer. A fallback still cannot satisfy the assertion. This check passed. All 20 separate Release host self-tests produced a keyframe at 1114 × 720 and 30 fps. None lost a callback naturally.

On the HONOR X8 a permitted H.264 thumbnail from a synthetic clip reached the decoder but the vendor surface format was incompatible with the RGBA reader. The Android app now prefers a software component for the still, reads flexible YUV planes with their individual strides and converts the cropped image to a bitmap. This leaves the normal viewer's hardware decode path unchanged. The phone displayed the preview and then presented a separate session frame in all three clip trials. Two session frames arrived under 300 ms. The initial view-only check and the incompatible reader both stopped before a tap.

The live test used the paired card on the physical HONOR X8. USB carried instrumentation. An isolated debug app with onboarding already complete used device TLS over Wi-Fi and encrypted UDP video. The same updated Release Rust Mac host streamed the desktop at 1114 × 720, H.264, 30 fps, view-only, with audio and refresh switching off. The timer ran from the card click to the first MediaCodec surface presentation timestamp. Each block started a fresh host and phone process, then opened the card 20 times. The first open counts.

The first four blocks ran in the order update, reference (`88df07cb`), reference, update. A reference run stopped on discovery before tap 18. Its 17 presentations are kept separate and the entire block was repeated. The update met the budget 33/40 times and the reference 30/40. After the TCP experiment below, a final pair of blocks recorded 12/20 and 14/20 respectively. All 120 timed clicks in the six complete comparison blocks presented. The table includes all six blocks. Times are median / nearest-rank p95 in ms.

| Metric | Reference | Deferred previews |
| --- | ---: | ---: |
| Below 300 ms | 44/60 | 45/60 |
| Click to presentation | 254.5 / 445.2 | 249.1 / 520.6 |
| Repeat clicks only (57 per build) | 249.6 / 445.2 | 248.9 / 546.7 |
| Host capture to keyframe | 94.6 / 167.8 | 70.9 / 102.1 |
| TCP | 8.3 / 39.4 | 16.4 / 70.6 |
| Stream ready to first video | 104.0 / 229.4 | 84.3 / 135.3 |
| Click to first decoder output | 209.2 / 336.9 | 199.8 / 330.5 |
| Decoder output to presentation | 44.2 / 141.0 | 44.7 / 158.9 |
| Extra paused host captures | 60 | 0 |

The update avoided overlapping preview capture and reduced first video delivery time in these blocks. End-to-end p95 got worse. Mac and Wi-Fi load varied. Neither build reached the target. All six first opens exceeded 300 ms. Of the 15 late updated taps, ten had decoded a picture before the deadline. The longest took 867.4 ms, including 514.4 ms after decoder output. Another spent 335 ms connecting TCP. During a separate heavy build, the same scheduling change before the thumbnail decoder fix reached 7/20 under budget with a 341.5 ms median and 521.3 ms p95. All 20 presented.

An experiment let the first card claim its pending preview's unused TCP socket and perform fresh device TLS. It reused 39/40 sockets. TCP took 4.4 / 12.2 ms, but TLS took 27.6 / 121.2 ms. Only 22/40 clicks met the budget with 279.1 / 449.2 ms overall. The experiment was discarded.

### Live first-frame checks

For a paired device, start a fresh log, click the device card 20 times, and close each session after the first frame. Keep a separate count of failed opens. On Windows use the WinUI log above with a matching native presenter. For Android use the device log, for example `adb logcat -T 1 -s Oyna:I`. Filter to timing lines before sharing. Run each condition separately.

```sh
python3 scripts/measure-startup.py --origin card --expected-attempts 20 viewer.log
```

The count check exits nonzero for missing or extra samples, including zero presentations. It cannot distinguish a duplicate from a failure if both occur. Check the attempt log as well. A viewer timestamp does not include touch digitization or the time between presentation and light reaching the eye.

The live runners use a real desktop and a fresh session for each opening. Use a dedicated, view-only test host with temporary TLS credentials. Never pass a pin in a launch argument or save device logs in the repository. End the test host, remove the temporary credential and identity, and remove any USB forwarding after the run.

* On Android install the debug app and test APK. Place the temporary host pin in the app's private `cache/oyna-startup.key`. The test consumes the file before launching the viewer. Use `startupClickLink` to press the real Connect button in the link confirmation dialog using Compose. The test supplies the target directly to the dialog and requires a temporary pin. The trace starts in the button callback (`origin=link`). Omit the flag to start at activity creation. For an already paired host omit both pin and click flags.
* On a physical iPhone or iPad use a debug build with a disposable app container and `--diagnostics --host HOST --port PORT --codec h264 --width 1280 --height 720 --fps 30 --startup-trials 20`. For a pinned rig add `--startup-pin` and first copy the temporary pin to the exact app-relative filename `Documents/oyna-startup.key`. A device copy can replace the destination itself. Never target `Documents` or `Documents/` with a file. The app consumes the file, disconnects between trials and logs the Connect action through Metal presentation. If the transfer reports an error, check the app log before retrying. Extract just the latest batch between the startup rig begin and end markers.
* On the Mac use an active display with Metal. The XCTest opens a small panel, uses the native viewer with an isolated identity and prepares the Metal pipeline once. Set `OYNA_RIG_HOST` for a remote host. The default is loopback. The test skips unless explicitly enabled.

```sh
adb shell am instrument -w -e class oyna.abugeek.mobile.LiveStartupTest \
  -e startupHost "$HOST" -e startupPort "$PORT" -e startupTrials 20 \
  -e startupPin true -e startupClickLink true -e startupTcp true \
  oyna.abugeek.android.test/androidx.test.runner.AndroidJUnitRunner

OYNA_FILE_KEYSTORE=1 OYNA_LIVE_VIEWER=1 OYNA_RIG_KEY_FILE="$RIG_KEY_FILE" \
  OYNA_RIG_PORT="$PORT" swift test --package-path macos-host --filter LiveStartupTests
```

For device TLS, replace `OYNA_RIG_KEY_FILE` with `OYNA_RIG_DEVICE_DIR` pointing to a dedicated, previously paired, file-backed test identity. The test works on a disposable copy. Keep production identities out of this rig. On AC power, set `OYNA_RIG_WARMUP_MS=100` or `500` to start preconnect that many milliseconds before the timed open. This interval starts after any UI hover delay. Omit it for immediate connections. The `standby_completed` lines report the result of each speculative call. Keep misses in the distribution and check the host log for extra handshakes. These samples have origin `connect`.

The Rust Mac host warms VideoToolbox and ScreenCaptureKit once after the Screen Recording permission check. It creates and discards an encoder and a stream with no outputs. This launch warmup never starts capture or submits pixels. For admitted, encrypted sessions other than one-off visits, the host can prepare main-display metadata while waiting for the greeting. This requires an existing Screen Recording grant. Only an authorized stream can start capture or request a still. The greeting lookup expires after 250 ms, including on disconnect and audio-only requests. One display negotiation can use that lookup's successful Screen Recording preflight. The host reads the current main display ID and dimensions again. A change, expiry or second use takes the regular permission and display path. ScreenCaptureKit enforces access when starting the stream. Without a usable lookup, the host requests a fresh list during display negotiation or capture startup.

When the host prepares a reconnect encoder after capture stops, it requests one display list. The callback retains only the selected display and Oyna's own application descriptor for window exclusion. It discards the listing, including window titles. The next greeting can take the result once if the main display ID and pixel dimensions match, permission still holds and more than 250 ms remain in the six-second encoder slot. The menu bar host requires its own application descriptor. Every opening creates a fresh filter and stream and waits for a new picture. Resize still requests a fresh list.

The engine sends the ACK and starts native capture without waiting for the display's advertised maximum refresh rate. It probes the selected output on a blocking worker after any requested refresh switch. Capabilities still carry the result and precede TCP video. The viewer can activate a standby while the probe is running.

For an authorized Mac open, the engine worker that normally waits for the capture thread now binds a standby encoder or opens VideoToolbox while that thread starts ScreenCaptureKit. The capture thread retains ownership of the stream. Encoder construction runs outside the frame lock. Installation takes the same lock as live images and the fallback still. If an image arrived first, installation submits the newest complete image from this session as a keyframe, provided sharing is still active. The capture thread waits for both results before reporting success and stops the successful half if the other fails.

The Rust Mac host submits the opening image as a keyframe without mapping its pixels on the CPU. The next complete image establishes the reference for duplicate suppression. This can send one extra image on a static desktop. A resize clears the reference. Once ScreenCaptureKit confirms startup, the host waits until 80 ms from the start request for a live image. If the start callback itself is pending, the host allows up to 160 ms to avoid launching a competing screenshot during a slow display transaction. With no usable image at the relevant deadline it requests one still using the same exclusions. An early failure cancels the fallback. A pending startup must still report success. A live frame disqualifies a late still, and closing or resizing revokes it.

For an initial constant-quality H.264 session up to 1920 × 1080 and 60 fps, the Rust host checks for a missing hardware keyframe 32 ms after successful submission. If it is still missing, one software VideoToolbox session can encode the same retained image. The host allows one such job across viewers. A busy slot or missing software encoder leaves the primary session running. The capture thread never waits for software. The job checks the session, stop and pause flags, and a 750 ms image age limit again under the output lock.

If software wins, it can refresh the same captured picture up to three times, spaced by at least 35 ms. Each inter-frame is capped at 48 KiB. A rejected sample ends the sequence. When the primary encoder returns, it must supply its own SPS, PPS and IDR before any of its delta frames can pass. Four microseconds of timestamp space keep the opening samples distinct on the existing audio timeline. This recovery bypasses a wait for encoded video. It cannot force Apple's hardware callback to run sooner.

The Swift Mac host emits `oyna_host_startup` for a live stream. Its local clock starts after authentication. The total ends at the successful HELLO acknowledgement and includes display lookup, encoder creation, capture setup and other preparation. The capture interval ends when the first fresh complete image or successful capture start permits the acknowledgement. Never subtract timestamps from different devices.

### Mobile negotiation and first video

Use one fresh log per platform, action and transport. Keep both `oyna_negotiation` and `oyna_startup` lines. For an iPhone diagnostic run, extract only the latest batch between the startup rig markers. The file accumulates previous runs. The first command measures negotiation work. The second checks the actual presentation budget. Use `--origin link` for the Android confirmation button or `--origin card` for a paired device card.

```sh
python3 scripts/measure-startup.py --negotiation --expected-attempts 20 viewer.log
python3 scripts/measure-startup.py --origin connect --expected-attempts 20 --budget-ms 300 viewer.log
```

The negotiation timer starts when the viewer opens its connection. Android reports how far into the dial the viewer begins using it (`claim_ms`). Both platforms report when the stream can use authenticated TLS (`auth_ready_ms`). These milestones overlap. The next column measures the time from usable authentication through sending HELLO. Android also reports the time from that send through reading the ACK. A dash means the platform does not emit the milestone. An attempt can finish negotiation and fail to present. Keep missing presentations in the attempt count.

On Android, save the `oyna_dial` lines alongside the negotiation and presentation records. For confirmed card and link launches, compare the two reports.

```sh
python3 scripts/measure-startup.py --stage dial --expected-attempts 20 android.log
python3 scripts/measure-startup.py --stage tcp --expected-attempts 20 android.log
```

The dial reports independent durations on the phone's clock. Dispatch ends when the TCP worker starts. TCP includes address resolution and connect. TLS measures the remaining work after TCP connects, since the core prepares ClientHello concurrently. Proof covers the token exchange. Adoption covers the remaining wait for the viewer and any identity exchange or key setup. The record is emitted after a successful ACK. A missing record can indicate an unsuccessful dial or a different connection path. Keep every attempt in the presentation budget.

* `path=device` uses trusted-device TLS and has no token step.
* `path=upgrade` tries the OPA2 token on a pinned channel. An older host can close the connection at this point. Proof then includes a fresh TCP connection, fresh pin verification and OPA1 authentication. No identity data is sent until the viewer claims the launch and the host has explicitly accepted OPA2.
* `path=pinned` uses OPA1 directly. A standalone Rust host that only accepts OPA1 can select `oyna-opa1` through TLS ALPN. Android checks that selection after certificate verification, then proves the token and waits for the five-byte acceptance. This saves a second TCP and TLS connection on the first open. Upgrade-capable listeners and relays leave the selection unset. Without a selection Android tries OPA2 first unless it has a recent successful fallback for the same host, port and fingerprint. That hint expires after 60 seconds and a hit never renews it. Device TLS and one-off connections do not offer this protocol.

On confirmation Android dispatches TCP before acquiring any missing Wi-Fi lock. The phone remembers a first connection that completed in at most 25 ms for 15 seconds. This hint applies only to the same resolved address and port. A slower first connection clears it.

* For a numeric site-local address with a core identity, Android checks for an unused socket from the last successful race. Without one, a fast connection skips the Wi-Fi service lookup. If the first connection is still pending after 36 ms (24 ms with the hint), the worker checks for a Wi-Fi network without a VPN. On that network it can try the same address once more while keeping the first attempt alive. Only the first successful socket carries TLS. Both attempts share a four-second budget.
* Other site-local and link-local launches keep the serial retry. After 150 ms (75 ms with the hint), the worker closes the pending socket and retries the same address once within the remaining budget. A refusal or TLS error never triggers a TCP retry. Remote destinations get one attempt.
* After the viewer claims the launch, authenticates and accepts the HELLO reply, it may retain one fully connected, unused socket. The local address and Wi-Fi network must still match. The worker never waits for the other connection and schedules cleanup after 300 ms even if the reply stalls. It never opens a connection to replenish the spare.
* The spare expires after four seconds and can be claimed once. The network handle, endpoint, core instance, authentication mode and certificate pin must match. Android polls a duplicate file descriptor with a zero timeout and rejects EOF, errors or unexpected input without reading bytes. Every launch still performs fresh TLS and authentication. The spare holds no pairing token or TLS session.

The Android `oyna_tcp` record splits the dial's TCP time into address lookup and connection work, including any Wi-Fi or spare validation. `backup_delay_ms` falls within connection time. The routes are `direct`, `redial` for a serial retry, `original` or `backup` for the winning attempt in a race, and `reuse` for a claimed socket. `saved=true` records a spare offered after the ACK. The dial reports `redial=true` when the serial retry or the backup wins. The separate OPA1 fallback stays in the proof interval.

A pinned link with a numeric site-local address or a recent matching login can hold a low-latency Wi-Fi lock for up to 1.5 seconds while the confirmation is visible. The numeric check cannot resolve hostnames. Dismissal, replacement or leaving the screen releases an unused lock. DNS, TCP and TLS still start only on confirmation. The launch hands its lock to the stream or releases it on expiry. Android requests expedited handling for the initial TCP socket and any OPA1 replacement until the ACK. Successful decoder probes are cached in memory. The viewer checks the display again for every stream.

Only a fresh ticket matching the endpoint, device runtime and credential can start stream negotiation before resume. The claimed launch can bind its local UDP port while authentication runs. Expiry closes an unclaimed dial, including a replacement socket. A failed login or cancellation closes the local UDP resources. The viewer waits for resume before processing the ACK and delivering media. One-off visits and file picking keep the regular lifecycle. The first stream request always follows authentication.

On iOS the engine starts on the Connect action and can bind the local UDP port during TLS setup. The listener's bounded datagram queue holds packets that beat the TCP ACK. The engine starts reading those packets after the ACK selects UDP and installs a decoder. If the view is still laying out, only the latest decoded frame waits for the layer. Retries use the existing limit and generation check. Only a Metal presentation timestamp completes the trace.

For a separate ordering check, an isolated Rust test host delayed TCP ACK writes by 320 ms. All six iPhone UDP attempts presented. The host logged the first keyframe before releasing the ACK in every case. The median interval from accepted ACK to video was 67.9 ms. The delay itself exceeds the entire budget, so keep this test out of normal timing batches.

#### Android Wi-Fi TCP establishment and reuse

The reference viewer was `72fc5013`. A physical HONOR X8 running Android 13 used 2.4 GHz Wi-Fi for the stream and USB for instrumentation. The debug viewer opened a temporary pinned TLS link from Home. Timing started at Connect and ended at MediaCodec's SurfaceView presentation timestamp. Each tap also had to reveal the disconnect control. The release Rust host on the Mac streamed the live desktop view-only with encrypted H.264 over UDP, 30 fps, a 1280 × 720 limit, audio off and refresh matching off. These measurements cover pinned authentication. A trusted device card uses a different handshake.

Each two-build comparison used four blocks of 18 taps with a fresh host in each block. The first tap in each Android process was cold. The others reopened the viewer from Home in the same process. The table gives median / nearest-rank p95 in milliseconds. Count a missing timestamp as a miss. Host callback and phone presentation intervals use separate clocks.

| Run | Viewer | TCP | Tap to presentation | Below 300 ms |
| --- | --- | ---: | ---: | ---: |
| 1 | Reference | 18.3 / 154.3 | 295.1 / 560.6 | 21/36 |
| 1 | Wi-Fi lookup before TCP | 16.3 / 92.1 | 274.5 / 1031.2 | 22/36 |
| 2 | Reference | 13.8 / 116.0 | 244.0 / 446.4 | 28/36 |
| 2 | Deferred lookup, timed read | 14.6 / 145.7 | 258.6 / 362.5 | 30/36 |
| 3 | Deferred lookup, timed read, one process | 14.4 / 58.2 | 237.5 / 332.2 | 22/25 |
| 4 | Reference | 18.3 / 66.2 | 244.3 / 408.5 | 28/36 |
| 4 | Deferred lookup, nonblocking poll | 12.3 / 98.2 | 226.1 / 360.0 | 29/36 |

Runs 1 and 2 used three Android processes per block and six taps per process. Run 1 put the reference first and last. Run 2 reversed the order. On the three slowest updated taps in run 1, TCP took 13–31 ms. The Mac reported VideoToolbox callbacks after 686–2201 ms. On those taps, the phone presented a later picture after waiting 549–2072 ms from first output. In run 2 the original connection won all nine races. Seven unused sockets were claimed, with TCP times up to 20.6 ms including validation. Run 3 checked longer reconnect sequences separately. All five reuses presented within budget. The final build replaces the timed read with a nonblocking poll.

Run 4 used two Android processes per block and nine taps per process, with the reference first and last. The original won seven races and the backup won one. Six of the eight unused sockets were claimed within the same process. Their median TCP time was 5.5 ms including validation, and all six presented within 265 ms. Treat that subset as descriptive. A launch can reuse only after a previous slow connection.

Run 4 had a lower median TCP time but a higher TCP p95 on the final build. For reconnects, median TCP fell from 19.1 to 11.7 ms. Median presentation fell from 240.3 to 224.8 ms while p95 rose from 345.7 to 360.0 ms. The small samples and variability across reference blocks limit how much of the change can be attributed to the dial.

The final build reached the target on 2/4 cold starts and 27/32 reconnects, compared with 1/4 and 27/32 on the reference. Five of its seven misses had TCP setup of at least 49 ms. The slowest tap took 424.5 ms including 126.2 ms of TCP and 111.2 ms waiting for the pinned proof. The other two misses had fast TCP. One waited 151 ms for presentation and the other waited 147 ms from negotiation to video. Across all four runs, variable host, network and presentation delays left the 300 ms p95 target unmet.

Separate pilot runs recorded 8/18 reference and 3/12 experimental taps below budget. One experimental tap passed the UI check without a presentation timestamp and counted as a miss. The pilots used an earlier log format.

#### Overlapping Android configuration with layout and testing late Mac callbacks

The reference was `9d85061d`. The physical HONOR X8 ran the Android 13 debug viewer on 2.4 GHz Wi-Fi. USB carried instrumentation. The test pressed Connect on a temporary pinned TLS link from Home and waited for the first MediaCodec SurfaceView presentation. It checked that the disconnect control appeared. The release Rust Mac host streamed encrypted H.264 over UDP at 30 fps, view-only, with audio and refresh switching off. A paired device card has a different authentication path.

On replay, both viewers used the reference host and the same two-second 1280 × 720 clip. Each tap ran in a fresh Android process. The order was updated, reference, reference, updated in blocks of ten. Android stopped one instrumentation process before it read the test key or tapped Connect. The remaining four reference trials in that block ran on a restarted replay host. All 40 taps presented the first released picture.

| Cold Android replay, 20 taps per build | Reference median / p95 (ms) | Updated median / p95 (ms) |
| --- | ---: | ---: |
| Tap to negotiated stream | 91.0 / 110.0 | 88.1 / 177.7 |
| Tap to SurfaceView | 130.3 / 151.2 | 129.9 / 154.4 |
| Total MediaCodec setup | 45.3 / 68.8 | 53.5 / 67.0 |
| Later of surface and negotiation to decoder ready | 47.9 / 73.0 | 22.0 / 50.3 |
| Tap to decoder ready | 177.0 / 209.4 | 153.4 / 228.1 |
| Tap to first video | 96.5 / 113.7 | 91.9 / 187.7 |
| Tap to decoded output | 243.8 / 262.4 | 217.6 / 267.8 |
| Output to presentation | 40.2 / 49.0 | 40.3 / 46.4 |
| Tap to presentation | 280.8 / 310.7 | 261.4 / 312.8 |
| Maximum tap to presentation (ms) | 311.9 | 316.6 |
| Below 300 ms | 18/20 | 18/20 |

The updated viewer spent a median 14.4 ms in configure and 29.3 ms in start. Total setup took longer, but overlap saved 23.6 ms at median decoder readiness. Eighteen opens switched surfaces successfully and presented in 281.1 ms or less. On the other two, TCP alone took 108.5 and 129.6 ms. Negotiation finished after layout and both took the direct path. Neither build passed the 300 ms replay p95 check. Grouping by successful switch selects for early negotiation.

An earlier 40-tap replay experiment requested a 1 MiB decoder input buffer for 720p. Median total setup rose from 43.2 to 48.9 ms. The viewer keeps the original 4 MiB request.

The live comparison used the 1114 × 720 desktop. Each block ran five Android processes with three taps each, in the order reference, updated, updated, reference. The first reference block required a host restart after the phone stopped the second test process before the tap. The reference reused 27 standby encoders and the update reused 28. All 60 taps presented. Background compilation and network load varied. Median runnable process counts on the Mac were 9 and 7, respectively. Software recovery never won in these blocks, which used the earlier single-refresh limit. They measure the ordinary hardware path.

| Live desktop | Reference median / p95 (ms) | Updated median / p95 (ms) |
| --- | ---: | ---: |
| Cold Android tap to decoder ready, 10 per build | 198.4 / 247.4 | 155.9 / 196.2 |
| Cold Android tap to presentation | 295.1 / 581.9 | 273.4 / 347.2 |
| Reconnect tap to decoder ready, 20 per build | 143.5 / 222.3 | 115.0 / 150.6 |
| Reconnect tap to presentation | 241.5 / 393.0 | 236.0 / 303.2 |
| Mac capture to first keyframe, all 30 | 78.1 / 186.1 | 69.9 / 135.7 |
| Mac capture timestamp to hardware callback | 8.7 / 55.8 | 8.0 / 31.4 |
| Tap to first video | 166.5 / 330.3 | 161.1 / 236.2 |
| Tap to decoded output | 236.7 / 352.8 | 210.0 / 262.7 |
| Output to presentation | 43.2 / 67.4 | 41.4 / 100.9 |
| Tap to presentation | 279.9 / 424.6 | 260.6 / 331.2 |
| Below 300 ms, cold and reconnect | 6/10 and 14/20 | 8/10 and 18/20 |

On the update, two misses spent 100.9 and 133.9 ms after decoder output. The other two received video at 236.2 and 257.7 ms. Neither build passed the live p95 check. These runs cannot attribute the change in tail latency to decoder setup alone.

For a separate fault test, a temporary copy of the release host delayed entry to the first hardware output callback by 400 ms. Each version opened the live desktop twice from a new Android process, with three reconnects per process. The delay was confined to the test copy. The software encoder received the same live image as the hardware encoder.

| Injected callback delay, eight taps per host, medians (ms) | One refresh after 65 ms | Up to three spaced refreshes |
| --- | ---: | ---: |
| Mac capture timestamp to software IDR | 85.6 | 91.5 |
| Mac capture timestamp to hardware callback | 409.3 | 430.3 |
| Tap to decoded output | 290.3 | 302.1 |
| Output to presentation | 346.2 | 40.7 |
| Tap to presentation | 634.3 | 343.9 |
| First released timestamp matched first presented timestamp | 0/8 | 8/8 |
| Below 300 ms | 0/8 | 1/8 |

With the final spacing, every tap presented the first software picture and six presented in less than the injected delay alone. The original callback still arrived late. The phone's presentation timestamp remains the endpoint. Decoder output or publication of the recovery picture cannot substitute for it. These small runs had different capture and network timing and do not establish the frequency of real stalls.

The final release host then ran without any injected delay. Five fresh Android processes made five live connections each. All 25 taps presented the first released picture. The decoder switched surfaces on 19, the host reused 24 standby encoders and hardware won every opening. The median / p95 hardware callback was 9.1 / 10.9 ms, with a maximum of 32.9 ms.

| Final live run | Taps | Median (ms) | p95 (ms) | Maximum (ms) | Below 300 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| First tap in process | 5 | 279.5 | 378.0 | 378.0 | 3 |
| Reconnect | 20 | 229.6 | 326.6 | 357.0 | 18 |
| All | 25 | 240.7 | 365.2 | 378.0 | 21 |

Three misses included TCP setup of 127.8–147.0 ms and hardware callbacks under 11 ms. On the first connection to the host, capture to keyframe took 134.8 ms and video arrived 292.8 ms after the tap. Both the all-tap and reconnect p95 exceeded 300 ms. The fault test, replay and previous live comparison remain separate from this check.

The native handoff test exercises both encoders on a Mac with a pre-existing media time origin. It checks independent parameter sets, ordered timestamps and a following hardware picture.

```sh
cargo test -p oyna-host-macos --lib encoder::recovery -- --include-ignored --test-threads=1
```

#### Cold Android decoder and SurfaceView on the HONOR X8

The Android 13 phone ran a debug viewer on 2.4 GHz Wi-Fi. USB carried instrumentation commands. Every trial started a fresh Android process, opened a temporary pinned TLS link from the home screen, tapped Connect and waited for the first MediaCodec SurfaceView presentation. The test also checked the disconnect control. The release Mac host sent encrypted H.264 over UDP at 30 fps with view-only access, no audio and no refresh switching. The reference used `a520d4f9` with the same `oyna_codec_ready` measurement added. These are confirmed link timings. Trusted device cards use a separate handshake.

Two separate Perfetto recordings with the Dalvik category captured two complete viewer launches each. Before class preparation, ART verified MainActivity on the main thread for 24.1 and 23.7 ms. With preparation, verification ran off the main thread for MainActivity, VideoDecoder and AudioPlayer. The trace processor dropped four and ten negative timestamps respectively. The comparisons below ran without tracing.

The live desktop was 1114 × 720. Each of four blocks launched a new host and ran 11 fresh Android processes in sequence. The build order was updated, reference, reference, updated. All 44 taps presented. The first taps on the four unused hosts took 883.6, 469.9, 598.5 and 2502.9 ms respectively. The next ten taps in each block form the comparison below. Each build reused a standby host encoder 19 times. The median runnable process counts on the Mac were 90.5, 79, 95 and 89 across the blocks, taking the median of the per-process medians sampled every two seconds. Background work varied considerably.

| Live desktop, 20 cold Android opens per build | Reference median / p95 (ms) | Updated median / p95 (ms) |
| --- | ---: | ---: |
| Tap to viewer onCreate | 57.8 / 63.8 | 38.7 / 42.7 |
| Tap to SurfaceView | 150.3 / 158.3 | 124.9 / 129.0 |
| Accepted settings to decoder dispatch | 7.2 / 38.1 | 0.6 / 2.2 |
| MediaCodec configuration and start | 48.2 / 68.1 | 51.0 / 63.7 |
| Later of surface and settings to decoder ready | 60.6 / 83.3 | 55.0 / 64.3 |
| Tap to decoder ready | 219.4 / 250.3 | 190.1 / 369.0 |
| Mac capture to keyframe | 123.6 / 1711.8 | 220.4 / 1327.8 |
| Tap to first video | 242.1 / 1822.2 | 390.6 / 1638.2 |
| Video to decoded output | 47.1 / 82.4 | 48.0 / 71.5 |
| Output to presentation | 45.4 / 101.1 | 44.8 / 57.5 |
| Tap to presentation | 334.6 / 1953.9 | 479.6 / 1766.1 |
| Maximum tap to presentation (ms) | 8403.8 | 2651.7 |
| Below 300 ms | 0/20 | 5/20 |

The updated surface arrived earlier in both blocks. Median configuration time rose 2.8 ms. The decoder was ready before video arrived on 15 reference and 17 updated opens. Eleven of the 15 updated misses were already late at video arrival. The remaining four crossed the threshold after decode. The slowest reference tap included a 1681.4 ms TCP retry interval, a 3133.0 ms VideoToolbox callback and 3120.2 ms from decode to presentation. The host and phone measure different clocks. Neither build passed the live p95 budget.

The same Mac replayed a two-second synthetic 1280 × 720 clip over Wi-Fi to exercise the phone with earlier video. Every tap received video before decoder setup finished. The four blocks used the same build order with ten taps per block. The phone's system manager force-stopped instrumentation twice before a tap or connection. The first interruption ended a preliminary run after two presentations (295.9 and 312.2 ms). During the repeated comparison the last reference process was relaunched against a fresh replay host. All 40 taps presented the first released picture.

| Replay, 20 cold Android opens per build | Reference median / p95 (ms) | Updated median / p95 (ms) |
| --- | ---: | ---: |
| Tap to SurfaceView | 153.0 / 178.1 | 128.4 / 143.2 |
| MediaCodec configuration and start | 41.2 / 49.1 | 45.5 / 60.1 |
| Tap to first video | 116.9 / 145.7 | 99.5 / 136.7 |
| Tap to decoder ready | 199.0 / 236.5 | 184.8 / 222.2 |
| Tap to decoded output | 262.8 / 300.6 | 242.0 / 276.4 |
| Tap to presentation | 301.2 / 350.3 | 282.1 / 314.6 |
| Maximum tap to presentation (ms) | 368.3 | 345.5 |
| Below 300 ms | 6/20 | 16/20 |

Earlier launch and layout left more time for configuration. The configuration interval itself was longer on the update. Both replay builds missed the p95 budget. The replay has different frame content, geometry, arrival timing and host load from the live desktop.

The updated viewer then repeated the live desktop test with lower Mac runnable counts (block medians of 21.5 and 29.5). A system force-stop before launch interrupted the first block after 18 presentations. The second block added four presentations. The two unused-host taps took 631.0 and 5495.4 ms. Among the other 20 taps, SurfaceView took 124.1 ms at the median and 130.2 ms at p95. Decoder readiness took 185.5 and 251.9 ms. Presentation took 439.0 and 5272.5 ms, with one tap below 300 ms. Thirteen taps were already late at video arrival. On the slowest tap (7598.9 ms), decoder setup finished at 185.6 ms. The Mac measured 0.9 ms to submit the frame and 7280.1 ms from capture to the VideoToolbox callback. The time spent submitting is part of that callback interval.

#### Pinned login and Mac display lookup under load on the HONOR X8

The reference was `d9ff0047`. Each open started at the Connect action on a temporary pinned link. It ended at the physical HONOR X8's first MediaCodec SurfaceView presentation timestamp. The Android 13 debug viewer received encrypted UDP over 2.4 GHz Wi-Fi. USB carried the test commands. The release Mac host streamed its live desktop as H.264 at 1114 × 720 and 30 fps, view-only, with audio and refresh switching off. This covers confirmed links. Trusted device cards have a different authentication path.

Each comparison used four blocks in updated, reference, reference, updated order. Every block launched a fresh host and three fresh Android processes. Each process made one cold open and four reconnects. The test also checked for the disconnect control. Six CPU workers ran on the Mac in every block. Builds and workspace tests stayed outside these intervals. The Mac sampled runnable processes every two seconds. Background load changed between blocks, so compare within each run and treat differences as observations. The p95 uses nearest rank. Durations from the phone and Mac have separate clocks.

The initial change added explicit OPA1 selection and removed the second Screen Recording preflight from the acknowledgement path. The four blocks had median runnable counts of 49, 56, 40 and 26.5 when taking the median of the three process medians. All 60 attempts presented. Cold token proof fell from 50.9 to 20.2 ms at the median. The median tap to stream setup fell from 160.8 to 128.0 ms. Tap to presentation moved from 486.6 to 482.9 ms at the median and from 2728.9 to 1689.0 ms at p95. Only 6/30 reference and 7/30 updated opens beat 300 ms. Every cold open missed. The updated host waited up to 352.4 ms for a fresh display list. Twelve updated encodes exceeded 100 ms.

The second comparison added the six-second display selection. Background activity was lower. The four block medians were 9, 10, 9 and 14.5 runnable processes. All 60 attempts presented. The four fresh Android processes returning to a running host reused the display selection each time. The remaining wait was below 1 µs in all four, compared with 4.5–38.5 ms on the reference. All 30 updated attempts used `path=pinned`. A separate compatibility check on the old host used `path=upgrade` followed by `path=pinned` and presented both pictures.

| Second comparison, ms | Reference | Updated |
| --- | ---: | ---: |
| Cold token proof, median | 40.9 | 14.8 |
| Cold capture to keyframe, median | 103.0 | 63.8 |
| Cold tap to first video, median | 269.8 | 229.2 |
| Cold tap to presentation, median | 352.6 | 350.9 |
| Reconnect HELLO to ACK, median / p95 | 28.0 / 50.3 | 13.0 / 27.2 |
| Reconnect TCP setup, median / p95 | 15.3 / 105.5 | 22.1 / 110.7 |
| Reconnect tap to first video, median / p95 | 167.4 / 286.3 | 149.0 / 239.9 |
| Reconnect tap to presentation, median / p95 | 242.1 / 373.8 | 240.3 / 309.3 |
| All taps to presentation, median / p95 | 252.9 / 377.6 | 248.5 / 382.9 |
| Below 300 ms, cold and reconnect | 0/6 and 17/24 | 0/6 and 21/24 |

The updated viewer received and decoded video within 300 ms on every reconnect. The three late presentations followed TCP opens of 103, 111 and 129 ms. Two of the six cold opens missed the budget before video arrived, one more at decoder output and three more at presentation. Earlier video can arrive while the phone is still preparing the decoder and surface. Cold median time from arrival to decoder output rose from 43.2 to 71.2 ms. Neither build met the click-to-presentation p95 target.

A separate Android experiment shortened the first TCP timeout to 45–95 ms for recent LAN connects of at most 40 ms. Four 16-open blocks on the revised host ran in experimental, fixed, fixed, experimental order during live builds and tests, without added CPU workers. Each block began with a fresh viewer and host. All 64 attempts presented. Excluding the four cold starts, 27/30 experimental and 24/30 fixed reconnects beat 300 ms. The experiment retried three times instead of once. TCP p95 rose from 80.9 to 92.6 ms and click-to-presentation p95 rose from 350.8 to 363.7 ms. The viewer keeps the existing timeout policy.

#### Surface readiness, capture scheduling and first output on the HONOR X8

The reference was `ea66484b`. A physical Android 13 HONOR X8 ran the debug viewer on 2.4 GHz Wi-Fi. A release Rust Mac host sent the live desktop as H.264, 1114 × 720 at 30 fps, view-only with audio and refresh switching off. USB carried instrumentation. Each trial clicked Connect on a temporary pinned TLS link, received encrypted UDP video, waited for the MediaCodec SurfaceView presentation timestamp and checked the disconnect control. The clock starts in the confirmation dialog. These are link results. A paired-card run with device TLS is still needed.

The final comparison included 60 successful presentations in four blocks, updated, reference, reference, updated. Each block started a Mac host and three fresh Android processes. Each process made one cold open and four immediate reconnects. The Mac was building and testing in parallel. The median number of runnable processes sampled every two seconds in individual five-tap runs ranged from 4 to 32 on the reference and 8 to 84 on the update. Load was highest during the last updated block. These timings describe those runs and cannot isolate the effect of the code on overall latency.

| Metric, ms | Reference | Updated |
| --- | ---: | ---: |
| Cold content-ready to session setup complete, median | 42.1 | 29.9 |
| Cold tap to SurfaceView, median | 168.2 | 152.7 |
| Cold first video to output, median | 46.2 | 44.2 |
| Cold tap to presentation, median | 449.7 | 467.0 |
| Reconnect tap to SurfaceView, median | 96.3 | 89.5 |
| Reconnect first video to output, median | 33.0 | 30.0 |
| Reconnect output to presentation, median | 46.9 | 42.1 |
| Reconnect tap to presentation, median / p95 | 277.9 / 573.4 | 365.5 / 1227.9 |
| Capture to keyframe, all, median / p95 | 91.3 / 180.2 | 110.7 / 746.8 |
| First video arrival from tap, all, median / p95 | 207.6 / 449.8 | 297.6 / 1484.2 |
| Tap to presentation, all, median / p95 | 292.8 / 573.4 | 385.8 / 1601.1 |
| Below 300 ms, cold and reconnect | 0/6 and 16/24 | 0/6 and 8/24 |

On the updated build, 14 of 22 misses were already late when video arrived, three more at decoder output and five more at presentation. The longest attempt took 4,920 ms, including 4,314 ms waiting for video after negotiation. The Mac independently measured 4,328 ms from capture startup to first keyframe on that attempt. The phone needed 43 ms for decode and 49 ms for presentation. All 24 updated reconnects presented the first released PTS.

After the Mac app build, the updated build ran first and the reference second. Each started a fresh host and Android process, then made 20 reconnects. The first taps took 1,852 ms on the update and 1,402 ms on the reference. The Mac remained busy with median runnable counts of 80.5 and 114 respectively. The reference overlapped a documentation-test rebuild. This was a second load test. Both hosts used a prepared encoder on all 20 reconnects and both viewers presented the first released PTS every time.

| Reconnect metric, median / p95 in ms | Reference | Updated |
| --- | ---: | ---: |
| Tap to surface | 94.0 / 117.1 | 91.6 / 101.4 |
| Negotiation | 178.4 / 901.6 | 163.7 / 296.6 |
| Capture to keyframe | 129.8 / 260.2 | 104.8 / 168.7 |
| Tap to first video | 357.7 / 1238.1 | 295.8 / 673.2 |
| First video to decoder output | 31.0 / 37.8 | 28.8 / 37.2 |
| Decoder output to display | 45.9 / 240.7 | 46.7 / 105.2 |
| Tap to presentation | 459.5 / 1304.0 | 370.7 / 752.9 |
| Below 300 ms | 2/20 | 4/20 |

Neither comparison met the p95 target. The updated viewer consistently reached the surface sooner at the median. The different loads and small number of cold starts leave the overall effect on latency uncertain.

The Android viewer now starts the output thread at decoder startup even when codec-specific data will arrive in-band. The thread runs at display priority. Only a released picture on the current decoder can publish verified headers for a later connection. The touch overlay and saved layout wait for the controls. Pointer enumeration waits for the menu, link grading for a report, decoder budget storage for a measurement and the incoming file directory for a host that offers sending. Video, permission and file event observers remain active during startup.

In a preliminary Android comparison, the host stayed on the reference build. Across eight cold opens per viewer, median time from first video to decoder output fell from 60.5 to 43.4 ms. Median tap to surface moved from 172.4 to 169.3 ms. Cold tap to presentation moved from 391.7 to 397.7 ms. This comparison included the deferred touch overlay and earlier decoder drain, before the remaining optional work was moved.

An intermediate version used a separate worker for a cold encoder. Its host-only comparison restarted both processes on each attempt, keeping that same intermediate viewer. Across six starts per host, median capture to keyframe was 129.8 ms on the reference and 121.1 ms with the parallel cold start. The maxima were 198.7 and 140.1 ms. Tap to presentation had medians of 348.7 and 391.2 ms, including negotiation medians of 124.9 and 160.5 ms. All 12 missed 300 ms. An earlier [parallel encoder experiment](#parallel-mac-encoder-experiment) showed mixed results across viewers. In a 64-open comparison with the extra worker, the reference and intermediate builds each beat 300 ms on 22/24 reconnects and 0/8 cold attempts. Cold capture to keyframe had medians of 100.6 and 126.8 ms. With no consistent advantage for the extra worker, the final host uses the existing blocking caller. This run did not test Apple viewers.

Three experiments were discarded. Starting ScreenCaptureKit at 60 fps before restoring the requested 30 fps moved median capture to keyframe on 12 reconnects per build from 74.7 to 73.4 ms, with slower first opens. On the phone, Perfetto recorded a 60 Hz active mode at first release in four opens with a window refresh-rate hint and four with an explicit same-resolution mode request. Both matched the four baseline traces. The viewer keeps the existing surface vote.

A separate run with the extra worker during Mac builds and Rust tests reached 11/21 below 300 ms. The first tap took 803 ms. The following 20 reconnects had a median of 297.3 ms. The combined median and p95 were 299.6 and 601.5 ms. Keep these samples and the traced experiments separate from the comparison.

#### VideoToolbox handoff and Android cold decoder allocation

The physical HONOR X8 used the Android 13 debug viewer on 2.4 GHz Wi-Fi. USB carried instrumentation. Each attempt pressed the link confirmation button, waited for the MediaCodec surface timestamp and checked the disconnect control. The temporary pinned TLS link used encrypted UDP media from a release Rust Mac host, live desktop H.264 at 1114 × 720 and 30 fps, view-only, no audio or refresh switching. These results cover confirmed links. The 300 ms paired-card budget needs a separate run with device TLS.

The reference was `671c57f0`. Each block started a Mac host and ran four fresh Android processes. Each process made one cold open and three reconnects. The time starts at Connect in the running home screen. The first open in each block also starts with an unused host. For the other three cold opens, first keyframes were 4.95–5.48 seconds apart across process restarts. The host prepared a new encoder after each successful disconnect. The updated host handed it off on all six returns across process restarts. The reference handed it off on none. Both handed it off on all 24 same-process reconnects.

| Live measurement, ms | Reference | Updated |
| --- | ---: | ---: |
| Remaining decoder allocation wait, 8 cold opens, median | 35.6 | 4.9 |
| Decoder configuration, cold median | 43.8 | 43.6 |
| Surface ready, cold median | 167.0 | 170.8 |
| Click to presentation, cold median | 385.0 | 449.7 |
| VideoToolbox callback, 6 returns after process restart, median | 35.1 | 9.8 |
| Click to presentation, same 6 returns, median | 367.0 | 364.6 |
| Click to presentation, 24 reconnects, median / p95 | 258.8 / 361.3 | 286.1 / 542.6 |
| VideoToolbox callback, all 32, median / p95 | 8.2 / 141.3 | 9.9 / 348.4 |
| Click to presentation, all 32, median / p95 | 274.7 / 866.8 | 292.5 / 657.1 |
| Below 300 ms, cold and reconnect | 0/8 and 19/24 | 0/8 and 17/24 |

All eight updated cold opens took an early hardware component. Allocation overlapped negotiation and layout. The saved wait cannot be subtracted from total latency. Seven of the 15 updated misses were late at first video arrival, three more at decode and five more at presentation. The reference included a 999 ms presentation delay on one cold open. Neither condition met the p95 budget.

In run order the blocks were updated, reference, reference, updated. Median runnable process counts sampled every two seconds on the Mac were 87, 30, 15 and 10. The blocks had 7, 10, 9 and 10 presentations below 300 ms out of 16. All three updated callbacks over 100 ms occurred in the busiest block. VideoToolbox accepted those frames within 1 ms and delivered the callbacks after 272, 348 and 419 ms, including on a prepared encoder. The change in load limits conclusions about overall latency.

A discarded prototype requested completion through the first frame's timestamp on a worker after a 12 ms grace period. With three CPU workers, the maximum callback interval over ten opens was 31 ms with either implementation. With another hardware encoder active, the maximum over six opens was 39 ms on the reference and 41 ms with the prototype. This did not demonstrate a benefit, so live capture continues to use asynchronous delivery.

To isolate the host change, the updated APK made 20 more opens, each in a fresh process. Four five-open blocks ran in reference, updated, updated, reference order. Mac builds and tests overlapped this run. Neither host met 300 ms on any attempt. Across all ten attempts per build, median click to presentation was 435.1 ms on the reference and 418.5 ms on the updated host.

Excluding the first connection to each host left eight returns per build. The reference handed off no prepared encoders. The updated host handed off all eight. Median callback time fell from 25.9 to 9.0 ms, with maxima of 379.9 and 30.5 ms respectively. Median click to presentation fell from 401.7 to 366.9 ms. On the updated host, the first video reached the phone at a median of 284.6 ms. Decode and presentation still took a median of 46.4 and 43.4 ms respectively. Four of the eight attempts had already missed the deadline when video arrived.

To isolate Android allocation, the updated host served four more blocks in updated APK, reference APK, reference APK, updated APK order while the Rust tests ran. Each block had five fresh processes with a cold open and a reconnect in each. All 40 taps presented. In ten cold opens per APK, the updated viewer adopted all ten early components. Median remaining allocation wait dropped from 36.0 to 4.4 ms, but the subsequent wait for a surface grew from 6.0 to 35.7 ms. The surface itself was ready at 173.6 versus 170.4 ms from the tap. The earlier allocation mostly shifted where the worker waited.

Cold click to presentation had a median of 344.4 ms on the reference APK and 352.1 ms on the update. Neither had a cold presentation below 300 ms. On the updated APK, median first video arrival was 223.7 ms, followed by 63.8 ms for decode and 39.4 ms for presentation, measured separately. The reconnects reached the goal 3/10 and 4/10 times respectively. Both APKs saw VideoToolbox callbacks over 300 ms on the same host build. The encoder handoff reduces typical startup work after a short disconnect, but cannot guarantee callback timing.

#### Android cold starts and LAN negotiation on the HONOR X8

The Android 13 debug viewer pressed Connect on a temporary pinned link over 2.4 GHz Wi-Fi. Each press had to reach the MediaCodec surface timestamp and show the disconnect control. USB carried instrumentation only. The comparison used `e3abb4ec` and the updated APK on the same phone. The release Mac host served view-only H.264 at 30 fps over UDP, with audio and refresh switching off. The live desktop was 1114 × 720. No paired-card timing is implied.

Each condition kept one host running. A separate opening with the updated APK measured the first connection after host launch. Eight six-open batches followed. Each batch launched a fresh Android process. Its first click used the upgrade path, followed by five pinned reconnects in that process. Cold timing begins at Connect after the link dialog appears. It excludes loading the home screen. Live order was updated, reference, reference, updated, updated, reference, reference, updated. Replay reversed that order. The four cold observations per build are descriptive. For the 20 reconnects and the 24 combined opens, pairs are median / nearest-rank p95 in milliseconds.

| Live desktop | Reference | Updated |
| --- | ---: | ---: |
| Cold claim, median | 149.9 | 81.2 |
| Cold surface ready, median | 285.7 | 186.1 |
| Cold first video to input submission, median | 52.2 | 9.4 |
| Cold click to presentation, median | 710.1 | 515.9 |
| Reconnect negotiation | 90.5 / 221.4 | 93.6 / 152.6 |
| Reconnect click to presentation | 318.5 / 807.7 | 291.4 / 1009.9 |
| All TCP connects | 20.0 / 122.3 | 28.3 / 84.3 |
| All negotiations | 110.8 / 257.7 | 101.8 / 181.5 |
| Video arrival to presentation | 82.8 / 211.9 | 75.2 / 121.7 |
| Host capture to first keyframe | 87.8 / 597.7 | 105.9 / 800.0 |
| All clicks to presentation | 353.8 / 1134.3 | 308.4 / 1018.3 |
| Below 300 ms, cold and reconnect | 0/4 and 9/20 | 0/4 and 11/20 |

The separate live host launch took 403 ms. The updated phone used in-band configuration on all four cold opens. TCP redials fell from four to one, though the median TCP time rose. Negotiation includes overlapping viewer work and the host response. These observations cannot isolate the effect of the Wi-Fi lock. Reconnect presentation p95 worsened. Seven updated host keyframes alone took at least 300 ms. The longest click took 2,795 ms, including a 2,463 ms VideoToolbox callback interval. Eight of the 13 misses were already late by first video arrival. One more passed the deadline during decode and four during presentation.

Replay removed live capture and encoding while keeping the phone on Wi-Fi. It used the same two-second synthetic H.264 clip for both builds. The clip was encoded at 1114 × 720 and the mock host advertised 1280 × 720. The first packet was much smaller than a desktop keyframe. Compare builds within each condition.

| Wi-Fi replay | Reference | Updated |
| --- | ---: | ---: |
| Cold surface ready, median | 281.8 | 184.4 |
| Cold click to presentation, median | 441.3 | 368.8 |
| Reconnect click to presentation | 245.1 / 291.2 | 238.6 / 259.2 |
| All negotiations | 82.2 / 232.6 | 71.2 / 152.6 |
| All clicks to presentation | 251.6 / 449.4 | 240.3 / 401.8 |
| Below 300 ms, cold and reconnect | 0/4 and 20/20 | 0/4 and 20/20 |

The separate replay host launch took 319 ms. On all four updated cold opens video arrived before decoder setup finished. None used in-band configuration. Median arrival to presentation rose from 199.6 to 219.3 ms as the earlier arrival overlapped more phone setup. Only the reconnect replay met the 300 ms p95 budget on both builds. The live desktop and fresh starts still missed it.

A previous replay run stopped when Android lost the UI automation connection during the sixth updated attempt. It recorded one host launch, six reference presentations, five updated presentations and one incomplete attempt. The full replay comparison above restarted both builds and keeps that interrupted run separate.

#### Android decoder and first display slot on the HONOR X8

Each ten-open batch started a new release Mac host, reinstalled the Android 13 debug viewer and included the first launch. The test pressed Connect on a temporary pinned TLS link and checked the disconnect control after presentation. The desktop was live at 1114 × 720, H.264, 30 fps, view-only with audio and refresh switching off. The reference was `c0df6666`. These results cover confirmed links. Paired-card taps remain unverified.

The 2.4 GHz LAN comparison used UDP video and ran update, reference, reference, update. Values are median / nearest-rank p95 in milliseconds unless marked otherwise.

| Measurement | Reference | Updated |
| --- | ---: | ---: |
| Click to surface | 347.6 / 816.6 | 309.1 / 566.9 |
| Taps below 300 ms | 8/20 | 9/20 |
| First released and rendered PTS matched | 13/20 | 19/20 |
| Negotiation | 113.1 / 321.4 | 124.4 / 246.5 |
| First video after negotiation | 112.1 / 324.7 | 97.5 / 191.9 |
| Remaining wait for MediaCodec | 27.8 / 44.5 | 2.9 / 35.8 |
| Additional surface wait | 0.2 / 8.5 | 0.1 / 34.5 |
| Video arrival to decoded output | 31.9 / 74.0 | 27.7 / 93.9 |
| Output to presentation | 46.4 / 133.0 | 43.7 / 52.7 |
| Video arrival to presentation | 79.6 / 161.0 | 73.9 / 150.0 |

All 18 updated reconnects took a component and validated the cached headers against the new keyframe. Their median remaining component wait was 2.1 ms. The surface became available 106.3 ms after the tap at the median. Configuration took 33.2 ms. The reconnect median was 301.5 ms with p95 of 413.2 ms. The two first launches took 734 and 567 ms. Of the 11 misses, three were already late at video arrival, one more at decoded output and seven during presentation. A matching PTS identifies the callback for the released picture and cannot establish visibility through every layer of the window.

Network and Mac load varied. The median TCP interval rose from 10.7 to 31.3 ms, while median Mac capture to keyframe fell from 98.5 to 83.6 ms. Earlier allocation overlaps negotiation, so the component wait excludes work already completed. Faster allocation also exposes more of the wait for a window. Keep the full tap-to-presentation measurement as the budget check.

A separate USB comparison used a temporary ADB reverse forward and TCP video to reduce Wi-Fi variation. Both sides used the same live desktop and verified TLS. The order was reference, update, update, reference with ten taps each. The transport change prevents a direct comparison with the LAN totals.

| USB measurement | Reference | Updated |
| --- | ---: | ---: |
| All taps below 300 ms | 9/20 | 18/20 |
| All clicks to surface | 308.2 / 450.7 | 257.1 / 463.9 |
| Reconnects below 300 ms | 9/18 | 18/18 |
| Reconnect click to surface | 302.0 / 425.3 | 256.0 / 277.4 |
| First released and rendered PTS matched | 5/20 | 20/20 |
| Video arrival to presentation | 142.8 / 164.0 | 78.5 / 156.7 |

The updated first launches took 503 and 464 ms. Both missed the target, and the combined USB p95 rose. These samples support an improvement on warm Android launches while leaving the LAN and first-launch targets open.

The final build moved expiry off the allocation worker so a stalled vendor call cannot keep the handoff open. A separate ten-tap LAN check of that build reached 9/10 below 300 ms. The first launch took 549.5 ms. All nine reconnects were between 224.9 and 290.0 ms with a median of 257.0 ms. All ten first rendered PTS values matched. Median TCP time was 8.8 ms, down from 31.3 ms in the updated LAN comparison, so keep this check separate.

#### Android LAN dials and ScreenCaptureKit display lookup

These measurements use the real Connect button on a USB-attached HONOR X8 over 2.4 GHz Wi-Fi. The Android debug app opens a confirmed pinned TLS link to a release Rust Mac host and presents a real desktop at 1114 × 720, H.264, 30 fps, UDP, view-only, with audio and refresh switching off. The clock starts on confirmation and ends at the first MediaCodec surface presentation. The TCP measurement includes address resolution and socket configuration. These runs do not cover a paired-card tap.

The first comparison used ten opens per batch in reference, update, update, reference order with three extra CPU workers. The update overlapped the display request with the greeting and changed Android dial timing. It did not yet prepare a display list at disconnect. Median remaining lookup wait fell from 41.4 to 26.6 ms and p95 from 434.0 to 266.8 ms. Median TCP time rose from 14.8 to 18.1 ms. Median click to frame fell from 526.4 to 436.8 ms and p95 from 1270.4 to 1042.5 ms, but the count below 300 ms fell from 4/20 to 2/20. System load rose sharply during the third batch. Neither build retried TCP in these 40 opens.

A separate experiment started a screenshot immediately before the live stream. It reached 10/16 below budget compared with 7/16 for the normal fallback. Median capture to keyframe increased from 88.8 to 105.3 ms and median live startup from 69.7 to 115.6 ms. The host keeps the existing fallback. Four of these 32 opens retried TCP, taking 84.1 to 201.3 ms including the retry.

The final comparison ran the reconnect build, reference, reference and reconnect build in ten-open batches. Each started a new host and reinstalled the matching viewer. All 40 taps presented. There were no added CPU workers in this comparison. Background load varied, with a median of 40 runnable processes during the reference and 61.5 during the update. Each cell shows median / p95 milliseconds unless labeled otherwise.

| Measurement | Reference (`5daf63f4`) | Reconnect build |
| --- | ---: | ---: |
| Taps below 300 ms | 9/20 | 6/20 |
| Click to surface | 334.6 / 678.1 | 333.3 / 617.2 |
| TCP | 17.5 / 89.4 | 17.0 / 100.3 |
| Negotiation including authentication | 87.8 / 237.1 | 92.2 / 248.5 |
| Mac display list wait | 23.350 / 61.085 | 0.000 / 0.001 |
| Mac capture to first keyframe | 108.0 / 345.6 | 78.5 / 135.2 |
| Android wait for video | 116.7 / 365.1 | 95.1 / 123.8 |
| Android decode | 28.7 / 91.1 | 53.0 / 95.3 |
| Android presentation | 46.3 / 132.1 | 66.2 / 130.3 |

All 18 updated reconnects took a completed display lookup. The longest remaining lookup wait was 4 µs. The reference retried TCP once at 161.7 ms total dial time. The update retried twice at 85 and 111 ms. The TCP tail did not reliably improve. All 18 updated reconnects received video before 300 ms, 15 decoded before the deadline and 6 presented in time. The two first opens took 631 and 617 ms. Host timestamps and Android timestamps have separate clocks. Do not sum the stage percentiles or interpret these small samples as a guarantee.

#### VideoToolbox callbacks and rapid reconnects

After a stream delivers a keyframe and stops with sharing unpaused, the Rust Mac host can prepare one fresh encoder for a reconnect. This applies to constant quality at up to 1920 × 1080 and 60 fps. The encoder and selected display now share a six-second slot, with the last 250 ms reserved for greeting completion before a display lookup can be adopted. Earlier builds kept the full display listing for three seconds. The earlier comparison below used a three-second encoder lifetime. The host prepares the original negotiated settings because adaptive changes during playback can differ from the next opening request. The display, codec, size, frame rate, bitrate, quality settings and cursor preference must all match.

The new encoder receives one synthetic NV12 pattern without a media sink or timeline. Only its completed keyframe makes the encoder eligible for a single handoff. No previous screen image or compression session is reused. Opening capture still follows normal authorization. A busy, unfinished, mismatched or expired slot takes the regular startup path immediately. The first real picture requests its own keyframe.

The hardware check exercises H.264 and HEVC. It checks the empty sink and unset clock, the first real picture's timestamp, keyframe and codec parameter sets, and output after a follow-up image.

```sh
cargo test -p oyna-host-macos --lib prepared_encoder_discards_private_picture_and_starts_with_real_idr -- --ignored
```

The physical test used the same Android 13 HONOR X8 debug viewer throughout. The confirmation button on a temporary pinned Wi-Fi link started the clock. The endpoint was the first MediaCodec surface render timestamp. Each attempt also checked for the disconnect control. The release Rust Mac host streamed view-only H.264 over UDP at 1114 × 720 and 30 fps with no audio or refresh change. The reference was `5bf417c3`. These numbers cover the link flow on this Mac and phone. Paired cards and Windows remain unverified.

The final comparison used three CPU workers and four fresh hosts, ten opens each, in reference, updated, updated, reference order. Median runnable process counts were 13, 14, 14 and 12 respectively. All 40 attempts presented, including each host's first connection. Android logging overlapped the next batch once. The attempt counter restarted at one, so only the ten attempts before that restart count for the first batch. Values are median / nearest-rank p95 in milliseconds. The reconnect rows contain 18 samples each, so their p95 is also the maximum.

| Run | Encode | Capture to keyframe | Phone video wait | Click to first frame | Under 300 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reference, all | 48.1 / 105.8 | 179.5 / 305.5 | 202.7 / 336.6 | 434.2 / 600.8 | 0/20 |
| Updated, all | 7.3 / 39.4 | 137.3 / 191.2 | 144.9 / 253.2 | 413.5 / 584.4 | 3/20 |
| Reference, reconnects | 49.4 / 117.5 | 186.6 / 343.0 | 205.6 / 340.2 | 426.0 / 692.7 | 0/18 |
| Updated, reconnects | 7.2 / 12.1 | 136.7 / 191.2 | 144.9 / 253.2 | 402.2 / 980.2 | 3/18 |

All 18 updated reconnects adopted an encoder. Their median / maximum capture-to-callback time was 7.154 / 12.042 ms. Median keyframe size increased from 37,045 to 45,427 bytes. The two cold starts on the new host took 39.4 and 73.0 ms to encode. Nine of the 20 opens had already missed the budget at video arrival, four more at decoder output and four more at presentation. On the 980.2 ms open, negotiation took 856.9 ms, including 570.6 ms in TCP setup. The Mac encoded that picture in 6.7 ms.

Load and Wi-Fi varied. An earlier standby version used the last adapted bitrate, so it matched only 10 of 18 reconnects. Even one of those matches took 945.6 ms to reach the callback under heavier load. The final sample cannot establish a hard bound. A separate experiment that primed during connection had a 7.9 ms median encode but a 2061.4 ms maximum across 16 opens. It was removed.

#### VideoToolbox submission and Android presentation under load

The Mac skips a cached retry only while VideoToolbox is processing the opening picture with the same presentation timestamp (PTS). This preserves the original capture timestamp and leaves any forced keyframe request set for the next live sample or poll. The check expires at the first nonempty keyframe or 80 ms after capture, whichever comes first. New live images continue through the normal path. The capture queue never waits for the output callback.

The reference was `74e5ddde`. The Android 13 HONOR X8 used the normal confirmation button on a temporary pinned TLS link to a release Rust Mac host over 2.4 GHz Wi-Fi. The host sent view-only H.264 over UDP at 1114 × 720 and 30 fps, without audio or a display refresh switch. The primary endpoint was the first MediaCodec surface render timestamp. The test also checked for the disconnect control. Neither a paired device card nor the Windows host was exercised.

In an initial set of 20 reference opens, the first rendered PTS differed from the first released PTS seven times. Each of those seven took over 100 ms from decode to presentation. A separate four-open Perfetto trace showed control composition starting 9.6 ms before output release on one intermediate build. The window hiding the curtain reached the display 139 ms after release. The final Android version allows the controls timeout to yield once to a picture already in flight.

Times are median / nearest-rank p95 in milliseconds. Submission and encode include overlapping work on the Mac. Presentation starts at decoder output on the phone. Each comparison used three CPU workers and four fresh hosts with ten opens each. The final comparison alternated the two versions in reference, updated, updated, reference order and reinstalled the corresponding app before each batch. Other processes and Wi-Fi conditions varied.

| Run | Submission | Encode | Presentation | Click to first frame | Under 300 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Final comparison, reference | — | 46.9 / 279.4 | 41.8 / 125.5 | 445.0 / 851.0 | 4/20 |
| Final comparison, duplicate check and updated Android | 13.2 / 42.1 | 42.7 / 361.8 | 56.8 / 106.2 | 458.8 / 947.4 | 3/20 |
| Reference during tests | — | 97.5 / 441.3 | 52.6 / 172.8 | 679.9 / 967.7 | 1/20 |
| Broad limit and updated Android during tests | 24.6 / 132.2 | 45.6 / 790.1 | 47.6 / 101.4 | 569.7 / 1327.9 | 0/20 |
| Reference host and updated Android during build | — | 51.7 / 599.4 | 84.3 / 397.6 | 609.7 / 1395.3 | 0/20 |
| Broad limit and updated Android during build | 27.2 / 111.8 | 61.2 / 921.9 | 59.9 / 141.2 | 536.3 / 1810.5 | 0/20 |
| Broad limit and updated Android, build only | 8.5 / 14.6 | 23.9 / 374.5 | 48.5 / 193.8 | 409.5 / 1052.2 | 3/20 |

The final version missed the 300 ms deadline on 17 opens. Twelve had missed it by video arrival, three more at decoder output and two more at presentation. The first released and rendered timestamps differed on 2/20 opens, down from 4/20 on the reference. The worst open still took 1767.5 ms, including 987.9 ms from decoder output to the reported surface render with matching PTS. All attempts count, including the first connection after each install.

On the Mac, the median / p95 time from arming capture to the first keyframe went from 248.8 / 442.5 to 200.3 / 587.5 ms. In the slowest encode, submission returned at 19.9 ms and the keyframe was ready at 461.4 ms. The measurements cannot separate hardware processing from waiting for the output callback. The four batches had median click times of 353.1, 389.0, 556.8 and 576.9 ms in run order, with 13, 11, 12 and 14 runnable processes respectively. This comparison shows no reliable end-to-end gain.

The discarded broad limit held back every follow-up picture for up to 80 ms while the opening keyframe was pending. It reduced median click time but increased p95 in both comparisons. The second comparison reversed host order and used the same updated Android app throughout. The separate build-only batch used one host and 20 opens without added workers.

A separate comparison removed live capture and encoding. The same Mac binary replayed one two-second synthetic H.264 clip at 1114 × 720 and 30 fps. The updated Android app ran first and last. Three workers and background builds were active. The first released and rendered PTS differed on 15/20 reference opens and 10/20 updated opens. Presentation improved, but the increased negotiation time outweighed that gain. Replay changes the arrival pattern and does not predict live click times.

| Android app | Negotiation | Video wait | Decode | Presentation | Click to first frame | Under 300 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Reference | 81.1 / 280.0 | 2.0 / 15.1 | 126.3 / 159.9 | 48.0 / 73.4 | 274.2 / 483.5 | 15/20 |
| Updated | 133.1 / 481.9 | 2.7 / 6.9 | 128.1 / 155.3 | 40.6 / 49.2 | 284.9 / 632.9 | 13/20 |

Perfetto results are separate. On four opens with the updated Android app and the earlier broad limit, the median time from release to buffer availability was 0.63 ms, to the window redraw reaching the display 37.2 ms and to callback delivery 117.9 ms. The reference window redraw median was 41.6 ms. The window and video timestamps describe different layers. Trace processing discarded two negative timestamps on the reference, seven on the intermediate version and one on the final Android version. Each trace contained all four release and reveal sequences.

The experiments kept the existing quality mode in the final host. Explicit low-latency VBR missed the budget in all 15 trial opens. The zero-lookahead property applied successfully, but preparation with the full quality settings failed. The resulting fallback increased first keyframes from about 44 KB to 159 KB. That experiment stopped after a timeout in a second batch. A separate higher peak-rate hint preserved quality but had an encode p95 of 1337.6 ms against 554.4 ms for the reference in that comparison. Neither hint is enabled.

#### Rust Mac host startup under load on the HONOR X8

The Android 13 debug app connected to release Rust Mac hosts. The original host was `2edc7464`. An intermediate version sampled motion immediately after submitting the first frame. The final version skips that sample entirely. The Android test clicked Connect on a temporary pinned TLS link over 2.4 GHz Wi-Fi, waited for the first MediaCodec surface timestamp and checked the disconnect control. All sessions used view-only UDP video at 1114 × 720, H.264, 30 fps, with audio and refresh matching disabled. The results do not cover the Windows host or a trusted card tap.

An initial series stopped after six presentations with a native crash in `opv2_receiver_free`. Both sides of the comparison use the Android fix that serializes native calls and shutdown. The incomplete series is excluded. The phone also passed 100 races between receiver polling and closing. For the host checks, run the delayed refresh test and the physical VideoToolbox test on a Mac.

```sh
cargo test -p oyna-host-engine --lib ack_and_first_encode_do_not_wait_for_the_display_refresh_probe
cargo test -p oyna-host-macos --lib first_frame_skips_mapping_then_duplicate_suppression_resumes
cargo test -p oyna-host-macos --lib first_frame_before_followup_and_encoder_stays_live -- --ignored
```

Each comparison with three CPU workers used four fresh host processes with ten opens each, including each first open. With builds running, the order was original, intermediate, intermediate, original. With three workers after compilation, the intermediate host ran first and last. In the final comparison, the original host ran first and last. CPU demand from other apps and tests varied, as did Wi-Fi conditions. Separate single-host batches used 20 consecutive opens. Entries are median / nearest-rank p95 in milliseconds. The first keyframe interval starts when the host arms the media gate. Video wait is the Android interval from negotiated stream to first accepted picture. The two intervals overlap.

| Workload | Host | Still requests | First keyframe | Video wait | Click to first frame | Under 300 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Build and three workers | Original | 15 | 230.2 / 489.8 | 259.9 / 500.2 | 494.9 / 1081.6 | 0/20 |
| Build and three workers | Intermediate | 4 | 219.0 / 594.0 | 226.1 / 713.4 | 453.4 / 1298.3 | 0/20 |
| Build only | Intermediate | 3 | 137.2 / 527.3 | 154.3 / 567.3 | 314.5 / 768.1 | 9/20 |
| Build only | Final | 2 | 116.6 / 245.9 | 134.9 / 280.3 | 348.7 / 642.8 | 6/20 |
| Three workers, first comparison | Original | 0 | 114.1 / 147.6 | 137.4 / 170.1 | 345.2 / 492.3 | 0/20 |
| Three workers, first comparison | Intermediate | 1 | 120.0 / 656.4 | 139.4 / 670.2 | 320.9 / 879.5 | 5/20 |
| Three workers, second comparison | Original | 9 | 203.6 / 618.3 | 245.5 / 610.6 | 507.6 / 1017.2 | 5/20 |
| Three workers, second comparison | Final | 1 | 123.2 / 262.3 | 140.5 / 285.6 | 344.0 / 533.9 | 8/20 |

The final comparison missed the 300 ms p95 target. Of 12 late opens on the final host, six had already missed the target at video arrival, one more at decoder output and five more at presentation. Median / p95 encode time including queueing went from 42.1 / 217.5 to 31.9 / 145.8 ms. The slowest final open took 1095.8 ms.

Load was uneven. Counting runnable processes on the Mac every two seconds gave medians of 42, 21, 17 and 15 in run order for the second comparison. The original host's two batches had click medians of 663.5 and 313.7 ms. The final host's batches had medians of 392.0 and 294.9 ms. The two build-only runs had medians of 13 and 22 runnable processes, respectively. The comparisons cannot attribute the differences to code alone.

The intermediate version had a lower median click time in both comparisons and a higher p95. In one interrupted repeat, the intermediate host presented ten pictures (one below 300 ms), then the original timed out on the first connection before capture. That interrupted run is outside the complete batches above.

Two other experiments were removed. Temporarily requesting 120 fps at startup missed the budget on all 15 opens. Synchronously flushing the first VideoToolbox submission yielded an encode p95 of 138.4 ms against 92.2 ms for the original host with three workers.

#### Android connection measurements on the HONOR X8

The Android 13 phone used a temporary pinned link over 2.4 GHz Wi-Fi to a release Rust Mac host. Each batch includes the first open and 19 repeats. The phone clicked Connect and checked both first presentation and the disconnect control on every open. Both debug builds used UDP, view-only H.264 at 1114 × 720 and 30 fps, without audio. The reference was `465efe3f`. Replay used a fixed two-second synthetic clip to remove live capture and encoding. It has different arrival timing. These measurements leave trusted device cards and the Windows host unverified.

Values are median / nearest-rank p95. Authentication and negotiation start at dial. Total time starts at the confirmation click and ends at the MediaCodec surface timestamp.

| Condition | Authentication ready (ms) | Negotiation (ms) | Click to first frame (ms) | Under 300 ms |
| --- | ---: | ---: | ---: | ---: |
| Live, reference | 62.6 / 1041.5 | 108.9 / 1138.7 | 451.7 / 1385.4 | 0/20 |
| Live, updated | 65.6 / 174.1 | 102.4 / 341.2 | 412.7 / 1052.1 | 5/20 |
| Replay, reference | 63.1 / 1121.3 | 88.0 / 1136.7 | 300.4 / 1280.8 | 10/20 |
| Replay, updated | 72.5 / 146.4 | 93.0 / 167.7 | 274.4 / 349.5 | 15/20 |

In the consecutive live runs, median authentication increased by 3.0 ms while its p95 fell. The first open reached usable authentication in 224.0 ms on the reference and 163.8 ms on the updated build. Twelve updated opens were already at or above 300 ms at decoder output. The updated p95 from HELLO to ACK was 265.3 ms. The Mac's capture-to-keyframe time changed from 175.5 / 516.6 ms to 158.9 / 468.1 ms. These intervals overlap work on the phone. Host load and Wi-Fi varied, so the batches cannot isolate the effect of a particular change.

An earlier build without the TCP retry took 1,109 and 3,034 ms to connect on two live opens. That batch had a 2,093.7 ms total p95, up from 700.7 ms in the preceding reference batch. An earlier replay with that build reached 15/20 below budget with a 349.7 ms p95. The replay reference above preceded that run. USB disconnected during a separate radio experiment after eight presentations. That incomplete batch is excluded from the table.

All 40 updated live and replay opens logged `redial=false`. The timeout and replacement logic passed deterministic socket tests, but these runs did not exercise the retry on the phone. The phone also passed a loopback test that cancelled a recent pinned link without contacting the listener.

#### Capture and Android decoder diagnostics

Use the Rust Mac host log for capture, encoder preparation, submission, callback and keyframe timing. Use Android logcat for the decoder. These are independent distributions. A resolution change can start capture again during the same connection, so use one fixed configuration when checking an attempt count.

```sh
python3 scripts/measure-startup.py --stage lookup --expected-attempts 20 host.log
python3 scripts/measure-startup.py --stage capture --expected-attempts 20 host.log
python3 scripts/measure-startup.py --stage prepare --expected-attempts 20 host.log
python3 scripts/measure-startup.py --stage submit --expected-attempts 20 host.log
python3 scripts/measure-startup.py --stage callback --expected-attempts 20 host.log
python3 scripts/measure-startup.py --stage recovery host.log
python3 scripts/measure-startup.py --stage keyframe --expected-attempts 20 host.log
python3 scripts/measure-startup.py --stage activity --expected-attempts 20 android.log
python3 scripts/measure-startup.py --stage codec-open --expected-attempts 20 android.log
python3 scripts/measure-startup.py --stage codec-ready --expected-attempts 20 android.log
python3 scripts/measure-startup.py --stage mediacodec --expected-attempts 20 android.log
python3 scripts/measure-startup.py --stage decoder --expected-attempts 20 android.log
```

* `oyna_display_lookup` reports `lead_ms` from assigning the lookup to this connection until opening capture. A new lookup at open has zero lead. `early=true` means the greeting lookup was adopted. `standby=true` identifies a completed display list prepared at disconnect. Lead can overlap other work and does not measure time saved.
* `content_wait_ms` is the remaining wait for the display list when ScreenCaptureKit setup begins. It is included in `filter_ready_ms`, which ends when the live stream is ready to start. `live_ms` covers starting the stream and checking for the first image. `fallback=true` means the host requested a still. The live frame can still win.
* `oyna_vt_prepare` reports elapsed time from the start of encoder acquisition until it is ready for installation. Cold preparation overlaps display lookup and stream startup, so do not add it to the capture intervals. `standby=true` means the session adopted a prepared encoder. The synthetic submission runs before the click and produces no viewer or first-frame records.
* `oyna_vt_startup` reports `submit_ms` in the analyzer. It measures from the first accepted image's local capture timestamp to return from the VideoToolbox submission call. It includes any work before that call. The encoder can deliver output asynchronously, even before the call returns. Compare it with `encode_ms` on the same Mac. A resize or encoder switch can create another submission record.
* `oyna_vt_output` measures the interval from the capture timestamp to entry into the first usable keyframe callback (`callback_ms`), followed by sample processing through Annex-B assembly (`assembly_ms`). Callback time includes encoder work and callback scheduling. Submission overlaps that interval. Never add submission and callback times or subtract percentiles to infer queueing time.
* `oyna_vt_recovery` measures capture to software keyframe publication. Only a winning software encode produces a record. Compare it with the primary callback for the same opening. A healthy run can have zero recoveries.
* `capture_to_keyframe_ms` ends at the first encoded keyframe. `paused=true` describes a preconnect. The encoder interval overlaps host startup.
* Android logs `oyna_activity` at first input when it has an ordered SurfaceView timeline. The four consecutive intervals end at entry to viewer `onCreate`, return from `setContentView`, completion of session setup in `onResume`, and the first `surfaceCreated` callback. Their sum approximates `surface_ms` to rounding precision. These intervals overlap the dial and negotiation.
* Android logs `oyna_codec_open` once the first input is accepted. `surface_ms` runs from the tap or activity start to the first SurfaceView creation. It is zero for a texture. `configure_ms` totals the configuration and start calls up to first input, including any fallback. `adopted=true` records a component taken from the early allocation. `primed=true` means the current keyframe matched the parameter sets used to configure before arrival.
* Android's `oyna_mediacodec` breaks that total down into native configure, native start and all other setup, including the surface switch. The explicit wait for the view is excluded. `staged=true` means the early component switched to the real surface. A switch can still be followed by a new configuration if the headers differ. Compare tap to decoder readiness across all attempts, including those that took the direct path.
* For SurfaceView opens, `oyna_codec_ready` measures dispatch from accepted settings to decoder work, acquisition from the later of settings and surface creation until the worker has both the component and the surface, and readiness from the original tap to the end of successful decoder setup. These intervals overlap. Compare `ready_ms` to video arrival on the same tap. A decoder waiting for in-band headers can be ready before the first video arrives. The presentation endpoint stays unchanged.
* In `oyna_decoder`, `create_ms` measures the remaining wait for a component from decoder start after negotiation, including worker dispatch. Early allocation can overlap negotiation. Check `adopted=true` on cold opens as well as repeats. A short `create_ms` includes any remaining handoff and size validation time. `surface_wait_ms` is only the additional wait after allocation. `arrival_to_feed_ms` runs from the first accepted keyframe's arrival through input submission. Only the viewer's `oyna_startup` trace measures presentation.

#### Tracing a SurfaceView open with Perfetto

Use a debuggable Android viewer on a physical device. Start a short trace in one terminal, then open the same host up to five times in 18 seconds. Use one viewer, keep the format fixed and avoid resizing. Each decoder recreation creates a new first release. Save logcat timing lines separately. Keep raw traces local since they can include unrelated window names.

```sh
trace=/data/misc/perfetto-traces/oyna-$$.perfetto-trace
adb -s "$ANDROID_SERIAL" shell -T perfetto --txt -c - -o "$trace" < scripts/perfetto/android-startup.pbtxt
adb -s "$ANDROID_SERIAL" pull "$trace" oyna.perfetto-trace && adb -s "$ANDROID_SERIAL" shell rm "$trace"
trace_processor query -f scripts/perfetto/android-startup.sql oyna.perfetto-trace
```

The query starts at MediaCodec output release. It looks for events within one second, stopping at the next release that starts a decoder. A missing vendor event, an already mounted control or a missing frame timeline leaves a blank field. The window display column uses the display frame token of the first MainActivity redraw after the reveal request. It describes the window over the video. Buffer availability, the window redraw and callback **delivery** are distinct from the MediaCodec render timestamp. Keep using `oyna_startup` from an untraced batch to evaluate the 300 ms target.

On the HONOR, one trace showed a 511 ms gap before the next buffer, with the first transaction callback already complete at 18 ms. Another showed control composition starting during release. The reveal request waited 78 ms. Releasing several pictures immediately sometimes displaced the first one. Clearing the cover at input submission could expose an empty surface.

Android releases the first SurfaceView output at its local ready time. During initial Desk playback the next output targets two panel periods after the first release, or its own ready time if later. The aligner reserves separate slots for further outputs in the same burst. Its steady-state early release cannot shorten the opening reservation. This applies even if the normal playout clock would request an immediate catch-up. Stale frames can still be dropped. The override ends on the render report or after 80 ms. Game mode, immediate release and TextureView keep their existing pacing.

On a confirmed SurfaceView reconnect the first layout can use a previously displayed size up to 1920 × 1080 or its portrait equivalent. A size change restores layout-based sizing. Initial Desk controller enumeration runs after pre-draw, provided the same session is active.

On confirmed SurfaceView launches the opening curtain is hidden at first output release. The app schedules controls on the render callback once the curtain is hidden, with an 80 ms fallback after pre-draw. The separate 300 ms timeout on launch, initial format and reveal keeps controls available without a draw. If a picture arrived in the last 100 ms and has yet to present, that timeout allows one additional 80 ms. Later packets cannot renew it. Errors mount controls immediately. The live test checks the disconnect action on every open.

#### HONOR X8, Android 13, physical device

A five-open Perfetto trace on the updated build showed the video buffer available at a median 1.0 ms after release. The median reveal request was 0.34 ms and the main window redraw reached the display at 36.3 ms. The median MediaCodec render timestamp was 68.2 ms after decode. Callback delivery took a median 151.5 ms after release. The trace processor discarded six negative timestamps. All five release, reveal and callback sequences were present. These trace samples are separate from the following untraced runs.

The same Android debug build settings, temporary pinned Wi-Fi link, view-only H.264 and no audio were used for every row. Each batch starts a fresh Mac host and includes all 20 opens, from link confirmation through the MediaCodec surface timestamp. The reference revision was `87dde49f`. The live test captured 1114 × 720 at 30 fps unless otherwise noted. The replay used a two-second synthetic H.264 pattern encoded once at the same resolution and rate. It bypasses desktop capture and has different frame arrival timing.

| Condition | Click to decoded (ms) | Decoded to display (ms) | Total (ms) | Under 300 ms |
| --- | ---: | ---: | ---: | ---: |
| Live, before | 249.6 / 382.1 | 98.1 / 147.0 | 367.7 / 475.6 | 1/20 |
| Live, updated | 259.7 / 440.2 | 77.0 / 91.8 | 333.0 / 509.2 | 5/20 |
| Replay, before | 235.7 / 306.8 | 46.0 / 79.3 | 288.4 / 345.3 | 12/20 |
| Replay, updated | 215.5 / 466.9 | 48.9 / 66.6 | 276.0 / 500.7 | 12/20 |
| Earlier live reference | 258.7 / 378.9 | 99.2 / 128.8 | 362.7 / 470.4 | 0/20 |
| Updated with heavy host load | 384.8 / 874.9 | 99.6 / 148.1 | 485.7 / 1026.6 | 0/20 |
| Live repeat, 60 fps host limit, 30 fps negotiated | 309.7 / 502.5 | 53.5 / 126.6 | 360.5 / 629.1 | 0/20 |

Values are median / nearest-rank p95. The two live comparison runs used consecutive installs after the Mac load subsided. In the earlier pair, host capture to first keyframe rose from 111.2 to 189.6 ms at the median and from 133.4 to 508.2 ms at p95. Keep those rows separate. Wi-Fi and CPU load varied between runs. The pinned-link runs do not verify paired device cards.

In the matched live comparison, 7/20 updated opens already exceeded 300 ms at decoder output. All seven took over 100 ms to negotiate. The p95 time from connection start to authentication readiness was 245.3 ms. The first render report matched the first released presentation timestamp in 18/20 opens, compared with 20/20 before. This comparison cannot establish whether every released picture was visible.

#### Earlier live capture and Android surface measurements

A release Rust host on the Mac captured the desktop at 1114 × 720, H.264, 30 fps, view-only, without audio. The phones used temporary pinned TLS links over Wi-Fi. Android starts at link confirmation and ends at the MediaCodec render timestamp. iOS starts at Connect and ends at Metal presentation. The Mac uses the pinned Metal loopback test with no standby lead. Paired device cards and Windows remain unverified. Each table row includes all 20 attempts per build, including the first open of a fresh host process.

For the first SurfaceView picture in Desk mode, Android requests the panel’s highest rate. The first render callback restores playback cadence, with a one-second timeout if the callback is missing. The HONOR system log recorded a request for 90 Hz followed by 30 Hz.

That Android build creates the video surface and a native opening screen during the first layout. Confirmed launches skip the window transition. The opening screen hides at first output release. In that build session controls are mounted on the first render callback, on a connection error, or after 300 ms if still waiting. Other launches show controls immediately. The final device test checks the visible disconnect action after measuring each presentation.

| Viewer | Baseline under 300 ms | Updated under 300 ms | Baseline median / p95 (ms) | Updated median / p95 (ms) | Host median to first keyframe (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| HONOR Android UDP | 0/20 | 0/20 | 403.1 / 477.1 | 355.9 / 412.5 | 143.5 → 110.2 |
| iPhone 15 Pro Max UDP | 13/20 | 17/20 | 264.1 / 437.8 | 226.8 / 331.5 | 140.3 → 114.0 |
| Mac TCP loopback | 15/20 | 19/20 | 260.1 / 382.7 | 217.0 / 271.0 | 143.8 → 119.7 |

The Mac met the p95 budget. Its first open took 311.7 ms. Three iPhone opens missed the goal, with negotiation above 100 ms in all three. The new host requested a fallback still in one iPhone open and no Mac opens.

On Android UDP, the median wait for video went from 168.8 to 126.3 ms. Decode went from 32.6 to 27.6 ms at the median and from 79.3 to 65.8 ms at p95. Time from decode to presentation went from 68.3 to 99.9 ms at the median and from 120.0 to 122.2 ms at p95.

On Android, 16/20 UDP opens finished decoding within 300 ms, up from 7/20. Median time from the click to decoded output fell from 309.0 to 250.8 ms. All 16 still missed at presentation. The other four were already over budget by decode, so even instantaneous presentation would leave the p95 above 300 ms.

A separate Android TCP check reached 1/20 below 300 ms, with a median of 361.8 ms and p95 of 516.2 ms.

The Android UDP decoder took a median 25.7 ms to allocate and another 9.3 ms to get the surface. Once the first keyframe arrived, the median time to submit it was 2.5 ms. On this phone, rendering after decode took longer than at baseline. The host reached the first keyframe in 110.2 ms at the median and 115.7 ms at p95. None of the final Android UDP opens needed a fallback still.

An intermediate Android build used the normal playback cadence from launch. It measured 360.1 / 448.5 ms over UDP, with a 106.0 ms median decode-to-display wait. During a Mac build it measured 364.8 / 477.8 ms. Both batches delivered 2/20 below budget. The intermediate TCP check measured 399.2 / 528.0 ms with 0/20 below budget. The first experiment requesting the highest rate at startup measured 374.9 / 494.6 ms with an 80.5 ms median decode-to-display wait.

Two earlier runs of the final Android build (UDP and TCP) passed all 20 UI checks each. Logcat retained only 19 presentation records per batch. None of the 38 retained records beat 300 ms. Both count checks failed, so we repeated both batches with continuous logging.

These were sequential batches under variable load. The phone baseline ran first and the Mac baseline ran last. The Android build and live capture path both changed, so the comparison cannot isolate a single cause. The iPhone and Mac viewers stayed the same. Separate experiments with a higher encoder rate hint and delayed display refresh votes showed no consistent benefit and were removed.

#### Earlier mobile negotiation measurements

Both debug clients used Wi-Fi and a temporary pinned link to a release Rust host on a Mac, with view-only H.264 at 1114 × 720, 30 fps and no audio. Android starts at link confirmation and ends at the surface render callback. iOS starts at Connect and ends at Metal presentation. Each row includes all attempts on the final build for that transport. These runs do not cover paired device cards, the Windows host or desktop viewers.

| Client and media | Under 300 ms | Median total (ms) | p95 total (ms) | Median negotiation (ms) | Median wait for video (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| HONOR Android UDP | 0/20 | 368.1 | 450.3 | 81.3 | 157.9 |
| HONOR Android TCP | 0/20 | 398.5 | 551.7 | 94.2 | 171.1 |
| iPhone 15 Pro Max UDP | 22/40 | 271.2 | 492.0 | 72.2 | 159.3 |
| iPhone 15 Pro Max TCP | 14/20 | 271.1 | 340.8 | 57.1 | 159.3 |

All 100 opens presented, but every p95 exceeded the budget. Android UDP spent a further 42.9 ms decoding and 60.1 ms awaiting presentation at the median. The host's median capture-to-keyframe interval in that run was 133.2 ms, including 29.1 ms encoding. Host intervals overlap client waits. Do not add the two clocks or sum stage medians to estimate the total.

The initial complete TCP batches had median/p95 totals of 387.9/450.5 ms on Android and 272.2/367.6 ms on iOS. Android TCP negotiation improved from 115.4 to 94.2 ms at the median, but total latency regressed. During those runs the host's p95 capture-to-keyframe interval rose from 145.9 to 221.6 ms. The iPhone's p95 setup interval fell from 43.5 to 2.8 ms.

The immediately preceding Android build took the Wi-Fi lock at resume. Moving it to confirmation cost about 4 ms before dialing. UDP median negotiation fell from 124.4 to 81.3 ms and median total from 417.1 to 368.1 ms. TCP median total fell from 415.4 to 398.5 ms. These were sequential runs with variable host load. One iOS UDP batch overlapped a Gradle build on the host (9/20 under budget, median 323.9 ms). The isolated repeat reached 13/20 with a median of 260.4 ms.

Two earlier iOS baseline runs stopped after 0/1 and 4/5 presentations. An intermediate Android run lost USB after two presentations in three attempts. Keep those separate from complete batches. Android logcat also omitted one final UDP negotiation diagnostic. All 20 presentation records still contained the full stage timings.

### First video delivery and warm opens

The Rust host reports `capture_to_keyframe_us`, `encode_us` and encoded bytes on `oyna_host_startup`. The second interval runs from the frame's capture timestamp to encoded output, including any queueing. It is part of the capture interval. The separate `oyna_first_tcp_video` line measures the first keyframe packet write and flush on the host. Its byte count includes framing. Only the viewer can measure arrival, decoding and presentation.

For a Mac desktop card request, set `OYNA_RIG_DESKTOP=1` in the live Metal test above. This requests HEVC over UDP at up to 2560 × 1440 and 60 fps. The default requests H.264 over TCP at up to 1280 × 720 and 30 fps. Both check the negotiated codec, encryption and transport. For an encoded-only comparison, start a paired loopback test host, set `PORT` to its listening port and use a disposable file-backed viewer directory. This test opens that directory directly and simulates mains power in its own process.

```sh
for udp in 0 1; do
  OYNA_FILE_KEYSTORE=1 OYNA_RIG_DEVICE_DIR="$DISPOSABLE_VIEWER_DIR" \
    OYNA_RIG_PORT="$PORT" OYNA_RIG_UDP="$udp" \
    cargo test -p oyna-host-ffi --test warm_delivery -- --ignored --nocapture
done
```

#### Paired Mac loopback

The test host captured a real desktop in view-only mode with audio off. The Metal timer starts at viewer open, after any standby lead, and ends at first presentation. The warm trials used a separate test build that scoped the Rust mains-power override to `pre_connect_host` on loopback. The installed app still skips automatic standby on battery. These trials exclude card UI, hover debounce and LAN transit.

| H.264 over TCP to Metal | Standby lead | Below 300 ms | Median ms | p95 ms |
| --- | ---: | ---: | ---: | ---: |
| Baseline | 0 ms | 16/20 | 245.7 | 367.6 |
| Updated | 0 ms | 35/40 | 252.8 | 413.7 |
| Baseline | 100 ms | 20/20 | 125.9 | 209.3 |
| Updated | 100 ms | 20/20 | 156.1 | 202.9 |
| Baseline | 500 ms | 40/40 | 54.0 | 157.2 |
| Updated | 500 ms | 40/40 | 73.8 | 159.5 |

Both builds met the local warm budget. The updated build had slower warm medians. With 500 ms of standby, the median wait for encoded video after negotiation fell from 9.7 to 9.1 ms while the median interval from decoded output to Metal rose from 31.0 to 51.3 ms. Host load and presentation timing varied between runs. Immediate opens missed the target in both builds.

The desktop preset negotiated HEVC over UDP at 2056 × 1328 and 60 fps. The first immediate open took 748 ms, including a 540 ms host capture startup. The slowest 100 ms standby trial took 385 ms, with 175 ms between decode and presentation. Both are included below.

| Updated HEVC over UDP to Metal | Below 300 ms | Median ms | p95 ms |
| --- | ---: | ---: | ---: |
| Immediate | 13/20 | 261.8 | 365.8 |
| 100 ms standby lead | 19/20 | 122.6 | 264.6 |
| 500 ms standby lead | 20/20 | 56.1 | 90.5 |

The separate H.264 encoded-only test alternated immediate opens and a 500 ms lead. Across two runs of 20 per condition, the median / p95 from foreground open to the first complete keyframe was 161.0 / 195.9 ms immediate and 9.3 / 15.3 ms warm over TCP. UDP measured 166.1 / 175.8 ms immediate and 17.5 / 23.1 ms warm. These intervals exclude hardware decode and presentation.

#### Physical phones over Wi-Fi

The Android timer started on the link confirmation button and ended at Surface presentation. The iPhone timer started on Connect and ended at Metal presentation. Both used a pinned link to the same Rust Mac host at 1114 × 720, H.264, 30 fps, view-only and no audio. Each row includes the first open and 19 repeats. Only one iPhone UDP trial finished below 300 ms.

| Builds and transport | Android median / p95 ms | iPhone median / p95 ms |
| --- | ---: | ---: |
| Baseline TCP | 421.7 / 485.7 | 768.1 / 994.9 |
| Updated clients, original TCP host | 523.1 / 1313.7 | 651.9 / 1244.2 |
| Updated clients and TCP host | 384.5 / 484.2 | 493.2 / 643.0 |
| Updated clients and UDP host | 399.0 / 504.1 | 579.4 / 718.5 |

The phones remember one endpoint and certificate fingerprint for 60 seconds after a successful pinned OPA1 login following an unsuccessful upgrade. A match skips the OPA2 probe. It stores no token, and each new connection still verifies TLS and the token. Device TLS uses a separate path. Rejected probes fell from 40 per 40 opens to two. The sequential batches varied enough that the timing change cannot be attributed to this optimization alone.

In the updated TCP run, median negotiation took 112.6 ms on Android and 251.6 ms on iPhone. The median wait for video after negotiation was 178.7 and 188.1 ms respectively. On its own clock the host took 133.2 ms median to produce a keyframe, including 28.8 ms of encoding. The first TCP write and flush took 44 µs median and 96 µs p95. These tests leave paired LAN card performance unverified, including Windows.

### Android startup regression check

The HONOR phone opened a confirmed pinned link over 2.4 GHz Wi-Fi to the same Rust Mac host build (`eb80523a`). Each set includes the first launch and all 19 repeats. The host captured a real 1114 × 720 desktop at 30 fps with H.264 over TCP, view-only access and no audio. These runs measure the Connect button through MediaCodec presentation. They do not establish a paired-card result. All intervals are median / p95 in milliseconds.

| Android changes | Tap to connection start | Tap to presentation | Video arrival to decoded output | Host capture to keyframe |
| --- | ---: | ---: | ---: | ---: |
| Baseline | 68.9 / 84.3 | 781 / 1,553 | 62.7 / 74.5 | 272 / 630 |
| Early connection, TLS buffers and first-picture priority | 0.2 / 0.3 | 665 / 962 | 76.5 / 120.1 | 246 / 395 |
| Plus decoder preparation and immediate reveal | 0.2 / 0.3 | 659 / 979 | 33.6 / 40.9 | 244 / 418 |
| Repeat with both changes | 0.2 / 0.3 | 560 / 899 | 29.5 / 38.0 | 221 / 338 |
| Final build with explicit ticket expiry check | 0.2 / 0.3 | 640 / 1,350 | 33.2 / 51.5 | 242 / 391 |

All 100 attempts presented. None finished below 300 ms. Host load varied across the sequential runs. The host p95 also fell, so the end-to-end improvement cannot be attributed entirely to Android. The three sets of 20 with the new decoder and early connection measured 634 / 979 ms overall and 32.8 / 51.5 ms for decode. The largest remaining interval was accepted settings to first encoded picture at 325 / 613 ms. Decode to presentation took another 108 / 171 ms.

The last build also checks elapsed time when a launch claims the connection, in case the expiry job was delayed. Its two slowest opens took 1,568 and 1,350 ms. Both remain in the results. They spent 793 and 644 ms waiting for video after negotiation. Host capture to keyframe took 391 and 506 ms respectively. These measurements include network and client scheduling effects and use independent host and viewer clocks.

### Parallel Mac encoder experiment

A separate build started VideoToolbox on another thread while ScreenCaptureKit opened. When a screen image arrived first, the encoder took the newest available buffer. The hardware test produced one keyframe in either startup order and none when sharing was paused before encoder startup. The following measurements use the Android changes above and the same iPhone build throughout. Times are median / p95 in milliseconds.

| Viewer | Opens per build | Original total | Parallel total | Original host capture | Parallel host capture |
| --- | ---: | ---: | ---: | ---: | ---: |
| HONOR, pinned Wi-Fi | 20 | 659 / 979 | 602 / 912 | 244 / 418 | 241 / 410 |
| iPhone, pinned Wi-Fi | 20 | 655 / 1,062 | 721 / 1,099 | 208 / 247 | 204 / 308 |
| Mac, paired loopback | 40 | 318 / 484 | 341 / 567 | 166 / 243 | 173 / 259 |

The Mac ran two sets of 20 per build in opposite orders. The original host delivered 15 of 40 under 300 ms and the parallel host delivered 13 of 40. The phones each had zero under 300 ms. The parallel build showed no consistent improvement in host capture p95, so the extra thread was removed. The Mac was on battery throughout. All Mac measurements used immediate opens without hover standby. No Windows card met the Android test's paired and online requirements.

### Rust Mac host under load

The paired Mac test used two isolated file-backed device identities on loopback. The phone tests used a temporary TLS pin over Wi-Fi. Each row covers 20 immediate opens on the original host and 20 on the updated host. The host streamed a real 1114 × 720 desktop, H.264, TCP, 30 fps, view-only access and no audio. The Mac test also changed the desktop viewer to the corresponding build. Times are milliseconds. Host p95 measures the interval from queuing the ACK to the first nonempty encoded keyframe.

| Viewer and interval | Original median / p95 | Updated median / p95 | Host p95 before / after | Updated under 300 ms |
| --- | ---: | ---: | ---: | ---: |
| Mac test open to Metal | 516 / 1,029 | 404 / 566 | 370 / 284 | 0/20 |
| iPhone Connect to Metal | 726 / 1,411 | 631 / 885 | 343 / 271 | 0/20 |
| HONOR Connect button to MediaCodec surface | 709 / 954 | 722 / 1,067 | 356 / 470 | 0/20 |

The Mac ran the original version first. The phones ran the updated version first. A second updated Android run after the original host delivered 20/20 frames, with a median of 674 ms, p95 of 1,019 ms and host p95 of 426 ms. Both updated Android runs had a slower p95 than the original. The project builds and extra CPU workers had stopped, but other work remained active. System load varied substantially, so the difference between runs cannot be attributed to one change. Mac capture median rose from 175 to 194 ms while the tail fell. The iPhone spent 284 ms at the median in negotiation alone. In a separate stress run overlapping builds and three CPU workers, the updated host produced a total p95 of 1,497 ms on iPhone and 1,161 ms on Android.

These series do not establish the paired LAN card budget. The Mac switched to battery and declined standby, so those hover trials were excluded. Android could not find a ready paired Windows card and iPhone authentication to the PC failed. Neither produced a Windows presentation.

### Live measurements on the development devices

The view-only Swift Mac CLI host captured a real 1114 × 720 desktop at 30 fps and encoded H.264 with VideoToolbox. All runs used pinned TLS over TCP. The Android phone used USB reverse forwarding with Wi-Fi disabled. The iPhone used the LAN. Each cell below shows median / p95 in milliseconds for 20 successful openings out of 20 attempts. These are separate series on a shared development machine. System load varied and the results do not isolate a single change.

| Viewer and timed interval | Before | After |
| --- | ---: | ---: |
| HONOR X8, activity creation to MediaCodec surface | 581 / 740 | 499 / 721 |
| HONOR X8, Connect button to MediaCodec surface | — | 486 / 657 |
| iPhone 15 Pro Max, Connect action to Metal | 510 / 663 | 360 / 460 |
| Mac loopback, test viewer open to Metal | 462 / 637 | 347 / 507 |

The phone comparisons include the host's earlier acknowledgement. Android also starts networking while the surface is being created. Its median setup interval fell from 160 to 48 ms. The two Mac series both used the updated host and compare the renderer resize change. The button and activity runs occurred at different times. Their difference cannot measure activity launch overhead.

The iPhone after series ran with builds paused. A separate 20-run series during development measured 497 / 785 ms, including a worse p95 than baseline. A fresh host also timed out on its first iPhone attempt after about five seconds. That aborted batch has no successful sample. Keep cold starts separate. These runs predate the authorized display lookup warmup. Windows device trust was unavailable, so there is no Windows live result. None of these samples measures a paired device card click.

### First connection after Mac host launch

On a fresh host with display lookup warmed, the first iPhone connection took 2,680 ms. Host encoder creation accounted for 1,964 ms. The next four sessions needed 3–7 ms for encoder creation. The Swift host now opens and immediately invalidates a small hardware H.264 session once in the background on an authorized desktop. It never captures a picture during warmup. This shifts some CPU and hardware initialization to host launch. It does not keep an encoder reserved.

| Fresh host process | Encoder creation during connection | iPhone Connect to Metal |
| --- | ---: | ---: |
| Warmup run 1 | 4.0 ms | 468 ms |
| Warmup run 2 | 3.3 ms | 428 ms |
| Warmup run 3 | 5.2 ms | 609 ms |

The viewer started several seconds after each process launched. Opening immediately can still overlap the warmup. Three launches are too few for a cold-start percentile. The third process served a full batch of 20 successful connections including that first opening. Its median was 381 ms and p95 was 616 ms. The earlier timeout remains a separate failure.

### LAN budget investigation

These runs used two physical phones over Wi-Fi, a Mac loopback viewer and the view-only Swift Mac test host with a temporary TLS pin, TCP, H.264, 1114 × 720 at 30 fps. They include a real capture and presentation. They exclude paired-card activation. Each series has 20 attempts and 20 presentations. Times in the last two columns are milliseconds.

| Condition | Origin | Below 300 ms | Median | p95 |
| --- | --- | ---: | ---: | ---: |
| iPhone, baseline | Connect action | 0/20 | 343 | 390 |
| iPhone, extra screenshot experiment | Connect action | 3/20 | 336 | 452 |
| HONOR X8, loaded Mac | Link confirmation button | 0/20 | 728 | 902 |
| iPhone, loaded Mac | Connect action | 0/20 | 596 | 914 |
| Mac loopback, after builds | Test viewer open | 1/20 | 624 | 958 |
| HONOR X8, after builds | Link confirmation button | 0/20 | 1,027 | 1,194 |

The extra screenshot experiment was removed after p95 rose. The retained Swift host change caches the main display descriptor until display reconfiguration. It retains no desktop image. Median display lookup was 43.4 ms at baseline and 0.3–0.5 ms in the two loaded runs. Under load, capture start to ACK alone reached 479 ms p95 for Android and 389 ms for iPhone. After the builds finished, the Mac was still busy. Capture to ACK reached 520 ms p95 in the Honor repeat and 591 ms in the loopback run. System load varied, so these series cannot isolate the effect of the client changes.

The PC was discoverable but Android required pairing and the paired-card test stopped before clicking. One iPhone batch ended before its first attempt because the app did not meet the runner's active-state checks. The iPhone was locked during the final repeat. These setup failures produced no presentations. No result here establishes the paired LAN budget. Repeat the card check over device TLS on each viewer, including Windows, before claiming it.

### Local Mac rendering check

This opt-in test opens a temporary 320 × 240 panel on an active Mac display. It passes exactly one recorded keyframe per trial through VideoToolbox and Metal. A fresh renderer uses a prepared pipeline and an attached layer. If the first drawable is skipped, the renderer can draw the same decoded surface up to three more times. No second access unit is supplied. The test requires a visible desktop and Metal.

```sh
OYNA_METAL_STARTUP=1 swift test --package-path apple-client-core --filter FirstPresentationTests > /tmp/oyna-metal.log
python3 scripts/measure-startup.py /tmp/oyna-metal.log
```

The `fixture_h264` and `fixture_hevc` rows isolate renderer creation through presentation. Their setup and negotiation columns cover local setup only. They exclude the actual device click, authentication, host capture and network delivery.

### Local baseline

Two runs on the development Mac produced 80 valid presentation timestamps from 80 single-frame trials. One run overlapped builds and the repeat followed them. Each trial used one hardware decode. Results include the first trial of each run. They describe this Mac and fixture, not an end-to-end connection target.

| Input | Samples | Median | p95 |
| --- | ---: | ---: | ---: |
| H.264 | 40 | 23.90 ms | 66.60 ms |
| HEVC | 40 | 32.84 ms | 78.56 ms |

A separate optimized Swift comparison alternated construction of the previous Metal presenter and the presenter with a prepared default pipeline, discarding one warmup per implementation. With the builds idle, 400 samples each gave median construction times of 0.651 ms and 0.315 ms respectively. This measures only the cost of constructing the presenter after pipeline preparation. It excludes the one-time shader preparation cost.

### Decoder startup and first picture

The following local checks start at different points. Compare like endpoints on the same device. None of these rows includes a real click, authentication, capture, encoding or network delivery.

| Viewer and input | Trials | Median | Endpoint |
| --- | ---: | ---: | --- |
| Honor X8, H.264 before | 5 | 117.02 ms | Keyframe arrival to SurfaceTexture callback |
| Honor X8, H.264 after | 5 | 62.49 ms | Keyframe arrival to SurfaceTexture callback |
| Honor X8, HEVC after | 5 | 65.03 ms | Keyframe arrival to SurfaceTexture callback |
| iPhone 15 Pro Max, H.264 | 10 | 25.58 ms | Local decoder setup to Metal presentation |
| iPhone 15 Pro Max, HEVC | 10 | 29.38 ms | Local decoder setup to Metal presentation |
| Mac, H.264 | 20 | 18.79 ms | Local renderer setup to Metal presentation |
| Mac, HEVC | 20 | 28.89 ms | Local renderer setup to Metal presentation |

The physical Android test sends a single black 1280 × 720 keyframe after a simulated 50 ms delivery interval. The decoder can open during this interval. The median from decoder start, including the interval, changed from 169.40 ms to 114.05 ms for H.264. All five starts count, including the coldest. The SurfaceTexture callback measures buffer availability, which precedes panel scanout. Network conditions and the real interval between negotiation and video will affect the gain.

The repeat-connection test now supplies the same source identifier on each of five attempts per codec. With header reuse enabled, all 20 single-keyframe attempts across two runs reached the HONOR surface. Combined median keyframe-to-buffer time was 29.71 ms for H.264 and 33.77 ms for HEVC, including the first attempt for each codec in both runs. This measures local decoding with a simulated 50 ms delivery interval.

Run on a selected Android device with a compatible debug build. The HEVC check skips devices without a suitable hardware decoder.

```sh
cd android-client
./gradlew assembleDebug assembleDebugAndroidTest
adb -s "$ANDROID_SERIAL" install -r app/build/outputs/apk/debug/app-debug.apk
adb -s "$ANDROID_SERIAL" install -r -t app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb -s "$ANDROID_SERIAL" shell am instrument -w -e class oyna.abugeek.mobile.FirstPictureTest oyna.abugeek.android.test/androidx.test.runner.AndroidJUnitRunner
adb -s "$ANDROID_SERIAL" logcat -d -s OynaTest:I
```

The iPhone run used a temporary debug harness with one black 720p keyframe per trial, a fresh VideoToolbox decoder and an attached Metal layer. The Mac used the single-picture test above. Apple checks use the drawable's presentation timestamp. A discarded first drawable can be retried up to three times while its picture is still current.

On Windows the native decoder starts as soon as the negotiated presenter has its D3D device. A reset clears frames at the request boundary so the worker can consume an IDR delivered immediately afterward. The portable test covers this race, overflow during a slow open, and recovery after a missing reference. Validate Media Foundation and DXGI separately on Windows.

```sh
c++ -std=c++17 -Wall -Wextra -Werror crates/win-presenter/tests/decoder_queue.cpp -o /tmp/oyna-decoder-queue
/tmp/oyna-decoder-queue
```

For a paired Windows host, the Mac probe can time the first **encoded** frame without sending pointer moves. Close any other Oyna process using the same identity first. This measurement ends before decoding. Use the viewer startup records for actual presentation.

```sh
cargo run -p oyna-host-ffi --example mac_viewer_probe -- "$OYNA_WIN_HOST:5901" --no-input --secs 2
```

## Host startup

Use these checks to separate authentication and encoder costs from network and presentation time.

```sh
cargo test -p oyna-core-ffi --release measure_trusted_handshakes -- --ignored --nocapture
cargo test -p oyna-host-macos --lib measure_encoder_startup -- --ignored --nocapture
cargo test -p oyna-host-engine capture_overlaps_audio_but_tcp_video_follows_capabilities
cargo test -p oyna-host-engine preconnect
cargo test -p oyna-viewer --test session preconnect
cargo test -p oyna-phone-host-ffi --test watching
```

The TLS benchmark runs 101 pairs of full and resumed handshakes in memory. It checks the negotiated handshake on both ends. Configuration setup, socket latency, persistent storage and consent are outside this interval. A local Apple silicon release run measured 257 µs median and 321 µs p95 for full handshakes, and 148 µs median and 176 µs p95 for resumed handshakes. Both paths still check current trust. Pairing and one-off requests have separate TLS settings.

The Mac test uses a synthetic 1280 × 720 NV12 image, 60 fps and 8 Mbps. It opens 21 new VideoToolbox sessions for each codec and rate control mode. The ready time ends after encoder preparation. The first-frame time includes preparation and ends at the first nonempty keyframe callback. Run with other builds stopped and compare the same mode and machine. A platform fallback may select a different encoder.

On this Mac the previous quality path tried low-latency rate control before opening the named hardware encoder. Starting with the named encoder avoids the failed attempt. VBR still prefers low latency. The table shows the first-keyframe times in milliseconds from two runs of each debug test binary, in original, updated, updated, original order. Each cell lists the two runs separately. Builds had finished, though other tests and background work were still running.

| Codec and mode | Previous median | Updated median | Previous p95 | Updated p95 |
| --- | ---: | ---: | ---: | ---: |
| H.264 quality | 57.5 / 48.6 | 32.3 / 28.5 | 85.4 / 58.5 | 60.1 / 34.7 |
| HEVC quality | 49.8 / 59.2 | 35.3 / 34.4 | 55.4 / 104.2 | 38.6 / 42.0 |
| H.264 VBR | 45.0 / 38.9 | 41.4 / 39.7 | 80.0 / 62.2 | 68.8 / 53.6 |
| HEVC VBR | 46.8 / 47.5 | 46.3 / 45.5 | 50.1 / 56.3 | 61.2 / 50.3 |

Quality-mode medians improved in both runs. VBR results varied, including a higher HEVC p95 in one run. This exercise excludes display capture, network delivery, decoding and presentation. Use the viewer procedure above for click-to-first-frame measurements.

| Host | Marker | Local interval |
| --- | --- | --- |
| macOS, Windows, iOS | `oyna_host_startup capture_to_keyframe_us` | Media gate armed after the ACK to the first nonempty encoded keyframe. A paused preconnect measures warmup only. |
| Android | `oyna_host_tls tls_us` | TLS acceptance, including socket reads and excluding the subsequent consent prompt. |
| Android | `oyna_host_startup video_to_keyframe_us` | Authorized video setup or preconnect activation to the first keyframe offered for sending. A still screen can reuse its current keyframe. |

Keep these intervals separate from viewer timings. A keyframe may wait in the bounded TCP queue until capabilities are sent. UDP video can proceed while system audio initializes. On real devices check both transports with audio available and unavailable, a static and a moving screen, a cold connection and a reconnect. Verify that a paused share sends no fresh picture, that a revoked peer gets no media, and that a viewer entering mid-motion receives a keyframe before dependent frames.
