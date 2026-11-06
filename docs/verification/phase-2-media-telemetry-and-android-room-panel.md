# Verification Report: Media-Path Telemetry & Efficiency Counters (04-M7 / D11) and Android Room Panel & NDK Viewer Crate Integration (D2 / D3)

## 1. Executive Summary

This report covers the implementation and verification of two major Phase 2 milestones in the Oyna ecosystem:
1. **Option 3: Media-Path Telemetry & Efficiency Counters (04-M7 / D11)**:
   Exposed presentation gaps, hardware decode latency, present jitter, dropped frames, audio underruns, and transport efficiency counters (`MediaPathStats`: CPU pixel bytes, GPU copies, blocking waits, bitstream bytes, allocations, frames waiting for present) end-to-end across `crates/win-presenter`, `crates/viewer`, `crates/oyna-win-ffi`, desktop Tauri client (`src-tauri`), and the frontend HUD overlay (`UnifiedStreamPlayer.tsx`, `FloatingHud.tsx`).
2. **Option 4: Android Room Panel & NDK Viewer Crate Integration (D2 / D3)**:
   Implemented the Android Room panel viewer built on `crates/core-ffi` and `crates/viewer` through UniFFI Kotlin bindings for control and NDK (`AMediaCodec` on `SurfaceView`, AAudio) for media. Delivered a full-screen idle card ("Room 204", "Cast from Oyna on your laptop") with admin PIN lock for settings/pairings, background dial-and-serve listening on port 5901, honest-state caster indicator, second-caster handshake (D4), and multi-touch/pen touch-back injection back to the host (D5).

---

## 2. Architecture & Design

### 2.1 Media-Path Telemetry & Efficiency Counters (04-M7 / D11)

- **`MediaPathStats` Wire Structure**:
  ```rust
  #[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub struct MediaPathStats {
      pub cpu_pixel_bytes: u64,
      pub gpu_copies: u64,
      pub blocking_waits: u64,
      pub bitstream_bytes: u64,
      pub allocations: u64,
      pub frames_waiting_for_present: u32,
      pub dropped_frames: u64,
      pub audio_underruns: u64,
      pub decode_ms: f64,
      pub present_latency_ms: f64,
      pub present_jitter_ms: f64,
      pub presentation_gaps: u64,
  }
  ```
- **Cross-Layer Pipeline**:
  - `crates/win-presenter`: `Presenter::media_path_stats(&self)` extracts hardware decode and present telemetry from the D3D11/MF runtime, verifying 0 CPU pixel copies on zero-copy GPU swapchains.
  - `crates/viewer`: `StreamMetrics` and `StreamMetricsSnapshot` incorporate `media_path: Option<MediaPathStats>`.
  - `crates/oyna-win-ffi`: Defined `OynaMediaPathStats` (96 bytes, 8-byte aligned) matching `include/oyna_win_ffi.h` C ABI, with `oyna_session_media_path_stats`. Verified with offset assertions in `header_layout.rs`.
  - `src-tauri`: `StreamMetricsSnapshot` carries `media_path?: MediaPathStats`. When native presentation is active, `get_oyna_stream_metrics` populates `media_path` directly from hardware stats.
  - `ui/src/types/ipc.ts`: Added typed `MediaPathStats` interface and extended `StreamMetrics` and `NativeVideoStats`.
  - `ui/src/components/UnifiedStreamPlayer.tsx`: Enhanced F3 Performance Profiler to show:
    - Client Decode (Hardware `HW` latency vs. fallback timer)
    - Display latency / Direct Flip latency
    - Pipeline Copies (`Zero-Copy GPU (0 B CPU)` badge vs CPU byte count)
    - GPU copies and blocking waits count
    - Dropped frames and audio buffer underruns
    - Present jitter in milliseconds.
  - `ui/src/components/FloatingHud.tsx`: Added an ambient status pill showing zero-copy status (`Zero-Copy`) and dropped frames.

### 2.2 Android Room Panel & NDK Viewer Crate Integration (D2 / D3)

