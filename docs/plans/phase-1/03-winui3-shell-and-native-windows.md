# 03 — WinUI 3 shell and native session windows

Decision: D3 in the [design](../../design/phase-1-mac-mini-from-windows.md).
Dependencies: S3 for M4+; 04 for the session window (M7). Unblocks 06, 05-M3, 07-M3.

> **Implementation note (2026-11-02).** The shell is
> `windows-app/Oyna.WinUI/Oyna.WinUI.csproj` (also in `Oyna.WinUI.sln`). It
> uses the plan's hand-written C ABI fallback rather than UniFFI: the surface
> is `crates/oyna-win-ffi` with a header committed by hand and pinned by
> `tests/header_layout.rs`. The native presenter lives in
> `crates/win-presenter` and the C++ is shared with the Tauri adapter. What is
> verified and what is still owed is in
> [PROGRESS.md](PROGRESS.md) under 03-M5..M8.

## Goal

A Windows app that lives in the tray, opens each session in its own native
window, and runs the whole session (TLS, OYN1/OYN2, decode, render, audio,
input) natively, with the protocol only in Rust.

**User-visible outcome:** tray icon → device list → click "Mac mini" → a
window opens with the Mac's desktop in ≤ 1 s. Several sessions = several windows.

**Non-goals:** hosting this PC from WinUI (the Tauri app keeps it in Phase 1;
optional M9); Room mode / Cast to (Phase 2); grid and picture-in-picture
docking; command palette; store packaging; retiring Tauri.

## Current state (verified)

- Viewer engine: `src-tauri/src/stream_client.rs` (2,678 lines). Opens TCP,
  device TLS (`oyna_device::connect_session`/`connect_once`/
  `connect_legacy`), pinned `OPA1` (`oyna_pairing::open_paired`), runs
  the OYN1 handshake (`run_handshake`, `open_with_fallback`), spawns
  `spawn_tcp_reader`/`spawn_udp_reader` (OYN2 via `oyna_transport`
  receiver, NACK, feedback), metrics, audio negotiation, clipboard, and emits
  frames to the webview through `tauri::ipc::Channel<InvokeResponseBody>`
  (`emit_frames`, line ~1241) and `app.emit("oyna-stream-closed")`.
- OYN1 is redefined in that file (constants lines 33–57, `packet`,
  `hello_packet`, `parse_ack`, `read_packet`) and again in
  `crates/windows-host/src/protocol.rs`.
- Device runtime for Tauri: `src-tauri/src/device.rs` opens
  `DeviceRuntime::open_windows(app_data_dir/"device", name)`; Tauri identifier
  `dev.oyna.app` → `%APPDATA%\dev.oyna.app\device`.
- Keyboard capture: `src-tauri/src/win_keyboard_hook.rs` (low-level hook for
  Win/Alt-Tab passthrough), `oyna_mac_input_bridge::MacInputBridge` for
  Ctrl/Cmd mapping.
- Discovery: `crates/bonjour-discovery` (Tauri-free).
- Windows host sidecar: `oyna-win-host.exe` built by
  `scripts/prepare-win-host.js`, started by `start_oyna_windows_host`.
- UniFFI: `crates/core-ffi` uses `uniffi = "0.32"`; bindings generated for Swift
  and Kotlin only. No C# anywhere, no `windows-app/`.

## Design

### Crates

1. **`crates/protocol`** (`oyna-protocol`, sans-IO, no tokio): OYN1
   header, packet type and control constants, `Hello`, `HelloAck`,
   `ControlEvent`, mouse/key/clipboard/capabilities/notice/timing/pong codecs,
   golden vectors. New Phase 1 types live here too (06, 05, 07).
   `crates/windows-host/src/protocol.rs` becomes a thin re-export plus its
   host-only helpers.
