# 05 — Virtual display that follows the viewer window

Decision: D4 in the [design](../../design/phase-1-mac-mini-from-windows.md).
Dependencies: S1; plan 09 M5 (Rust Mac host); 03-M1 (protocol) for M2; 03-M7 for M3.
Approved by the owner: private `CGVirtualDisplay`, flag-gated, Developer ID only.

## Goal

On a headless Mac, the host creates a display whose pixel size and scale match
the viewer's session window, and changes it when the window is resized, so
text is 1:1 and nothing is scaled.

**User-visible outcome:** resize the Windows session window and, about a
second later, the Mac desktop re-flows to the new size at Retina sharpness.

**Non-goals:** several virtual displays / several host monitors onto several viewer monitors (later);
HDR; arranging virtual displays relative to physical ones beyond "main" vs
"extended"; Mac App Store; virtual display at the login window unless S1 shows
it works for free.

## Current state (verified)

- No `CGVirtualDisplay` or other display creation code anywhere in the repo.
- `macos-host/Sources/OrchardPaneHost/DisplayMode.swift`: lists modes with
  `CGDisplayCopyAllDisplayModes` and switches with
  `CGBeginDisplayConfiguration` / `CGConfigureDisplayWithDisplayMode`
  (line ~87), used today only to match refresh rate (`--match-refresh`).
- Display selection exists: control command 22 `selectDisplay`, capabilities
  JSON `displays` list (`Server.swift` `availableDisplayList`, `sendCapabilities`).
- `Capturer.swift` builds an `SCStream` for one `SCDisplay`; resolution change
  path exists (`reconfigureResolution(percent:)`, `Server.swift:1183`).
- Viewer hello carries `width`/`height` (OPV1 hello), fixed for the session.

## Feasibility (D4)

| API | Creates a display? | Notes |
|---|---|---|
| ScreenCaptureKit | No | Captures only |
| CoreGraphics public | No | Configures existing displays' modes |
| DriverKit | No | No display/framebuffer driver family on macOS |
| Kernel extension | Yes, but | Unsigned kexts are out; signed kexts need Apple approval and reduced security — excluded |
| `CGVirtualDisplay` (private SPI in CoreGraphics, macOS 11+) | Yes | Used by DeskPad, BetterDisplay; declared by hand with an Objective-C header; not allowed in the Mac App Store; can break in any macOS update |

Recommendation: use `CGVirtualDisplay` in the Developer ID host only, behind
`--virtual-display` / "Match viewer window", default off until S1 and the rig
pass. The fallback ships Phase 1 regardless.

### Spike S1 (go/no-go, 2 days)

On the Mac mini (macOS 27.2, M4), with and without an HDMI dummy plug:

1. Create a virtual display (descriptor: name, vendor/product ids, max
   7680×4320, `hiDPI = 1`), apply settings with modes for 2560×1440@2x
   (5120×2880 backing) and 1920×1080@2x.
2. `SCShareableContent` lists it; an `SCStream` captures non-black frames.
3. `CGEventPost` clicks land at the right place on it.
4. Resize 50 times between random sizes; time from `applySettings` to the first
   captured frame at the new size (target ≤ 1 s p95); no growth in memory or
   leaked displays (`CGGetOnlineDisplayList`).
5. Make it the main display (`CGConfigureDisplayOrigin` to 0,0 / mirror the
   physical one) and check the menu bar and Dock move.
6. Sleep/wake and screen lock with it present.
7. At the login window from the 02 helper (stretch).
8. Destroy on process exit (including `kill -9`): the display must disappear.

Pass = 1–6 and 8. Record in `docs/verification/phase-1-spike-virtual-display.md`.

## Design (if S1 passes)

### Host

- `crates/host-macos/src/virtual_display.rs`: owns one `CGVirtualDisplay`;
  `create(size, scale, refresh)`, `resize(size, scale)`, `destroy()`. The
  private classes are declared by hand with `objc2` (`extern_class!`) and looked
  up at runtime (`AnyClass::get`), so a missing class fails closed. A
  `VirtualDisplay` trait in `crates/host` keeps the engine platform-neutral.
- Lifecycle: created when a session that negotiated `viewport` starts and no
  other session uses it; destroyed 10 s after the last session ends (avoids
  churn on reconnect); destroyed on app quit and on `SIGTERM`.
- **Placement, both modes supported (owner decision):** with no physical
  display online, the virtual display is the main display. With a physical
  display attached:
  - **Mirror (default):** the physical display mirrors the virtual one
    (`CGConfigureDisplayMirrorOfDisplay`), so the Mac's own monitor shows the
    same desktop at the viewer's size.
  - **Extend:** the virtual display is an extra screen placed to the right of
    the main display (`CGConfigureDisplayOrigin`); the session shows only it.
    The Mac's menu bar stays on its main display.
  - Switched live from the session pill ("Mirror / Extend"); the host applies it
    in one `CGBeginDisplayConfiguration` transaction, sends a keyframe and a
    capabilities update. The last choice is remembered per viewer device
    (by public key) in the host's settings.
  - The original arrangement and mirroring state are saved before the first
    change and restored when the virtual display is destroyed.
- Capture switches to the virtual display's `SCDisplay`; input maps to its
  global origin (already handled per selected display).
- Resize: debounce 300 ms after the last viewport message, clamp to
  1024×640 … 3840×2160 logical, round to multiples of 8 px; apply, restart the
  `SCStream` configuration (`updateConfiguration`), recreate the encoder at the
  new size, send a keyframe and a capabilities update.

