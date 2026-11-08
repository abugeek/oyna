# 09-M3 — iOS on `OynaRender`

Date: 2026-11-07. Plan: [09-native-renderers](../../plans/phase-3/09-native-renderers.md).
Milestone: M3 — "iOS on `OynaRender`".

## What changed

The iOS viewer decoded with VideoToolbox and then handed each picture to an
`AVSampleBufferDisplayLayer` through an `AVSampleBufferRenderSynchronizer`. That
is a timestamp-scheduled queue in front of the display, which R6 forbids: "a
decoded frame is shown as soon as its decode completes: no presentation queue,
no timestamp scheduling, at most one frame waiting for the display, latest frame
wins". `gpu-media-path.md` names this file as the V3 offender.

The picture now goes straight to a `CAMetalLayer`: the decoder's own IOSurface
is wrapped as two `CVMetalTexture`s and drawn by one pass from `OynaRender`.

## What did not change

`VideoDecoder` stays. It carries the keyframe gate, the decoder warm-up
measurement (08-M6) and the AV1 path, none of which `OynaRender` has. Only the
presentation moved.

That is why `OynaRender` gained no new entry point: `MetalPresenter.present`
already takes a `CVPixelBuffer`, so the existing decoder feeds it directly. The
decoder already asked for `420v` IOSurface-backed output; it now also sets
`kCVPixelBufferMetalCompatibilityKey`, without which VideoToolbox may hand back
a buffer Metal cannot see.

## The colour matrix

`VideoDecoder` reads `kCMFormatDescriptionExtension_YCbCrMatrix` when it builds
the format and carries it on `DecodedFrame`, so the shader uses the stream's own
matrix. Hardcoding BT.709 renders a 720p BT.601 stream visibly wrong.

## Audio is the clock

Dropping the synchroniser means video no longer follows a shared PTS timeline.
Audio still does: `PlaybackClock` anchors the audio player nodes, and video is
presented on arrival and follows. That is what every low-latency game stream
does — a frame that is late is worse than a frame that is early — and it is what
R6 asks for. `PlaybackClock`'s doc comment said the opposite and is corrected.

`ptsOnScreen` now returns the last presented frame's PTS instead of
interpolating along a schedule that no longer exists.

## Platform guards in `OynaRender`

Three APIs are macOS-only and the iOS build found them:

| API | Handling |
|---|---|
| `CAMetalLayer.displaySyncEnabled` | `#if os(macOS)`; on iOS the display link owns the cadence |
| `CAMetalDrawable.addPresentedHandler` | `#if os(macOS)`; iOS display timing comes from the display link (08-M4) |
| `paramErr` | replaced with `OSStatus(-50)` |

## Verification

| Check | Result |
|---|---|
| `xcodebuild … -sdk iphonesimulator build` | **BUILD SUCCEEDED**, no warnings |
| `xcodebuild` for the Mac app | **BUILD SUCCEEDED** (the guards did not break it) |
| `swift test` in `apple-client-core/` | 72 + 6 tests, 0 failures |

## What is not done

- **The device comparison.** The milestone's rig check is "iPad: same comparison
  vs `AVSampleBufferDisplayLayer`". The simulator build proves it compiles and
  links; it does not prove the picture is right or faster. That needs the iPad.
- **The M1 XCTest on device.** `OynaRenderTests` runs on macOS only; the plan
  wants the same decode-and-check-the-colour test on a device.
- **A/V sync is unmeasured.** Present-on-arrival is the design, but whether
  audio and video stay together over a long session is exactly what the device
  pass has to show.
- **`CAMetalDisplayLink`** (08-M4) is not wired, so there is no vsync telemetry
  on iOS yet.