- **`crates/core-ffi` UniFFI Control Engine**:
  - `Core.set_admin_pin(pin)`: Salted SHA-256 (`b"oyna-room-admin-pin-v1"` + public key + PIN) stored in `admin_pin.hash`.
  - `Core.verify_admin_pin(pin)`: Constant-time hash verification. Default PIN unconfigured accepts "0000" or empty string.
  - `Core.change_admin_pin(old_pin, new_pin)`: Validates old PIN before setting new PIN.
  - `Core.clear_room_devices_with_pin(pin)`: Forgets room pairings after verifying admin credentials.
  - `RoomPanelSession`:
    - State machine: `RoomPanelState::Idle`, `RoomPanelState::Casting`, `RoomPanelState::PromptingSwitch`.
    - Handles incoming cast attempts: admits directly if idle; if another laptop casts, enters `PromptingSwitch` (D4).
    - `confirm_cast_switch(accept: bool)`: switches active caster upon panel confirmation.
    - `end_cast()`: restores `Idle` card.
- **Android Room Panel UI (`RoomPanelActivity.kt`)**:
  - Full-screen Compose-free layout adhering to Oyna semantic `ConsoleStyle`.
  - **Idle Card (D3)**: Centered Oyna emblem, prominent Room Name ("Room 204", configurable), subtitle "Cast from Oyna on your laptop", status badge "Ready to cast · Listening on port 5901".
  - **Admin Lock & Settings Dialog**: Long-press on Room Name or top-right Admin Lock button opens PIN prompt, allowing renaming, toggling pairing PIN enforcement, and clearing paired laptops.
  - **Active Cast Surface (D2)**: Transitions to full-screen `SurfaceView` with `MediaCodec` low-latency hardware decoding.
  - **Honest State Corner Label (D4)**: Glass-morphic badge displaying active caster ("Casting: Alice's MacBook Pro").
  - **Second Caster Switch Prompt Banner (D4)**: Slides down when a second paired laptop casts, prompting Accept/Decline before switching.
  - **Touch and Pen Back Injection (D5)**: Captures multi-touch points and stylus tool types (`TOOL_TYPE_STYLUS`, pressure, tilt) and sends capability-gated touch-back packets.
  - **Calm Paused Watermark (D5)**: Displays unobtrusive "Cast Paused by Laptop" watermark when streaming is paused.

---

## 3. Verification & Test Execution

### 3.1 Rust Workspace Test Suite
Command:
```bash
cargo test --workspace --exclude oyna-tauri
```
Result: **100% Passed (0 failures across all crates)**
- `oyna_bonjour_discovery`: 13 passed
- `oyna_core`: 116 passed
- `oyna_pairing`: 24 passed
- `oyna_transport`: 76 passed
- `oyna_host_engine`: 17 passed
- `oyna_device`: 18 passed
- `oyna_viewer`: 57 unit tests + 29 integration tests (including reverse dial-out, fast token resume, session switch, audio, files)
- `oyna_win_ffi`: 2 unit tests + 2 file drop API tests + 16 header layout ABI offset assertions (including `media_path_stats_match_the_header`)
- `oyna_core_ffi`: 8 tests (including `room_admin_pin_lifecycle` and `room_panel_session_state_and_switching`)
- `oyna_windows_host`: 6 tests

### 3.2 Desktop Client (`src-tauri`) Tests
Command:
```bash
cargo test --package oyna-tauri stream_client::tests
```
Result: **23 passed, 0 failed**
- `test stream_client::tests::media_path_stats_serialize_the_camel_case_contract ... ok`
- `test stream_client::tests::metrics_serialize_the_camel_case_contract ... ok`

### 3.3 Formatting and Clippy
Commands:
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```
Result: **Zero errors, zero warnings across all targets.**

### 3.4 IPC Strict Typing & Frontend Checks
Commands:
```bash
npm run check:ipc
npm --prefix ui run typecheck
npm --prefix ui run lint
npm --prefix ui run build
```
Result:
- `npm run check:ipc`: IPC table matches `src-tauri` (49 checked, 50 defined in Rust).
- `tsc --noEmit`: 0 errors.
- `eslint`: 0 warnings.
- `vite build`: Production bundle built cleanly in 433ms.
