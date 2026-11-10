# 09-M2 — The Mac session window on `OynaRender`

Date: 2026-11-07. Plan: [09-native-renderers](../../plans/phase-3/09-native-renderers.md).
Milestone: M2 — "Mac session window on `OynaRender`".

## What changed

`ViewerRenderer` used to decode with `VTDecompressionSession` and then call
`VTCreateCGImageFromCVPixelBuffer` for every frame, handing a `CGImage` to the
layer. That is a full copy of the picture, a colour conversion on the CPU and a
texture upload, per frame.

H.264 and HEVC now go through `OynaRender` (09-M1): the decoder's own
IOSurface is wrapped as two `CVMetalTexture`s and drawn by one Metal pass. No
copy between decode and present.

AV1 still takes the old route. `OynaRender` builds its format from Annex-B
parameter sets and AV1 carries a sequence header instead, so it needs a
different format builder; that is not this milestone.

## The layer arrangement

The view's layer stays a plain `CALayer` and the `CAMetalLayer` is a sublayer of
it. That is what lets the AV1 path keep setting `contents` on the parent: a
`CAMetalLayer` cannot also hold a `CGImage`. Whichever path is active hides the
other.

`contentsGravity = .resizeAspect` on the Metal layer, with `drawableSize` set to
the stream's own size, so a 1440p stream in a 1080p window is letterboxed rather
than stretched. `layout(in:)` disables implicit animations while resizing the
sublayer — otherwise the picture lags the window during a drag.

## Counters

The two-second log line now reports what `OynaRender` measures:

```
viewer: frames=… keyframes=… dropped=… decode p95=…ms present p95=…ms
```

`decode` is submit-to-picture and `present` is submit-to-commit. The
compositor's own display time is in `RenderCounters.displayMilliseconds` but is
not logged yet: it arrives on another thread and the log line is written from
the decode queue.

## The link fix this needed

The app had never linked. It pulled four copies of the same Rust code —
`liboyna_transport.a` through `-loyna_transport`, and `oyna-transport` and
`oyna-protocol` again inside each of the three FFI staticlibs — so the linker
reported 38 duplicate symbols. `swiftc -typecheck` hid this because it never
links.

`macos-host/build.sh` now merges the three FFI archives into one
`liboyna_apple.a`. `libtool -static` alone is not enough: it concatenates the
members, so the linker still pulls two copies of the same object. Extracting
each archive and copying the objects into one directory with `cp -n` collapses
the duplicates by name — they are byte-identical, only the archive index
differs — and `libtool` builds one archive from the unique set. 1511 members
become 541 objects.

The archive is declared exactly once. `OynaHostFfi` gets it transitively from
`OynaStreamCore`; the same archive twice on the link line makes the linker pull
every member twice, which is the same error in a different disguise.

## Verification

| Check | Result |
|---|---|
| `xcodebuild … build` | **BUILD SUCCEEDED** — the first time the app has linked |
| `Oyna.app` launch | starts and stays running; quit cleanly |
| `swift build` in `macos-host/` | clean |
| `swift test` in `apple-client-core/` | 72 + 6 tests, 0 failures |
| `swiftc -typecheck` over `HostApp` | clean (no warnings) |

## What is not done

- **The measurement the milestone asks for.** "Mac viewer ← PC at 1440p60/120:
  decode→present p95 vs the `CGImage` baseline" needs the rig streaming to this
  Mac. The counters are in place and logged; the numbers are not taken.
- **AV1 is still on the `CGImage` path.** `OynaRender` needs an AV1 format
  builder before it can take it.
- **`OYNA_APPLE_RENDERER=legacy`** — the plan wants the old path kept behind a
  switch until plan 13 signs off. There is no switch: the old path survives only
  for AV1. Adding one is worth doing before the comparison, so the baseline can
  be measured from the same build.
