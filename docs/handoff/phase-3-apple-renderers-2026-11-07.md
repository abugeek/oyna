# Phase 3 handoff — the Apple renderers and input-to-photon

*Session of 2026-11-07. Branch `phase-3-foundations`, base `c4d5038a`, head
`439cd940`. Eight commits, five milestones.*

This is the record of one working session. It says what landed, what it cost,
what is still owed, and the traps that cost time — so the next session does not
pay for them again.

## What landed

| Milestone | Commit | Record |
|---|---|---|
| 09-M1 `OynaRender` | `e4415ba1` | [oyna-render](phase-3-oyna-render-2026-11-07.md) |
| 14-M7 input-to-photon | `e2a1b2ec` | [input-to-photon](phase-3-input-to-photon-2026-11-07.md) |
| rig results for both | `9a9928a9` | — |
| `OynaRender` as a product | `7d8d6620` | — |
| the Mac app links at all | `fdfb161b` | — |
| 09-M2 Mac viewer | `b358985d` | [mac viewer](phase-3-mac-viewer-oyna-render-2026-11-07.md) |
| 09-M3 iOS viewer | `c561a891` | [ios viewer](phase-3-ios-oyna-render-2026-11-07.md) |
| 08-M4 Apple 120 Hz | `439cd940` | [apple 120hz](phase-3-apple-120hz-2026-11-07.md) |

The through-line: the Apple viewers stopped copying every frame through the CPU
and started drawing the decoder's own surface, and the host started telling the
viewer which input each frame contains so latency can be measured without a
camera.

## The state of the tree

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean (Mac, excluding `oyna-tauri` and `oyna-windows-host`) |
| `cargo test --workspace` | 1158 passed, 0 failed |
| `swift test` in `apple-client-core/` | 72 + 13 passed, 0 failed |
| `xcodebuild` Mac app | BUILD SUCCEEDED, launches and quits |
| `xcodebuild` iOS app (simulator) | BUILD SUCCEEDED, no warnings |
| rig `win-pc` clippy + tests | exit 0, 1141 passed, 0 failed (at `e2a1b2ec`) |
| rig `win-pc` master | still `c4d5038a` |

The rig run covers `e2a1b2ec`. Every commit after it is Swift or docs, so it
still holds — but the next Rust change needs a fresh rig run.

## The five things that cost the most time

### 1. The Mac app had never linked

The summary carried forward said the app "does not resolve its package
dependency". It resolved fine. It failed to **link**, with 38 duplicate symbols,
because it pulled four copies of the same Rust code:

- `liboyna_transport.a` through `-loyna_transport` in `project.yml`
- `oyna-transport` and `oyna-protocol` again inside each of the three FFI
  staticlibs (`core-ffi`, `viewer-ffi`, `host-ffi`)

`swiftc -typecheck` hid it for months because it never links. **Lesson: a
typecheck is not a build.**

The fix is one merged archive, `target/release/liboyna_apple.a`, built by
`macos-host/build.sh`. Two details matter:

- `libtool -static` alone is **not** enough. It concatenates the members, so the
  linker still pulls two copies of the same object. The script extracts each
  archive and copies the objects into one directory with `cp -n`, which
  collapses the duplicates by name — they are byte-identical, only the archive
  index differs. 1511 members become 541 objects.
- The archive must be declared **exactly once**. `OynaHostFfi` gets it
  transitively from `OynaStreamCore`; the same archive twice on the link line
  makes the linker pull every member twice, which is the same error wearing a
  different hat.

### 2. SwiftPM cannot compile `.metal` without an optional Xcode component

`error: cannot execute tool 'metal' due to missing Metal Toolchain`. The Metal
toolchain is an optional download, and without it the whole package fails to
build. The runtime compiler in the Metal framework ships with the OS, so the
shader is a source string compiled at `device.makeLibrary(source:)` — tens of
milliseconds, once per session. Do not "fix" this back to a `.metal` file.

### 3. `INFOPLIST_KEY_` only covers keys Xcode knows

`INFOPLIST_KEY_CADisableMinimumFrameDurationOnPhone` builds fine and is silently
absent from the app. Without it a phone caps the display link at 60 Hz whatever
range it asks for, so the 120 Hz work would have looked done and done nothing.
It has to go in the plist, which this project generates from `project.yml`'s
`info.properties`. **Verify by reading the built app, not the source:**

```
/usr/libexec/PlistBuddy -c "Print :CADisableMinimumFrameDurationOnPhone" \
  .build/Build/Products/Debug-iphonesimulator/Oyna.app/Info.plist
```

### 4. The OYN2 header had a latent inconsistency

`parse` inferred the send-time field from `header_len >= 48` while `write_into`
set `SEND_TIME` from the field. With one optional field the two agreed by
accident. Adding the input sequence made a 48-byte header ambiguous. The flags
are now authoritative and `header_len` is only the total, so a reader that does
not know a field exists still skips it correctly.

### 5. Fixtures lie about colour

`ffmpeg`'s `color=green` is X11 `#008000`, not pure green — the first fixture
decoded to `(0, 127, 0)` and the test caught it. Use explicit hex. And tag the
fixtures BT.709 (`-colorspace bt709`), because the shader reads the matrix from
the stream and an untagged stream defaults to BT.601.

## Decisions worth not re-litigating

- **The colour matrix comes from the stream.** Hardcoding BT.709 renders a 720p
  BT.601 stream visibly wrong. `VideoDecoder` reads
  `kCMFormatDescriptionExtension_YCbCrMatrix`; the shader takes the 3×3 as a
  uniform; untagged streams default to BT.601.