2. **`crates/viewer`** (`oyna-viewer`, tokio, no Tauri): everything in
   `stream_client.rs` except `#[tauri::command]` wrappers. Public API:
   ```text
   ViewerRuntime::new(device: Arc<DeviceRuntime>) -> ViewerRuntime
   ViewerRuntime::connect(req: ConnectRequest, sink: Arc<dyn SessionSink>) -> SessionHandle
   SessionHandle: send_pointer, send_key, send_clipboard, request_clipboard,
                  set_audio, set_bitrate, select_display, request_keyframe,
                  metrics() -> StreamMetricsSnapshot, close()
   trait SessionSink: on_info(StreamInfo), on_video(AccessUnit<'_>),
                      on_audio(AudioPacket<'_>), on_clipboard(String),
                      on_notice(String), on_capabilities(HostFeatures),
                      on_closed(CloseReason)
   ```
   Tauri implements `SessionSink` by writing to its `Channel` exactly as today.
   A `ViewerFeatures` config enables Phase 1 features per client; Tauri keeps
   them all off (owner decision: Tauri gets bug fixes only).
3. **`crates/viewer-ffi`** (`oyna_viewer.dll`, `cdylib`, UniFFI 0.32): the
   C# surface. Wraps `DeviceRuntime` (this device, trusted devices, pairing by
   comparison/typed, revoke, approvals), discovery, and `ViewerRuntime`.
   Sessions are created with a **native video target**: the Rust side owns the
   `crates/win-presenter` presenter (plan 04) and the WASAPI player, so
   `on_video`/`on_audio` never cross into C#. C# receives only state events
   (`SessionEvent` callback interface: connected, info, notice, clipboard,
   closed, metrics) and one `u64` swap-chain pointer.

### WinUI app (`windows-app/`)

- .NET 8 LTS, Windows App SDK 1.6+, WinUI 3, unpackaged, self-contained.
- Minimum OS: Windows 10 22H2 and Windows 11 (owner decision); Windows 11-only
  features (USO/URO, some VRR and Wi-Fi APIs) are detected at run time.
  Native AOT if S3 passes, else ReadyToRun.
- **Process model:** one process. UI thread (XAML), a tokio runtime inside
  `oyna_viewer.dll` (multi-thread, 2 workers + per-session real-time
  threads created by Rust), presenter render thread per session (plan 04).
- **Tray:** `Shell_NotifyIcon` via CsWin32 (`TrayIcon.cs`, no third-party
  dependency). Left click opens a small flyout window with trusted devices
  (live status), "Pair a device…", Settings, Quit. Starts at sign-in
  through `HKCU\...\Run` once a device is paired (vision).
- **Single instance:** named mutex `Local\Oyna.WinUI`; second launch
  activates the first through a named pipe.
- **Session window:** one top-level `Window` per session; content is a
  `SwapChainPanel` filling the window, plus a session pill (clipboard, keys,
  quality, full screen, disconnect) that hides after 2 s. Window title = device
  name. Closing the window closes the session. Size/DPI changes go to the
  presenter (04) and, with 05, to the host as a viewport.
- **Pairing UI:** comparison (six digits + emblem drawn from
  `emblem_slots(seed)`) and typed fallback; the Windows Hello unlock already
  happens in `crates/device` (`UserConsentVerifier`) on the Rust side.
- **Own device identity (owner decision):** WinUI opens
  `DeviceRuntime::open_windows(%LOCALAPPDATA%\OynaData\device, name)`,
  separate from Tauri's `%APPDATA%\dev.oyna.app\device`. The directory sits
  outside the Velopack install root (`%LOCALAPPDATA%\Oyna`), which an update
  replaces; the app migrates a legacy `%LOCALAPPDATA%\Oyna\device` on first
  start. WinUI and
  Tauri are two devices on the same PC and can run at the same time; WinUI is
  paired with the Mac and phones on first use. The device name gets no suffix by
  default; the pairing UI shows the platform so the two are told apart. The
  single-instance mutex stops two WinUI processes from opening the store at once.
- **Host sidecar:** shipped beside the app (`oyna-win-host.exe`), unused
  in Phase 1 unless M9 lands.

### Data flow

