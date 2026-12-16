# 09-M1 — `OynaRender`: decode and present on Metal

Date: 2026-11-07. Plan: [09-native-renderers](../../plans/phase-3/09-native-renderers.md).
Milestone: M1 — "`OynaRender` Swift module: decode + present option A, counters".

## What this replaces

The Mac viewer decodes with `VTDecompressionSession` and then calls
`VTCreateCGImageFromCVPixelBuffer` for every frame, handing a `CGImage` to the
layer (`macos-host/App/Sources/HostApp/ViewerRenderer.swift`). That is a CPU-side
image per frame: a full copy of the picture, a colour conversion on the CPU, and
a texture upload. It caps the frame rate well below what the panel can show and
it burns battery on the iPad.

`OynaRender` keeps the decoder's own IOSurface and draws it. Nothing is copied.

## The module

`apple-client-core/Sources/OynaRender`, a SwiftPM target that depends on
`OynaStreamCore` and links `CoreVideo`, `Metal`, `QuartzCore` and `VideoToolbox`.
It is separate from `OynaStreamCore` so the identity and pairing code does not
drag Metal into a process that never draws a frame.

| File | Role |
|---|---|
| `VideoDecoder.swift` | `VTDecompressionSession` wrapper; builds the format from a keyframe's parameter sets, requests `420v` IOSurface-backed Metal-compatible output, decodes synchronously |
| `MetalPresenter.swift` | `CVMetalTextureCache` + one render pass; `attach(_ layer:)` configures a `CAMetalLayer` |
| `YUVShaders.swift` | the YUV→RGB pass, as a source string |
| `RenderCounters.swift` | frames, keyframes, dropped, decode/present/display, p95 over a rolling window |
| `OynaRenderer.swift` | the facade: `configure`, `attach`, `push`, `counters` |

### The shader is a source string, not a `.metal` file

SwiftPM does compile `.metal` sources — but only when Xcode's Metal toolchain
component is installed. It is an optional download, and without it the whole
package fails to build:

```
error: cannot execute tool 'metal' due to missing Metal Toolchain;
       use: xcodebuild -downloadComponent MetalToolchain
```

The runtime compiler in the Metal framework ships with the OS, so
`device.makeLibrary(source:options:)` builds everywhere and behaves identically
on macOS and iOS. The cost is one compile per renderer — tens of milliseconds,
once per session. Verified on this machine, which does not have the component.

### The colour matrix comes from the stream

The first version hardcoded BT.709. That is wrong for a 720p stream, which is
usually BT.601, and the result is a visibly wrong picture. `VideoDecoder` now
reads `kCMFormatDescriptionExtension_YCbCrMatrix` from the format description and
`MetalPresenter` uploads the matching 3×3 as a fragment uniform. Untagged streams
default to BT.601, which is the more likely case for one.

Both presets are the video-range form — luma 16..235, chroma 16..240 — because
that is what `420v` gives us.

### Presentation

`CAMetalLayer` with `framebufferOnly`, `maximumDrawableCount = 2`,
`displaySyncEnabled = false` and `allowsNextDrawableTimeout = false`. Two
drawables is the smallest pool that lets one frame be on screen while the next is
drawn; a third only adds latency. Sync is off because presentation happens on
arrival and the latest frame wins — the display link is for telemetry, not for
pacing. A frame that finds no drawable is counted as dropped, which is the normal
way to lose a frame when the compositor has not caught up.

`displayMilliseconds` comes from the drawable's presented handler, so it is the
compositor's own answer to "when did this reach the screen" rather than a guess.

## Tests

`apple-client-core/Tests/OynaRenderTests`, six tests, all passing.

The two that matter decode a recorded clip, draw it into an offscreen
`MTLTexture`, read the centre pixel back and check the colour. That single
assertion covers the parameter-set parsing, the decompression session, the `420v`
output request, the plane order, the texture cache and the YUV→RGB matrix — a
wrong matrix, swapped planes or a missing IOSurface all show up as the wrong
colour.

| Test | Asserts |
|---|---|
| `testH264ClipDecodesToRed` | `red.h264` → red channel > 200, others < 60 |
| `testHEVCClipDecodesToGreen` | `green.hevc` → green channel > 200, others < 60 |
| `testCountersCountEveryFrame` | 10 frames, 1 keyframe, 0 dropped, decode time > 0, display time 0 offscreen |
| `testFrameBeforeKeyframeIsDropped` | an inter frame with no parameter sets is dropped, not guessed at |
| `testPercentileIsNearestRank` | p95 is an observed sample, not an interpolation |
| `testWindowKeepsOnlyTheRecentSamples` | the window holds 120 samples and the p95 follows |

Fixtures are 320×240, 10 frames, 10 fps, solid colour, BT.709-tagged, one IDR:

```
ffmpeg -f lavfi -i color=c=0xFF0000:s=320x240:r=10 -frames:v 10 \
  -c:v libx264 -profile:v baseline -pix_fmt yuv420p \
  -colorspace bt709 -color_primaries bt709 -color_trc bt709 \
  -x264-params "keyint=10:min-keyint=10:scenecut=0:repeat-headers=1" \
  -bsf:v h264_mp4toannexb -f h264 red.h264
```

`color=green` is X11 `#008000`, not pure green — the first fixture decoded to
`(0, 127, 0)` and the test caught it. The fixtures use explicit hex.

## Verification

| Check | Result |
|---|---|
| `swift build --target OynaRender` | clean |
| `swift test --filter OynaRenderTests` | 6 tests, 0 failures |
| `swift test` (whole package) | 72 + 6 tests, 0 failures |
| `swift build` in `macos-host/` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` (rig `win-pc`) | exit 0 |
| `cargo test --workspace` (rig `win-pc`) | 1141 tests, 0 failures |

The rig run covers the Rust side of the same commit; `OynaRender` itself is
Swift and is only built on the Mac.

## What is not done

- **09-M2**: the Mac session window still uses `ViewerRenderer`'s `CGImage` path.
  `OynaRender` is not wired into the app yet, so there is no before/after
  measurement against the baseline. That is the next milestone and it needs the
  Mac viewer talking to the rig.
- **09-M3**: iOS is not on it either.
- **10-bit**: `x420` output and the BT.2020 matrix are plan 10.
- **The input path is still a `Data` copy.** R4 wants the reassembler's pooled
  buffer wrapped as a `CMBlockBuffer` with a custom block source. `AnnexB` still
  copies into a fresh block buffer.