- **The display link does not draw and does not gate a frame.** Presentation is
  on arrival, latest wins (R6). The link exists to state the cadence and measure
  what the display did.
- **The frame-rate range is fixed, not adaptive.** The stream has one rate and
  the panel should match it. A rate the panel cannot reach is clamped *and
  reported*, so the shell can say "limited to 60 fps by this display".
- **Audio is the clock on iOS.** Dropping `AVSampleBufferRenderSynchronizer` means
  video no longer follows a shared PTS timeline. `PlaybackClock` anchors the
  audio player nodes and video follows on arrival.
- **`VideoDecoder` stayed on iOS.** It carries the keyframe gate, the warm-up
  measurement and the AV1 path, none of which `OynaRender` has. Only presentation
  moved, and `MetalPresenter.present` already took a `CVPixelBuffer`.
- **AV1 is still on the `CGImage` path on both Apple viewers.** `OynaRender`
  builds its format from Annex-B parameter sets; AV1 carries a sequence header.
- **The input tag is in the OYN2 header, not OYN1.** Game mode is UDP; tagging
  the TCP path would measure the wrong thing.
- **The host tags the highest sequence it actually applied**, not the highest it
  received. An event held behind a gap is not applied and must not tag a frame.

## What is owed, and what it needs

### Needs the owner and hardware

| Item | Needs |
|---|---|
| 09-M2 p95 vs the `CGImage` baseline | rig streaming to this Mac at 1440p60/120 |
| 09-M3 iPad comparison | the iPad, a 120 fps stream |
| 09-M3 A/V sync over a long session | the iPad — this is the one I would check first, because video is no longer scheduled |
| 08-M4 present-gap p99 ≤ 12.5 ms | the iPad |
| 08-M4 Mac ProMotion path | a ProMotion Mac (none here) |
| 14-M7 ±3 ms vs camera | a high-speed camera and a live game |
| 08-M2 1080p240 / 1440p144 sustained | the rig |
| 09-M6 Windows D3D11VA | the rig |
| 11-M1/M2/M3 driver work | Secure Boot off, or the EV certificate |
| 01-M4 WinUI scan sheet | an `oyna-win-ffi` ABI bump, then a phone camera |

### Unblocked, code only

- **09-M4** — the Option B experiment (`CALayer.contents = IOSurface`, no GPU
  pass). The plan wants it kept only if it wins; it needs a setting and a
  measurement.
- **`OYNA_APPLE_RENDERER=legacy`** — the plan wants the old path behind a switch
  until plan 13 signs off. There is no switch today; the old path survives only
  for AV1. Worth adding *before* the 09-M2 comparison so both numbers come from
  one build.
- **08-M4 screen changes** — the range is set at stream configure time, so a
  session dragged from a 120 Hz panel to a 60 Hz one keeps asking for 120.
- **14-M8** — per-game memory (a local table keyed by executable hash, viewer
  and network type).
- **14-M2** — pick up and play on all viewers.
- **09-M5** — the Android NDK decoder. Large; wants a fresh start.
- **No shell reads `input_to_photon()` yet.** The WinUI, Mac, iPad and Android
  stats overlays do not call it.
- **No shell calls `auto_relative` or `report_display` yet** (07-M6, 08-M1).

## Recipes

### Rig verification

```bash
git bundle create /tmp/oyna-p3.bundle c4d5038a..HEAD
scp /tmp/oyna-p3.bundle win-pc:D:/tmp/oyna-p3.bundle
ssh win-pc "cd D:/projects/rust/oyna; git worktree add --detach D:/tmp/oyna-verify"
ssh win-pc "cd D:/tmp/oyna-verify; git fetch D:/tmp/oyna-p3.bundle HEAD; git reset --hard FETCH_HEAD"
ssh win-pc "cd D:/tmp/oyna-verify; cargo clippy --workspace --all-targets --exclude oyna-tauri -- -D warnings"
ssh win-pc "cd D:/tmp/oyna-verify; cargo test --workspace --exclude oyna-tauri"
ssh win-pc "cd D:/projects/rust/oyna; git worktree remove --force D:/tmp/oyna-verify"
```

PowerShell needs `;` not `&&`. Redirect with `*> D:/tmp/x.log` then
`Select-String`; a stale file handle from a timed-out SSH blocks reuse, so use a
new filename. `cargo clippy --workspace` fails on the rig because `oyna-tauri`'s
build script needs a sidecar binary — always `--exclude oyna-tauri` there.

### The Mac app

```bash
cd macos-host && ./build.sh          # Rust slices, merged archive, SwiftPM
cd App && ./build.sh                 # xcodegen, xcodebuild, codesign
```

`App/build.sh` needs `xcodegen` (`brew install xcodegen`). The project is
generated from `project.yml` — never edit `.pbxproj` by hand.

### The iOS app

```bash
cd ios-client && ./build.sh          # Rust slices for iOS, xcodegen, xcodebuild
```

`build-transport.sh` builds three Rust targets and lipos the simulator slices.

### Regenerating the UniFFI bindings

`macos-host/build.sh` does it. The generated sources are gitignored, so a fresh
clone must run it before SwiftPM will load the package.

## Where to start next

1. Read [PROGRESS.md](../plans/phase-3/PROGRESS.md) — it is current as of
   `439cd940`.
2. Read [the hardware pass](../verification/phase-3-hardware-pass-2026-11-07.md)
   for what to test in order when the owner is at the machines.
3. If the owner is present: the 09-M3 A/V sync check is the highest-value
   unknown, because it is the one place this session changed behaviour rather
   than just performance.
4. If not: `OYNA_APPLE_RENDERER=legacy` first (it unblocks the 09-M2
   comparison), then 09-M4.