```
socket ─► crates/viewer (tokio) ─► OYN2 reassembly/FEC/NACK ─► AccessUnit
        ─► win-presenter (C ABI, decode MFT ─► D3D11 ─► composition swap chain) ─► SwapChainPanel
        ─► Opus decode ─► WASAPI
C# pointer/key ─► viewer-ffi (UniFFI) ─► mac-input-bridge mapping ─► OYN1 mouse/key ─► socket
```

### Interop rules

- UniFFI objects only; no `unsafe` in C# except the `ISwapChainPanelNative`
  COM call (`[GeneratedComInterface]`, UI thread).
- The `u64` swap-chain pointer is AddRef'd by Rust for C#; C# releases it after
  `SetSwapChain`; the presenter keeps its own reference.
- Input events: UniFFI call per event (expected < 10 µs). If 08 measures input
  added latency > 1 ms p95, add a C ABI `oyna_viewer_input(session, *const InputEvent)`
  behind `OYNA_WINUI_FASTINPUT`.
- Errors: `ViewerError` enum with user-facing kinds that map to the friendly
  messages already in `ui/src/lib/connectError.ts`.

### Failure and recovery

- Network drop: session keeps the last frame, the window dims it (presenter
  overlay), Rust resumes the session (plan 18: TLS resumption + resume token; the Tauri viewer has no reconnect logic today); "Never
  broken" principle.
- GPU device lost: plan 04 recreates the device and requests a keyframe.
- `oyna_viewer.dll` panic: `panic = "abort"` in release → process exits;
  UniFFI calls are wrapped with `catch_unwind` in debug only. Crash log via
  `tracing` file appender in `%LOCALAPPDATA%\Oyna\logs`.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | `crates/protocol` with golden vectors; `windows-host` re-exports; no wire change | `cargo test -p oyna-protocol`; vectors cross-checked against the Swift encoders in `macos-host/.../Protocol.swift` and `apple-client-core` `ProtocolTests.swift`; full workspace tests | Tauri ↔ Windows host and Tauri ↔ Mac host stream |
| M2 | `crates/viewer` part 1: move handshake, `open_with_fallback`, TCP reader, metrics; `SessionSink`; Tauri uses it | Unit: handshake against an in-memory host (`tokio::io::duplex`); `npm run check:ipc` unchanged | Tauri → Mac mini HEVC/UDP 1440p, same metrics as before ±5% |
| M3 | `crates/viewer` part 2: UDP reader, NACK/feedback, audio negotiation, clipboard; `stream_client.rs` keeps only commands | Existing Tauri flows; `mock-oyn1-host.py` smoke | Full Tauri regression list (plan 08) |
| S3 | Spike `uniffi-bindgen-cs` on a toy crate with UniFFI 0.32: objects, callback interface, `Vec<u8>`, errors, async; Native AOT publish | n/a | Record in `docs/verification/phase-1-spike-uniffi-cs.md` |
| M4 | `crates/viewer-ffi`; C# bindings generated by `windows-app/scripts/gen-bindings.ps1` (not committed) | Rust unit tests; C# xUnit smoke that pairs two in-process cores through loopback | n/a |
| M5 | `windows-app/` skeleton: solution, tray, single instance, flyout device list (discovery + trust), logs | `dotnet build`; xUnit view-model tests | Launch < 300 ms, tray flyout < 50 ms, idle memory < 100 MB |
| M6 | Pairing UI (comparison, typed, Windows Hello), revoke, approval requests | View-model tests with a fake core | Pair with the Mac mini by comparison and typed; revoke |
| M7 | Session window with `SwapChainPanel` + plan 04 presenter, pill, reconnect UX | Window lifetime tests (open/close 50 sessions, no leak) | Windows → Mac mini first frame ≤ 1 s, 1440p60, close/reopen |
| M8 | Velopack installer + updater, start at sign-in, firewall rule | Local `dotnet build` + bindings generation | Clean Windows VM install → pair → stream |
| M9 (optional) | "Share this PC" toggle that starts the sidecar | Process lifetime test | Honor views the PC from the WinUI-started sidecar |

## File map