### Protocol (versioned, additive)

- Capability: host adds `"viewport": {"version": 1, "min": [1024, 640], "max": [3840, 2160]}`
  to the capabilities JSON only when the feature is on.
- Capability object also lists `"modes": ["mirror", "extend"]` when a
  physical display is online.
- New OPV1 packet type **26 `VIEWPORT`** (viewer → host), defined in
  `crates/protocol`: `width_px u16, height_px u16, scale_percent u16, flags u8, refresh_mhz u32`
  (viewer display refresh in millihertz, used for refresh matching, plan 11 D)
  (bit 0 = final after resize, bit 1 = full screen, bit 2 = extend instead of mirror). Sent only after the
  capability; at most 4 per second; hosts without the capability never see it.
- Parsed in `crates/protocol::viewport` and handled by the Rust engine
  (`crates/host`), which calls the `VirtualDisplay` backend. The Swift host
  never sees it (frozen; it never advertises `viewport`).
- The host answers with the new stream size through the existing capabilities
  update + keyframe; the viewer's decoder already handles a size change on a keyframe.

### Viewer

- `crates/viewer`: `SessionHandle::set_viewport(w, h, scale, flags)`.
- WinUI session window: on `SizeChanged`/DPI change, send viewport (debounced
  150 ms, final flag on pointer release of the resize). While waiting, scale the
  last frame (plan 04); never letterbox flashes.
- Tauri: no change in Phase 1 (does not send viewport, keeps today's behaviour).

### Fallback (always shipped)

`--fit-mode`: when a viewport arrives and no virtual display exists, pick the
physical (or dummy-plug) display mode closest to the requested logical size
with HiDPI preferred, using the existing `DisplayMode.swift` switch; restore the
original mode when the last session ends. On a Mac with no display and no plug,
the host captures whatever framebuffer macOS provides and the viewer scales.

### Failure and recovery

- `CGVirtualDisplay` class missing / creation fails → log, advertise no
  `viewport.virtual`, use the fallback.
- Host crash → the virtual display disappears with the process (S1 step 8).
- Viewer sends sizes faster than allowed → host drops extras (rate limit).

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| S1 | Spike and record | n/a | Steps 1–8 |
| M1 | `virtual_display.rs` behind `--virtual-display`; create/destroy with session; capture + input on it | `cargo test`: debounce and clamp logic (platform-neutral) | Tauri session (fixed size) shows the virtual display at 2560×1440@2x |
| M2 | `VIEWPORT` (26) + `viewport` capability in `crates/protocol` and `crates/host`; resize path | `cargo test -p orchardpane-protocol` (encode/decode, bounds, rate limit helper); Swift test via generated bindings | Scripted viewport messages from a new `scripts/viewport-probe.py` (device session via a Rust example client) resize the display |
| M3 | Viewer: `set_viewport` in `crates/viewer`; WinUI sends on resize/DPI; "Mirror / Extend" in the session pill when the capability lists both | Unit: debounce/final flag | Resize WinUI window: new size on screen ≤ 1 s p95; text 1:1 |
| M4 | Mirror/extend switch with layout save/restore; fallback `--fit-mode` with mode restore | Unit: nearest-mode picker | Dummy plug: window 1920×1080 → host mode 1920×1080 HiDPI |
| M5 (stretch) | Login-window virtual display (if S1 step 7 passed) | n/a | Login window at the viewer's size |

## File map

New: `crates/host-macos/src/{virtual_display.rs, fit_mode.rs}`;
`crates/host/src/viewport.rs` (controller, debounce, clamp);
`crates/protocol/src/viewport.rs`; `crates/viewer/examples/viewport_probe.rs`;
`scripts/viewport-probe.py`; `docs/verification/phase-1-spike-virtual-display.md`.

Modified: `crates/host/src/{session.rs, capabilities.rs}` (type 26, capture
display switch); `crates/host-macos/src/{capture.rs, displays.rs}` (reconfigure
on size, nearest-mode helper); `crates/viewer/src/*` (`set_viewport`);
`windows-app/.../SessionWindow.xaml.cs`.

## Test plan

- Unit: protocol vectors; debounce/clamp; nearest-mode picker.
- Hardware: headless Mac mini (no plug), with a dummy plug, and with a monitor.
- Measure: resize-to-new-frame p95 ≤ 1 s; host CPU at 1440p60 < 5% with the
  virtual display; text sharpness at 1:1 (plan 07 method); no leaked displays after 50 cycles.

## Compatibility and rollback

Additive: packet 26 is sent only after the `viewport` capability; older hosts
never advertise it and the Swift host would otherwise disconnect on it. Older
viewers ignore the unknown capability key. No IPC change. Rollback: turn the
flag off; the fallback mode switch remains.

## Risks

- Private SPI breaks in a macOS update → feature check at startup, flag off by
  default, fallback path; record the macOS version tested.
- Retina virtual displays double the capture size → capture at the logical size
  ×2 only when the viewer's scale ≥ 150%; otherwise 1×.
- Mirror/extend changes the user's layout → default to mirror, save and
  restore on exit, never change arrangement silently.

## Open questions / decisions for the user

Decided (2026-10-31): mirror and extend both supported, mirror by default,
switched live from the session pill; the headless guide does not mention a
dummy plug (rig tests may still use one).
