# Spike S1 — a private `CGVirtualDisplay` on macOS 27.2

Plan 05, step S1 (go/no-go). Question: can a hand-declared private
`CGVirtualDisplay` give this Mac a screen whose pixel size and scale match a
viewer window, and can the existing ScreenCaptureKit capturer see and capture it?

**Verdict: PARTIAL (go on the measured steps; the person/second-machine steps
are owed).** Creation, `CGGetOnlineDisplayList`, `SCShareableContent`, a real
`SCStream` at the Retina backing size, 16 resizes (p95 601 ms), no leaked
displays over 10 create/destroy cycles, and cleanup after `SIGTERM`/`kill -9`
all passed. The plan's **3840x2160 upper clamp does not activate on this
macOS** (the display never comes online); the largest size verified end to end
is **3584x2016** at 2x. Steps 3 (clicks land on it), 5 (main display, menu
bar/Dock), 6 (sleep/wake, lock) and 7 (login window) were not run, and a truly
headless Mac (no physical display) could not be produced without unplugging
this Mac's monitor.

## Reproduce

```bash
# build (also produces the CLI the commands below use)
bash macos-host/build.sh

# the full S1 suite: create -> list -> capture 5 s -> 16 resizes -> leak cycles -> destroy
./macos-host/.build/release/oyna-host --virtual-display-selftest --seconds 5

# same suite with the plan's second size
./macos-host/.build/release/oyna-host --virtual-display-selftest \
    --virtual-display 1920x1080 --seconds 3

# create and list only
./macos-host/.build/release/oyna-host --virtual-display 2560x1440 --list-displays

# SIGTERM / kill -9 cleanup (display list before, during, after)
./macos-host/.build/release/oyna-host --virtual-display 1920x1080 --port 5999 &
#   <pid>; in another shell:
#   swift -e 'import CoreGraphics; var c: UInt32 = 0; CGGetOnlineDisplayList(0, nil, &c);
#             var ids = [CGDirectDisplayID](repeating: 0, count: Int(c));
#             CGGetOnlineDisplayList(c, &ids, &c); print(ids)'
kill -9 <pid>
```

The `--virtual-display-selftest` command is self-contained: it creates the
display, prints the online lists, captures, resizes, checks for leaks and
destroys it. It needs the Screen Recording grant the host already has.

## Machine and toolchain

| | |
|---|---|
| Mac | Mac mini (Mac16,10), Apple M4, macOS **27.2 (26B123)**, SIP enabled |
| Physical display during the run | MAG 275QF X30, 2560x1440 @ 120 Hz, main |
| Xcode / Swift | Xcode 27.2 (27B52), Apple Swift 6.4.2 (swiftlang-6.4.2.1.9) |
| User session | signed in (`console` owned by `abugeek`); display awake (sleep prevented) |
| Screen Recording (TCC) | already granted to the terminal running `oyna-host`; `--selftest` on the physical display captures |
| VM / model | Mac16,10 (M4), 10-core GPU, unified memory |

The physical display matters: this is **not** a headless Mac today, so the
spike proves the virtual display works *alongside* a monitor at 2560,0
(extended), not that it becomes the only/main display with no monitor.

## What was built