New: `crates/protocol/{Cargo.toml, src/lib.rs, src/header.rs, src/hello.rs,
src/control.rs, src/input.rs, src/capabilities.rs, src/vectors.rs}`;
`crates/viewer/{Cargo.toml, src/lib.rs, src/connect.rs, src/handshake.rs,
src/tcp_reader.rs, src/udp_reader.rs, src/audio.rs, src/metrics.rs,
src/sink.rs, src/input.rs, src/keyboard_hook_windows.rs}`;
`crates/viewer-ffi/{Cargo.toml, src/lib.rs, src/device.rs, src/session.rs,
src/discovery.rs, src/bin/uniffi-bindgen.rs, README.md}`;
`windows-app/{Oyna.WinUI.sln, Directory.Build.props,
Oyna.WinUI/Oyna.WinUI.csproj, App.xaml(.cs), TrayIcon.cs,
SingleInstance.cs, Views/{DevicesFlyout, PairingWindow, SessionWindow,
SessionPill, SettingsWindow}.xaml(.cs), ViewModels/*.cs, Interop/SwapChainPanelNative.cs,
NativeMethods.txt, scripts/gen-bindings.ps1, scripts/build.ps1}`;
`windows-app/Oyna.WinUI.Tests/*`.

Modified: `Cargo.toml` (members); `crates/windows-host/src/protocol.rs`
(re-export); `src-tauri/src/stream_client.rs` (shrinks to command wrappers +
`SessionSink` impl); `src-tauri/src/win_keyboard_hook.rs` → moved into
`crates/viewer` and re-used; `src-tauri/Cargo.toml`;

`AGENTS.md` (dotnet commands, bindings); `docs/architecture.md` "Today" notes.

Deleted: none in Phase 1 (Tauri stays).

## Test plan

- Unit: protocol golden vectors (every existing type, both directions);
  viewer handshake/fallback against `duplex` hosts (TCP-media-only host, OYN2 UDP host,
  busy ack, legacy pinned).
- Integration: `crates/viewer` against a real `crates/windows-host` session in
  `crates/e2e-tests` (Windows only; local and nightly) and `--mock-stream` Mac host on the rig.
- UI: view-model tests in xUnit; manual script in 08.
- Hardware: Windows PC → Mac mini over Ethernet, 5 GHz, throttled 2.4 GHz.
- Measure: trusted device to first frame ≤ 1 s; launch < 300 ms; tray < 50 ms;
  idle memory < 100 MB; glass-to-glass ≤ 35 ms (`scripts/latency-flash.ps1`,
  `scripts/measure-latency.py`).
- Commands: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace --exclude oyna-tauri`, `npm run check:ipc`,
  `dotnet build windows-app/Oyna.WinUI.sln -c Release`.

## Compatibility and rollback

M1–M3 are byte-identical on the wire and leave the IPC table unchanged
(`npm run check:ipc` passes; no command renamed or re-argued). WinUI speaks
exactly what Tauri speaks today, so OYN1/OYN2/OPA1/OPA2 hosts are unaffected.
Rollback: users keep the Tauri app, which keeps its own identity and pairings.
Each extraction commit can be reverted alone.

## Risks

- Extraction regresses Tauri → three commits, golden tests, rig regression list after each.
- `uniffi-bindgen-cs` support for UniFFI 0.32 → S3; fallbacks: pin `viewer-ffi`
  to the newest UniFFI the generator supports (separate cdylib, so it may differ
  from `core-ffi`), or hand-write a small C ABI + CsWin32-style P/Invoke.
- WinUI cold start > 300 ms → Native AOT, trimmed XAML, defer discovery until after first paint.
- Windows App SDK runtime dependency → self-contained deployment.

## Open questions / decisions for the user

Decided (2026-10-31): installer and updater is **Velopack**; MSIX later for the Store.

Decided (2026-10-31): the newest LTS .NET that the Windows App SDK supports
with Native AOT at implementation time.
Decided (2026-10-31): WinUI has its own device identity, separate from Tauri.
