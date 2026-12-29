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

Use the matching ABI 26 DLL. A return value of 1 from `oyna_session_pre_connect` means the worker has accepted the request. The worker waits 100 ms before attempting the handshake. A new hover, leaving the card, hiding the window or opening a session invalidates pending work. Only an exact match on the request and device runtime can reuse a ready connection. A ready connection expires after three seconds.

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