- `macos-host/Sources/OynaHostKit/VirtualDisplay.swift` — the SPI declared by
  hand in one place (`CGVirtualDisplay`, `CGVirtualDisplayDescriptor`,
  `CGVirtualDisplaySettings`, `CGVirtualDisplayMode`), bound with
  `NSClassFromString` + `objc_msgSend` and a selector table checked at startup.
  Public API: `create(width:height:pointsPerPixel:)`, `apply(size:)`,
  `destroy()`, `isOnline`, `displaysOnline()`, `isAvailable`,
  `unavailableReason`. Missing class or selector → `isAvailable == false` and
  the host falls back (the plan's rollback path).
- `macos-host/Sources/OynaHost/VirtualDisplaySelfTest.swift` — the S1 suite.
- `--virtual-display WxH` (hold for the process lifetime; `--selftest` captures
  it), `--virtual-display-scale 1|2` (default 2), `--virtual-display-selftest`
  (full suite). Help text in `HostOptions.usage`.
- `ScreenCapturer.updateSize(width:height:)`, `syncDisplay(id:)` and
  `syncUpdateCaptureSize` so the existing `SCStream` follows a display resize.
- `atexit` + `SIGTERM`/`SIGINT` (`DispatchSourceSignal`) destroy the display;
  `kill -9` runs no code and is measured below.

`pointsPerPixel` is literally points per physical pixel: 0.5 = 2x Retina
(mode `WxH` **points**, backing `2W x 2H`), 1.0 = 1x. The CLI takes the
familiar scale (`--virtual-display-scale 2`) and passes `1/scale`.

## Step 1 — create, list, descriptor

```
$ ./macos-host/.build/release/oyna-host --virtual-display 2560x1440 --list-displays
[01:28:39.438] virtual display: 2560x1440 pt @2x, 5120x2880 px backing, id 126
virtual display display id=2 (main) 2560x1440 pt, 2560x1440 px
virtual display display id=126 2560x1440 pt, 5120x2880 px
display 0: id=2 (main) 2560x1440 pt, 2560x1440 px
display 1: id=126 2560x1440 pt, 2560x1440 px
```

`CGGetOnlineDisplayList` (the `virtual display` lines) and
`SCShareableContent` (`display 1`) both list it. The display is at origin
2560,0: extended to the right of the physical one, not main.

Both plan sizes work at 2x: **2560x1440 → 5120x2880 backing** and
**1920x1080 → 3840x2160 backing**. 1x works too
(`--virtual-display-scale 1`: `1920x1080 pt, 1920x1080 px`).

Descriptor: name `Oyna Virtual Display`, vendor `0x0A6E`, product `0x0001`,
serial `1`, `maxPixelsWide/High` 7680x4320, physical size from 110 ppi.
Settings: one mode `WxH @60 Hz`, `hiDPI = 1` when 2x.

### Size limit (measured, important)

| Logical (2x) | Backing | Result |
|---|---|---|
| 2560x1440 | 5120x2880 | create, list, capture, resize: **works** |
| 3584x2016 | 7168x4032 | resize + non-black frame: **works** (616 ms) |
| 3832x2152 | 7664x4304 | mode accepted, **no frame** (display goes inactive) |
| 3840x2160 | 7680x4320 | create: **never online**; resize: **never active** |

Also measured: a logical width of exactly 3840 with height 800/1440/1600 fails
to activate, while 3832, 3841, 3900 and 3440 do; 3840x1080 at 2x *does* work
as a resize. The safe rule for M1 is therefore **create at a small trusted size
and cap the viewport at 3584x2016** (the plan's 3840x2160 upper clamp is not
available). Sizes above the descriptor limit are refused before WindowServer:

```
$ ./macos-host/.build/release/oyna-host --virtual-display 4096x2304 --list-displays
oyna-host: virtual display: virtual display rejected: 4096x2304 at 2.0x is 8192x4608 px, over 7680x4320
```

## Step 2 — `SCShareableContent` + a real `SCStream`

`--virtual-display-selftest --seconds 5` (2560x1440@2x, 5 s):

```
selftest: online displays before: [2]
selftest: before display id=2 (main) 2560x1440 pt, 2560x1440 px
selftest: created id=237 2560x1440 pt, 5120x2880 px backing
selftest: after create display id=2 (main) 2560x1440 pt, 2560x1440 px
selftest: after create display id=237 2560x1440 pt, backing unknown
selftest: display 237 active=1 bounds=(2560.0, 0.0, 2560.0, 1440.0) modeObject=unavailable (per-process mode cache)
selftest: CGGetOnlineDisplayList after create: [2, 237] — PASS
selftest: SCShareableContent displays: [2, 237] — PASS
[01:39:51.684] display 237: 2560x1440 pt, 2560x1440 px
[01:39:51.834] capture buffer: 5120x2880 format=0x34323076
[01:39:51.868] capture started: 5120x2880 @ 60 fps
selftest: capture 5120x2880 for 5s: frames=40 nonBlack=40 black=0 meanY=132.2 meanLuma=135.2 firstBuffer=5120x2880
selftest: SCStream non-black frames — PASS
```

The capturer's first buffer is **5120x2880** (the Retina backing), not
2560x1440: ScreenCaptureKit sees the real pixel size. `meanY` is the mean
16–235 video-range luma plane sampled sparsely; `meanLuma` is the same mapped
to 0–255. The 1920x1080@2x run gave 38/38 non-black frames at 3840x2160,
meanY 132.1.

## Step 4 — resize timing (`applySettings` → first non-black frame at the new size)

16 switches, 5 s run, created at 2560x1440. The timer starts before
`display.apply(size:)`, includes `SCStream.updateConfiguration`, and stops on
the **first frame at the new buffer size whose mean Y is above video black**
(> 32). That last condition matters: WindowServer often emits an exactly black
frame during the re-flow, and counting it would make the resize look faster
than the user-visible result. Earlier runs that counted any frame reported
"faster" numbers (146–655 ms) with `firstFrameMeanY=16.0` for some sizes — a
false pass.

```
selftest: resize  1 1024x640 pt (2048x1280 px) 175.8 ms, firstFrameMeanY=136.8
selftest: resize  2 1280x720 pt (2560x1440 px) 146.1 ms, firstFrameMeanY=132.1
selftest: resize  3 1440x900 pt (2880x1800 px) 150.9 ms, firstFrameMeanY=136.0
selftest: resize  4 1536x864 pt (3072x1728 px) 166.2 ms, firstFrameMeanY=132.1
selftest: resize  5 1600x900 pt (3200x1800 px) 416.8 ms, firstFrameMeanY=132.1
selftest: resize  6 1728x1080 pt (3456x2160 px) 199.9 ms, firstFrameMeanY=136.4
selftest: resize  7 1920x1080 pt (3840x2160 px) 178.2 ms, firstFrameMeanY=132.1
selftest: resize  8 1920x1200 pt (3840x2400 px) 234.7 ms, firstFrameMeanY=136.6
selftest: resize  9 2048x1152 pt (4096x2304 px) 251.4 ms, firstFrameMeanY=132.2
selftest: resize 10 2304x1296 pt (4608x2592 px) 302.1 ms, firstFrameMeanY=132.2
selftest: resize 11 2560x1440 pt (5120x2880 px) 446.4 ms, firstFrameMeanY=132.2
selftest: resize 12 2560x1600 pt (5120x3200 px) 440.4 ms, firstFrameMeanY=136.7
selftest: resize 13 3072x1728 pt (6144x3456 px) 502.7 ms, firstFrameMeanY=132.2
selftest: resize 14 3200x1800 pt (6400x3600 px) 565.4 ms, firstFrameMeanY=132.2
selftest: resize 15 3328x1872 pt (6656x3744 px) 600.8 ms, firstFrameMeanY=132.2
selftest: resize 16 3584x2016 pt (7168x4032 px) 573.4 ms, firstFrameMeanY=132.2
selftest: resize switches=16 timeouts=0 min=146.1ms median=251.4ms p95=600.8ms max=600.8ms
selftest: resize apply-to-first-frame p95 <= 1000 ms — PASS
```

The second run (created at 1920x1080@2x) gave 16/16 with 165.7–719.6 ms,
median 384.3 ms, **p95 719.6 ms**, 0 timeouts. Both are below the 1 s target.
Note the p95 estimator (`ceil(0.95 n)`) equals the max at n=16, so the honest
headline is "max 601 ms over 16 switches", not a smooth percentile.

No memory-growth measurement was made (the suite checks displays, not RSS);
that number is owed for M1.

## Step 5b — no leaked displays after repeated create/destroy

Same run:

```
selftest: online displays after destroy: [2] — PASS
selftest: create/destroy 10 cycles: leaked=[] — PASS
selftest: online displays at end: [2]
```

Ten `VirtualDisplay` objects were created and destroyed inside one process
(0.26 s apart); after each cycle `CGGetOnlineDisplayList` was exactly the
baseline `[2]`.

## Step 8 — destroy on exit, including `kill -9`

Held display, server mode, `kill -9`:

```
online 2: id=2* 2560x1440pt 2560x1440px, id=100 1920x1080pt 3840x2160px
after kill -9:
online 1: id=2* 2560x1440pt 2560x1440px
```

`kill -9` while an `SCStream` is capturing that display:

```
online 2: id=2* 2560x1440pt 2560x1440px, id=102 1920x1080pt 3840x2160px
after kill -9 during capture:
online 1: id=2* 2560x1440pt 2560x1440px
```

**The display dies with the process even with `SIGKILL`.** No code runs; the
WindowServer connection closes and removes it. The atexit and signal handlers
are therefore a *clean shutdown* nicety, not the safety mechanism:

```
[01:24:06.770] signal 15: destroying the virtual display
after SIGTERM: online 1: id=2* ...
```

## Owed, not claimed

| Plan step | Why it is owed |
|---|---|
| 3 `CGEventPost` clicks land at the right place | Needs an app window on the virtual display and either a person or a probe that can report a hit. Global-coordinate injection itself is already proven by the existing input backend; this step is about placement, which is M1 work. |
| 5 make it main (`CGConfigureDisplayOrigin` 0,0 / mirror) and watch the menu bar/Dock | Moving the menu bar and Dock is visible and needs a person to confirm; also touches the saved layout. |
| 6 sleep/wake and screen lock with the display present | Needs a person at the Mac to wake it and unlock. |
| 7 login window | Plan 02 S2 needs a sign-out. |
| Real headless Mac (no monitor) | This Mac has a monitor attached; the virtual display was verified as an *extended* display at 2560,0, not as the only/main display. Unplugging needs a person (and the machine is in use). |
| Resize driven by the Windows viewer | No Windows viewer sends `VIEWPORT` yet (M2/M3). The resize path was driven by the selftest on the host. |
| RSS/memory growth over 50 cycles | Not instrumented in this spike; only display leaks were measured. |

## Hazards and judgement calls

- **Private SPI stability.** Classes exist on macOS 27.2 and every selector the
  binding uses is checked with `class_getInstanceMethod` at first use; any
  missing piece sets `isAvailable == false` and the host can fall back. This is
  still private API: it can break in any update, it is Developer ID only (not
  the App Store), and the flag stays off by default.
- **Entitlements/TCC.** Creating the display needs no entitlement and no TCC;
  it is a WindowServer client conversation. *Capturing* it needs the same
  Screen Recording grant as any display. No new TCC prompt appeared during the
  runs.
- **`applySettings:` lies about clamped modes.** A mode above the descriptor's
  max returns `YES` and silently becomes 1920x1080. `apply(size:)` therefore
  reads the live size back with `CGDisplayBounds` and throws
  `notApplied(expected:actual:)` if it did not change. It also requires
  `CGDisplayIsActive` (a display can report the requested bounds while
  inactive) and throws `notActive(size)` otherwise.
- **Large modes can fail activation; 3840x2160 is the plan's casualty.** A
  3840-wide mode with height ≥ 1440 goes online with a mode but
  `CGDisplayIsActive` stays 0; on resize the mode is accepted and the display
  then disappears from ScreenCaptureKit ("Failed to find any displays or
  windows to capture"). 3584x2016@2x (7168x4032) is the largest verified size;
  3832x2152 and 3840x2160 fail. M1 should cap the viewport at 3584x2016, or
  create at a small size and resize only within the verified band.
- **The CoreGraphics mode cache is primed by the first mode query.** If the
  process calls `CGDisplayCopyDisplayMode`/`CGDisplayCopyAllDisplayModes`
  *before* the virtual display exists, the new display never gets an enumerable
  mode in that process: `CGDisplayCopyDisplayMode` returns `nil` and
  `CGDisplayCopyAllDisplayModes` returns `nil` for the rest of the run, while
  `CGGetOnlineDisplayList`, `CGDisplayBounds`, `CGDisplayPixelsWide/High`,
  `CGDisplayIsActive` and ScreenCaptureKit are all correct. This is why the
  selftest prints `modeObject=unavailable` after its `before` listing, and why
  `backingSize` is computed from the requested size and `pointsPerPixel`
  instead of read from the mode. **For M1: create the virtual display before
  enumerating modes, or do not depend on the mode API for it.**
  `matchDisplayRefresh` will log "cannot enumerate modes" for the virtual
  display; that is harmless because the display is created at 60 Hz.
- **`CGDisplayPixelsWide` returns points, not backing pixels**, for a virtual
  display (2560, not 5120). `fitSize` uses it, so the existing "native size"
  logic would capture 1x. The S1 selftest and any M1 capture must use the
  backing size (2x when `pointsPerPixel == 0.5`).
- **`hiDPI` readback is not trustworthy.** Setting it to 1 reads back as 2;
  the real check is the captured buffer size (5120x2880), which confirms 2x.
- **Resize frames can be black.** The first buffer after a mode switch is
  sometimes exactly video black (Y=16) while WindowServer re-flows. Counting it
  as "the new size on screen" overstates responsiveness; the suite waits for a
  non-black frame (mean Y > 32) and reports that number.
- **Back-to-back creation in separate processes can trap.** During early
  probing, creating and destroying displays in a tight shell loop produced
  `EXC_BREAKPOINT`/`SIGTRAP` in the client; a 0.26 s gap (and the poll-until-
  online loop) made 10 in-process cycles clean. The host creates one display
  per run, so this is a rig-harness caveat, not a shipping path.
- **Instrumentation choice.** `--virtual-display 2560x1440 --selftest --seconds
  N` is the "create → list → capture → report → destroy" smoke test; the full
  measurement suite is `--virtual-display-selftest`. Holding the display for
  the process lifetime (`--virtual-display ... --port N`) is what made the
  `kill -9` test meaningful.

## Gate output (this branch)

```
$ cargo fmt --all -- --check                      # exit 0
$ cargo test --workspace --exclude oyna-tauri --exclude oyna-e2e-tests
    all suites ok; 0 failed (largest: 145, 122, 83, 71, 39, 38, 29, 22,
    13, 13, 12, 9, 8, 7, 6, 4×4, 3×2, 2×2, 1×3, and 21 doc-test suites of 0)
$ cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings
    Finished `dev` profile ... (no warnings)
$ swift test --package-path macos-host
    Executed 58 tests, with 1 test skipped and 0 failures
      (the skipped one is the opt-in live display test:
       OYNA_VIRTUAL_DISPLAY_TEST=1 swift test --filter VirtualDisplayLive)
$ bash macos-host/App/build.sh
    ** BUILD SUCCEEDED **  (unsigned, as allowed)
```

The opt-in live test also passes when asked:

```
$ OYNA_VIRTUAL_DISPLAY_TEST=1 swift test --filter VirtualDisplayTests
    Executed 6 tests, with 0 failures (0 unexpected) in 0.420 s
```

## Files

New:
- `macos-host/Sources/OynaHostKit/VirtualDisplay.swift` — SPI + `VirtualDisplay`.
- `macos-host/Sources/OynaHost/VirtualDisplaySelfTest.swift` — S1 suite.
- `macos-host/Tests/OynaHostKitTests/VirtualDisplayTests.swift` — parsing,
  availability shape, and the env-gated live create/resize/destroy test.

Modified:
- `macos-host/Sources/OynaHostKit/HostOptions.swift` — three flags + usage.
- `macos-host/Sources/OynaHostKit/Capturer.swift` — `updateSize`.
- `macos-host/Sources/OynaHostKit/SyncBridge.swift` — by-id display lookup and
  sync capture resize.
- `macos-host/Sources/OynaHost/main.swift` — virtual-display mode, cleanup,
  selftest dispatch, selftest capture on the virtual display.
- `macos-host/Tests/OynaHostKitTests/HostOptionsTests.swift` — flag tests.
