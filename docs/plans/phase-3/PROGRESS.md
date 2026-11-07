# Phase 3 progress

One row per milestone. Update with each merge: status (not started / in progress / done / blocked), the commit, and the verification record that proves it.

**Next hardware session:** [what to test, in order](../../verification/phase-3-hardware-pass-2026-11-07.md).

**Decisions (2026-11-07):**

- **Plan 11 is unblocked for building.** The owner is obtaining an EV
  code-signing certificate, so the driver is being written now against test
  signing. 11-M1 is in progress; 11-M0 (G-S7) stays `parked` because it is the
  certificate-and-install spike and there is still no certificate.
- **A Mac viewer will be built.** 02-M3 Mac, 07-M3, 09-M2 and the Mac latency
  row in plan 13 are real work, not out of scope. 09-M1 (`OynaRender`) comes
  first, because the Mac window is its first client.

| Milestone | Plan | Change | Status | Commit | Record |
|---|---|---|---|---|---|
| 01-M1 | [phase-2-close-out](01-phase-2-close-out.md) | Test clip + loss run script; run 6b at 3 % and 10 % | not started | | |
| 01-M2 | [phase-2-close-out](01-phase-2-close-out.md) | `androidTest` two-pointer injection; manual panel pass | not started | | |
| 01-M3 | [phase-2-close-out](01-phase-2-close-out.md) | WinUI AutomationIds + FlaUI smoke tests (open session, Use TCP, Pause, recast) | not started | | |
| 01-M4 | [phase-2-close-out](01-phase-2-close-out.md) | QR render in the WinUI and Mac pairing sheets | in progress | `d72a5b8a` | [pairing QR](../../verification/phase-3-pairing-qr-2026-11-07.md) — the round trip through a real decoder, `ScanPayload::qr`, the held offer and the Mac sheet are done; the WinUI sheet needs a scan flow and an ABI bump, and the phone-camera check is owed |
| 01-M5 | [phase-2-close-out](01-phase-2-close-out.md) | Android warm path | not started | | |
| 01-M6 | [phase-2-close-out](01-phase-2-close-out.md) | Wi-Fi drop split measurement | not started | | |
| 01-M7 | [phase-2-close-out](01-phase-2-close-out.md) | Update the Phase 2 record and roadmap status line | done | `a8cc083c` | [roadmap](../../roadmap.md) — the Phase 2 status line names what is still unmeasured, and the Phase 3 "landed so far" list carries this session's work |
| 02-M1 | [game-mode-state-and-policy](02-game-mode-state-and-policy.md) | `SessionMode`, `SET_MODE`, capability, shared rule table in `crates/protocol` + `crates/viewer` + `crates/host` | done | `565b21ab` | [foundations](../../verification/phase-3-foundations-2026-11-07.md) |
| 02-M2 | [game-mode-state-and-policy](02-game-mode-state-and-policy.md) | Windows host applies the game settings; NVENC reconfigure without IDR | in progress | `PENDING` | [encoder reconfigure](../../verification/phase-3-encoder-reconfigure-2026-11-07.md), [refinement off in game mode](../../verification/phase-3-game-mode-refinement-2026-11-07.md), [host settings](../../verification/phase-3-game-mode-host-2026-11-07.md) — reconfigure, refinement, policy intent, 10 ms audio and the NACK window are done; presentation is 08-M3, and the 20× rig switch needs the rig |
| 02-M3 | [game-mode-state-and-policy](02-game-mode-state-and-policy.md) | Viewer switch UI on WinUI, Mac, iOS, Android | in progress | `f03de454` | [WinUI mode switch](../../verification/phase-3-winui-mode-switch-2026-11-07.md), [iOS mode switch](../../verification/phase-3-ios-mode-switch-2026-11-07.md), [Android mode switch](../../verification/phase-3-android-mode-switch-2026-11-07.md) — WinUI, iOS and Android done; Mac open (no Mac viewer exists) |
| 02-M4 | [game-mode-state-and-policy](02-game-mode-state-and-policy.md) | Viewer `ControllerConnected` source (after 05-M1) | done | `54ecd49f` | [viewer game mode source](../../verification/phase-3-viewer-game-mode-source-2026-11-07.md) |
| 02-M5 | [game-mode-state-and-policy](02-game-mode-state-and-policy.md) | Host `HostFullscreen` detection | done | `9e3f0501` | [host full-screen detection](../../verification/phase-3-host-fullscreen-detection-2026-11-07.md) |
| 03-M1 | [game-input-wire](03-game-input-wire.md) | Kinds 4/5 in `input_udp.rs`, OYN1 38–41 in `header.rs`, OYN2 16 in `packet.rs`, capability structs | done | `67b69217` | [foundations](../../verification/phase-3-foundations-2026-11-07.md) |
| 03-M2 | [game-input-wire](03-game-input-wire.md) | `crates/host`: running-total relative apply, gamepad snapshots → `GamepadSink`, slot map, keep-alive timeout, rumble out | done | `b7691848` | [foundations](../../verification/phase-3-foundations-2026-11-07.md) |
| 03-M3 | [game-input-wire](03-game-input-wire.md) | `crates/viewer`: totals counter, pad state, send scheduler (change + 50 ms keep-alive + 1 ms coalesce), TCP mirror, rumble in with ttl | done | `3f8c0e66` | [viewer game input](../../verification/phase-3-viewer-game-input-2026-11-07.md) |
| 03-M4 | [game-input-wire](03-game-input-wire.md) | `ControllerOnly` permission + approval role | done | `117ddac1` | [controller-only guests](../../verification/phase-3-controller-only-guests-2026-11-07.md) |
| 03-M5 | [game-input-wire](03-game-input-wire.md) | FFI: `oyna-win-ffi` (ABI bump), `host-ffi`/`core-ffi` UniFFI for Swift, JNI for Android: `pad_attach/update/detach`, `relative_total`, rumble callback | done | `95c668f1` | [game input FFI, Windows](../../verification/phase-3-game-input-ffi-windows-2026-11-07.md), [viewer FFI](../../verification/phase-3-viewer-ffi-2026-11-07.md), [Android viewer FFI](../../verification/phase-3-android-viewer-ffi-2026-11-07.md) |
| 04-M1 | [windows-host-virtual-controllers](04-windows-host-virtual-controllers.md) | `GamepadSink` trait, `NoGamepads`, engine wiring | done | `b7691848` | [foundations](../../verification/phase-3-foundations-2026-11-07.md) |
| 04-M2 | [windows-host-virtual-controllers](04-windows-host-virtual-controllers.md) | ViGEm backend: attach/update/detach | done | `5f1c7e65` | [virtual controllers](../../verification/phase-3-virtual-controllers-2026-11-07.md) |
| 04-M3 | [windows-host-virtual-controllers](04-windows-host-virtual-controllers.md) | Rumble listener → OYN2 16 | done | `5f1c7e65` | [virtual controllers](../../verification/phase-3-virtual-controllers-2026-11-07.md) |
| 04-M4 | [windows-host-virtual-controllers](04-windows-host-virtual-controllers.md) | Driver detection, status, install prompt, packaging of the installer | in progress | `f3843620` | [controller driver](../../verification/phase-3-controller-driver-2026-11-07.md) — detection, ABI 10 and the prompt done; the installer binary and the fresh-user rig check are open |
| 04-M5 | [windows-host-virtual-controllers](04-windows-host-virtual-controllers.md) | Latency probe hook: host timestamp of every `update` for 13-M0 | done | `b8a2d0b7` | [pad latency hook](../../verification/phase-3-pad-latency-hook-2026-11-07.md) |
| 05-M1 | [viewer-controllers](05-viewer-controllers.md) | `crates/viewer/src/gamepad.rs` mapping + gyro mapper + FFI; golden vectors | done | `404ad4cd` | [shared controller mapping](../../verification/phase-3-shared-controller-mapping-2026-11-07.md) |
| 05-M2 | [viewer-controllers](05-viewer-controllers.md) | Mac + iPad/iPhone in `apple-client-core` (one Swift module) | in progress | `53af2a41` | [Apple controllers](../../verification/phase-3-apple-controllers-2026-11-07.md) — module and iOS wiring done; the hardware pass is owed |
| 05-M3 | [viewer-controllers](05-viewer-controllers.md) | Android | in progress | `95c668f1` | [Android viewer FFI](../../verification/phase-3-android-viewer-ffi-2026-11-07.md) — the layer, the JNI tests and the mouse-mode setting are done; the hardware pass is owed |
| 05-M4 | [viewer-controllers](05-viewer-controllers.md) | WinUI | done | `b21839c0` | [WinUI controller input](../../verification/phase-3-winui-controller-input-2026-11-07.md) |
| 05-M5 | [viewer-controllers](05-viewer-controllers.md) | Gyro aiming on all four (settings UI per platform) | not started | | |
| 05-M6 | [viewer-controllers](05-viewer-controllers.md) | Controller latency recorded per viewer (13-M0 harness) | not started | | |
| 06-M1 | [on-screen-gamepad](06-on-screen-gamepad.md) | Layout schema, defaults, validation in Rust + FFI | done | `95c668f1` | [touch pad layout](../../verification/phase-3-touch-pad-layout-2026-11-07.md), [viewer FFI](../../verification/phase-3-viewer-ffi-2026-11-07.md) — schema, defaults, validation and the Swift binding |
| 06-M2 | [on-screen-gamepad](06-on-screen-gamepad.md) | Android overlay + multi-touch + pad kind `touch` | in progress | `95c668f1` | [Android touch pad](../../verification/phase-3-android-touch-pad-2026-11-07.md) — the overlay, the ownership rule and the defaults are done; the screenshot test and the two games are owed |
| 06-M3 | [on-screen-gamepad](06-on-screen-gamepad.md) | iOS/iPadOS overlay | in progress | `95c668f1` | [iOS touch pad](../../verification/phase-3-ios-touch-pad-2026-11-07.md) — the overlay, the ownership rule and the settings are done; the iPad pass is owed |
| 06-M4 | [on-screen-gamepad](06-on-screen-gamepad.md) | Editor on both | in progress | `c19b92c2` | [touch pad editor](../../verification/phase-3-touch-pad-editor-2026-11-07.md) — move, resize, hide and reset are done on both platforms; the by-hand pass and the restart check are owed |
| 06-M5 | [on-screen-gamepad](06-on-screen-gamepad.md) | Look area (right stick / relative mouse) and haptics/rumble | in progress | `95c668f1` | [Android look area](../../verification/phase-3-android-look-area-2026-11-07.md) — the look area and the phone rumble are done; the iOS half and the FPS-title pass are open |
| 06-M6 | [on-screen-gamepad](06-on-screen-gamepad.md) | Accessibility: VoiceOver/TalkBack labels, larger-controls preset | in progress | `dee20ab1` | [touch pad accessibility](../../verification/phase-3-touch-pad-accessibility-2026-11-07.md) — the tree, the names and the preset are done on both platforms; the TalkBack/VoiceOver walk is owed |
| 07-M1 | [pointer-lock](07-pointer-lock.md) | Running totals in `crates/viewer`; sensitivity + remainder | done | `2f90e0a6` | [pointer sensitivity](../../verification/phase-3-pointer-sensitivity-2026-11-07.md) |
| 07-M2 | [pointer-lock](07-pointer-lock.md) | WinUI: Raw Input + UDP kind 4 | done | `e21f916b` | [WinUI raw mouse](../../verification/phase-3-winui-raw-mouse-2026-11-07.md) |
| 07-M3 | [pointer-lock](07-pointer-lock.md) | Mac pointer lock | not started | | |
| 07-M4 | [pointer-lock](07-pointer-lock.md) | iPad pointer lock | not started | | |
| 07-M5 | [pointer-lock](07-pointer-lock.md) | Android pointer capture | in progress | `95c668f1` | [Android pointer capture](../../verification/phase-3-android-pointer-capture-2026-11-07.md) — the state machine and the capture path are done; the Bluetooth-mouse pass is owed |
| 07-M6 | [pointer-lock](07-pointer-lock.md) | Auto-relative from host cursor state | in progress | `5454317a` | [auto-relative](../../verification/phase-3-auto-relative-2026-11-07.md) — the host reads its own cursor, `CursorUpdate` has a packet type and a `clipped` bit, the capability is advertised only when it can be read, and the shared `auto_relative` rule is tested; no shell calls it yet, and the rig check needs a game that takes the mouse |
| 08-M1 | [high-refresh-and-vrr](08-high-refresh-and-vrr.md) | `display` / `maxFps` capabilities; policy picks game fps | done | `a32d3aba` | [display capability](../../verification/phase-3-display-capability-2026-11-07.md), [`SET_DISPLAY` both ends](../../verification/phase-3-set-display-2026-11-07.md) — the capability, the host ceiling and the ladder are done, and the command now has a handler and a sender; no platform layer calls `report_display` yet |
| 08-M2 | [high-refresh-and-vrr](08-high-refresh-and-vrr.md) | Host: 240 Hz capture timing, NVENC settings per fps, NACK window per fps | not started | | |
| 08-M3 | [high-refresh-and-vrr](08-high-refresh-and-vrr.md) | WinUI: tearing/VRR in full screen | done | `80448c90` | [tearing and VRR](../../verification/phase-3-winui-tearing-vrr-2026-11-07.md) — the rule, the DXGI flag and full screen are done and the WinUI app builds; the PresentMon/OSD observation needs a VRR monitor |
| 08-M4 | [high-refresh-and-vrr](08-high-refresh-and-vrr.md) | Apple 120 Hz via `CAMetalDisplayLink` (after 09) | not started | | |
| 08-M5 | [high-refresh-and-vrr](08-high-refresh-and-vrr.md) | Android 120 Hz | in progress | `62225860` | [Android high refresh](../../verification/phase-3-android-high-refresh-2026-11-07.md) — the rate choices, the cadence vote and `preferredDisplayModeId` are done and tested; a 120 Hz device pass is owed |
| 08-M6 | [high-refresh-and-vrr](08-high-refresh-and-vrr.md) | Decoder warm-up and `decodeFpsMax` | done | `4bca5a98` | [decoder warm-up](../../verification/phase-3-decoder-warm-up-2026-11-07.md) — measured per codec and size on both viewers; a high-refresh device pass is owed |
| 09-M1 | [native-renderers](09-native-renderers.md) | `OynaRender` Swift module: decode + present option A, counters | done | `PENDING` | [OynaRender](../../verification/phase-3-oyna-render-2026-11-07.md) — decode to the decoder's own IOSurface, one Metal pass, counters with a rolling p95; six tests decode H.264 and HEVC clips and check the colour that comes out. Not wired into the app yet (09-M2) |
| 09-M2 | [native-renderers](09-native-renderers.md) | Mac session window on `OynaRender` | not started | | |
| 09-M3 | [native-renderers](09-native-renderers.md) | iOS on `OynaRender` | not started | | |
| 09-M4 | [native-renderers](09-native-renderers.md) | Option B experiment per G-S4, kept if it wins | not started | | |
| 09-M5 | [native-renderers](09-native-renderers.md) | Android NDK decoder from Rust behind a setting | not started | | |
| 09-M6 | [native-renderers](09-native-renderers.md) | Windows D3D11VA + overlay plane behind a setting | not started | | |
| 09-M7 | [native-renderers](09-native-renderers.md) | Remove legacy Apple paths after plan 13 sign-off | not started | | |
| 10-M1 | [hdr10](10-hdr10.md) | `color`/`hdr` in stream description and capabilities; VUI/SEI checks in `crates/bitstream` (built in 09-M6; NVENC writes the VUI/SEI, we verify and parse them) | not started | | |
| 10-M2 | [hdr10](10-hdr10.md) | Host compute pass (HDR→P010 PQ, and HDR→SDR tone-map), NVENC Main10 | not started | | |
| 10-M3 | [hdr10](10-hdr10.md) | Apple EDR presentation | not started | | |
| 10-M4 | [hdr10](10-hdr10.md) | Android HDR | not started | | |
| 10-M5 | [hdr10](10-hdr10.md) | WinUI HDR swap chain | not started | | |
| 10-M6 | [hdr10](10-hdr10.md) | Mode changes mid-session, SDR fallback, window moved between HDR/SDR screens | not started | | |
| 10-M7 | [hdr10](10-hdr10.md) | 3 HDR games checked by eye side-by-side with the local monitor; photos in the verification record | not started | | |
| 11-M0 | [windows-virtual-display](11-windows-virtual-display.md) | G-S7: signing in hand; sample driver installs; HDR + 240 Hz modes visible | parked | | |
| 11-M1 | [windows-virtual-display](11-windows-virtual-display.md) | Driver with control IOCTLs | in progress | `4b2ccf4d` | [virtual display driver](../../verification/phase-3-virtual-display-driver-2026-11-07.md) — the driver, its INF and its package build and validate on the rig, and the host's mirror of the IOCTL contract is pinned by nine tests; the add/remove 50× with Driver Verifier needs test signing and a reboot |
| 11-M2 | [windows-virtual-display](11-windows-virtual-display.md) | Host integration: add, select, capture, remove | in progress | `7368fcea` | [host integration](../../verification/phase-3-virtual-display-host-2026-11-07.md), [matched session](../../verification/phase-3-matched-session-2026-11-07.md), [the switch](../../verification/phase-3-match-screen-switch-2026-11-07.md), [the engine half](../../verification/phase-3-match-screen-engine-2026-11-07.md) — the driver client, the monitor's lifetime, finding the output to capture, the session that makes the virtual display the only one (screen dark, then back), the switch's rules and store, the wiring into `host.rs`, the WinUI card, the confirmation sheet and the per-session override in the sharing panel, and the engine's `DisplaySelector` so the switch now matches the screen the viewer actually has; the cards are on the rig and the engine path is tested against a fake selector; the whole sequence on a real driver still needs the driver installed |
| 11-M3 | [windows-virtual-display](11-windows-virtual-display.md) | Topology save/restore, crash recovery | in progress | `7368fcea` | [topology store](../../verification/phase-3-display-topology-2026-11-07.md), [matched session](../../verification/phase-3-matched-session-2026-11-07.md), [the engine half](../../verification/phase-3-match-screen-engine-2026-11-07.md) — the store, the guard, crash recovery, the `SetDisplayConfig` calls and the wiring into the session are done and tested, including against the live API; the guard now owns its display and store so a session can hold it for its whole life, and only one session may match at a time; the add/remove 50× with Driver Verifier still needs the driver installed |
| 11-M4 | [windows-virtual-display](11-windows-virtual-display.md) | HDR virtual monitor | parked | | |
| 11-M5 | [windows-virtual-display](11-windows-virtual-display.md) | Packaging and install prompt | parked | | |
| 12-M1 | [game-audio](12-game-audio.md) | G-S8 result; frame-size switch on the host, `IAudioClient3` capture | not started | | |
| 12-M2 | [game-audio](12-game-audio.md) | Viewer jitter target per mode (all four) | done | `03c69d86` | [audio jitter per mode](../../verification/phase-3-audio-jitter-per-mode-2026-11-07.md) — Android and iOS done; the Mac viewer reuses the same Rust rule, and WinUI has no playout clock until plan 04 M4 |
| 12-M3 | [game-audio](12-game-audio.md) | Low-latency output per viewer; Bluetooth hint | not started | | |
| 12-M4 | [game-audio](12-game-audio.md) | Loss behaviour at 3 %/10 % (host loss injection) | not started | | |
| 13-M0 | [verification-and-rollout](13-verification-and-rollout.md) | Baseline before any change: 120 fps glass-to-glass per viewer, present gaps, game fps cost | not started | | |
| 14-M1 | [beyond-the-competition](14-beyond-the-competition.md) | Head-to-head baseline: install Moonlight+Sunshine, Parsec, Steam Link on the rig; measure every row of "the bar" and the setup timeline (video-recorded, taps counted) | not started | | |
| 14-M2 | [beyond-the-competition](14-beyond-the-competition.md) | Pick up and play (1) on all viewers | not started | | |
| 14-M3 | [beyond-the-competition](14-beyond-the-competition.md) | `oyna-win-svc` secure-desktop service (2), after G-S10 | not started | | |
| 14-M4 | [beyond-the-competition](14-beyond-the-competition.md) | Pad identity + slot persistence across takeover (3) | not started | | |
| 14-M5 | [beyond-the-competition](14-beyond-the-competition.md) | Guest controller via app (4a); web tier (4b) after G-S9 | not started | | |
| 14-M6 | [beyond-the-competition](14-beyond-the-competition.md) | Spectators via multicast (5) | not started | | |
| 14-M7 | [beyond-the-competition](14-beyond-the-competition.md) | Input-to-photon tagging (7) | not started | | |
| 14-M8 | [beyond-the-competition](14-beyond-the-competition.md) | Per-game memory (8); game-mode grace incl. gap-aware pacing (6) after G-S11 | not started | | |
| 14-M9 | [beyond-the-competition](14-beyond-the-competition.md) | Polish (9), 4:4:4 (10); **final head-to-head** with every row | not started | | |
