# Findings Register

Source: the Gemini 4 Argon audit (2026-10-27). The **Check** column records a hand spot
check made against `multi-viewer-hosts-and-android-host` @ `669923e` on the same day:

- ✅ **Confirmed**: the code does what the audit says.
- 🟡 **Partly**: the problem is real, but the audit's mechanism or fix is off. See the note.
- ❌ **Disputed**: the code reading suggests the audit is wrong. Don't fix it; re-verify first.
- ⬜ **Not checked**: plausible, but unverified. The owning agent verifies it first.

Line numbers are the audit's, and are only hints. Find the code by the symbol in the
**Where** column.

## Rust domain crates

| ID | Sev | WS | Where | Issue | Check |
| :--- | :--- | :--- | :--- | :--- | :--- |
| RUST-01 | Critical | 02 | `rfb-protocol/src/server.rs`: `ClientCutText` (msg 6), `FileChunk` (msg 251) | `vec![0u8; len as usize]` from an untrusted `u32`, so up to 4 GiB is allocated before any check. `FileChunk` also may skip the view-only check. | ✅ allocation confirmed (lines 902, 938) · ⬜ view-only check · **✅ FIXED (WS-02 merged)** |
| RUST-02 | Critical | 05 | `third_party/nvenc/src/safe/session.rs`: `open_dx`, `open_*`; `Drop` impls in `encoder.rs`, `bitstream.rs`, `input_buffer.rs` | `nvenc_init().unwrap()` panics (and with `panic=abort`, aborts) on machines without NVENC, before `capture.rs` can fall back to WMF. Some `Drop` impls also unwrap. | ✅ (`session.rs:31,55`, 6 unwraps in `Drop`) · **✅ FIXED (WS-05 merged; device checks pending)** |
| RUST-03 | Critical | 03 | `crates/pairing/src/lib.rs`: `PinnedVerifier::verify_server_cert`, `authenticate_client`, `connect_with_pin` | In PIN mode the client accepts any certificate, then sends `SHA256(pin)`-derived token. An attacker in the middle can relay it, or brute-force the PIN offline. | ✅ mechanism · 🟡 **the audit's HMAC-binding fix does not stop offline brute force.** Use a PAKE (see WS-03) · **✅ FIXED for Rust clients/hosts (WS-03 phase 1 merged); Swift/Kotlin ports = WS-03b; legacy OPA1 stays brute-forceable until then; Swift + Kotlin ports now MERGED (WS-03b): 15/15 interop cases pass on the Mac (Rust/Swift/Kotlin, host and client, happy/wrong-PIN/MITM). allow_legacy_pairing STILL defaults to true until the operator flips it after the device pass.** |
| RUST-04 | Critical | 04 | `orchard-stream/src/tile_codec.rs`: `decode_tile` | The zstd output capacity comes from a wire `u32`. LZ4 uses `decompress_size_prepended`, which trusts a size inside the payload. Both allow huge allocations. | ✅ · **✅ FIXED (WS-04 merged)** |
| RUST-05 | High | 04 | `orchard-stream/src/engine.rs`: `process_frame`; `screen-capture/src/windows_capture.rs` | Two `Vec` allocations per tile just to compare tiles, plus full-frame `.to_vec()` clones. | ⬜ (cross-check the numbers with a criterion bench before and after) · **engine half FIXED (WS-04 merged); GDI half = RUST-05b (WS-05)** |
| RUST-05b | High | 05 | `screen-capture/src/windows_capture.rs` | GDI capturer allocates new frame buffers per frame. Double-buffer them. | ⬜ · **✅ FIXED (WS-05 merged; device checks pending)** |
| RUST-06 | High | 05 | `windows-host/src/capture.rs`: DXGI `capture_loop`; `windows-host/src/wmf.rs`: `WmfH264Encoder::encode` | `acquire_next_frame(0)` in a loop with no sleep: busy spin. `ManuallyDrop` output sample and `pEvents` never released: per-frame COM leak. | ✅ spin (timeout 0 is deliberate for 120 fps static refresh; see the comment there) · ⬜ WMF leak · **✅ FIXED (WS-05 merged; device checks pending)** |
| RUST-07 | High | 02 | `rfb-protocol/src/server.rs`: `encode_orchard_xor_rect`; `decoder.rs`: `FrameDecoder::extract_rect` | Slicing by frame offsets without bounds checks, so a malformed rect panics. | ⬜ · **✅ FIXED (WS-02 merged)** |
| RUST-08 | High | 02 | `rfb-protocol/src/server.rs` msg 252 `OrchardWireControl`; `lib.rs` reason and name reads | `vec![0; len.min(65536)]` + `read_exact` leaves `len − 65536` bytes in the stream, which then parse as new messages. That allows input injection by a view-only guest. | ✅ (`server.rs:964`; `lib.rs:230,267,284` are client-side, lower impact) · **✅ FIXED (WS-02 merged)** |
| RUST-09 | High | 04 | `orchard-stream/src/multicast.rs`: `FecChunkHeader`, `FecDecoder::ingest_packet`, `MulticastReceiver` | `total_group_data_bytes` truncated `u32 → u16` on the wire. No `k > 0` / `chunk_index < k` validation. The receiver never prunes the decoder. | ✅ truncation (`as u16`) · ⬜ rest · **✅ FIXED (WS-04 merged)** |
| RUST-10 | High | 02 / 05 | `windows-host/src/host.rs`: `serve_client` hello read; RFB server handshake | No timeout on the first read, so 4 idle sockets hold every viewer slot forever. | ✅ host hello read has no timeout · ⬜ RFB side · **RFB side FIXED (WS-02); host hello read still open (WS-05)** · **host hello read FIXED (WS-05)** |
| RUST-11 | High | 05 / 06 | `windows-host` `capture.rs`/`audio.rs`; `bonjour-discovery/src/lib.rs` | Blocking sleep, join and `recv_timeout` inside async functions on Tokio workers. | ⬜ · **windows-host half FIXED (WS-05)** · **discovery half FIXED (WS-06)** |
| RUST-12 | Medium | 05 | `screen-capture/src/windows_capture.rs`, `windows-host/src/{capture,audio,clipboard}.rs` | Early `?` skips `Unmap`. `WAVEFORMATEX` never freed with `CoTaskMemFree`. `GlobalAlloc` leaked on failure. Unsound `unsafe impl Sync` on the GDI capturer. `DeleteObject` called on a bitmap that is still selected into a DC. | ⬜ · **✅ FIXED (WS-05 merged; device checks pending)** |
| RUST-13 | Medium | 05 | `input-injector/src/lib.rs`: `inject_key`, `release_all` | Press uses `KEYEVENTF_SCANCODE`; release uses `wVk` only, so modifiers can stay stuck after a disconnect. | ⬜ · **✅ FIXED (WS-05 merged; device checks pending)** |
| RUST-14 | Medium | 05 / 07 / 11 | crate-level `#![allow(clippy::undocumented_unsafe_blocks)]` | Present in `windows-host/src/capture.rs`, `windows-host/tests/keyboard_injection.rs`, `src-tauri/src/native_video.rs`, `src-tauri/src/native_video_windows.rs`. `screen-capture`/`windows-host` use `Result<_, String>`. | ✅ attribute locations · **✅ FIXED (WS-05 merged; device checks pending)** |
| RUST-15 | Medium | 05 | `windows-host/src/host.rs`: `serve_client` `TYPE_CONTROL` arm, `handle_control` | A view-only guest can still send `CONTROL_SET_BITRATE`, `CONTROL_SET_FPS`, `CONTROL_REQUEST_KEYFRAME` and `CONTROL_AUDIO`: `TYPE_GAMEPAD` is gated on `!access.view_only` but `TYPE_CONTROL` is not, and `handle_control` takes no `access` argument. It cannot inject input, but can change the host encoder (shared with other viewers). **Found by the docs agent's threat model; confirmed by the orchestrator on quality/base.** Needs a policy decision: which control commands a view-only viewer may send (keyframe and capabilities are likely needed for its own stream). | ✅ confirmed (orchestrator, 2026-10-28) · ✅ FIXED (WS-05b merged); policy: keyframe + capabilities only for view-only; blocked commands are dropped silently and logged |

## Tauri shell

| ID | Sev | WS | Where | Issue | Check |
| :--- | :--- | :--- | :--- | :--- | :--- |
| TAURI-01 | High | 06 | `src-tauri/src/session.rs`: `frame_barrier_tx`, `dispatch_tx` | `unbounded_channel` carrying decoded `Vec<DirtyRect>` pixel buffers. If WebView IPC lags, memory grows without limit. | ✅ (`session.rs:250,754`) · **✅ FIXED (WS-06 merged)** |
| TAURI-02 | High | 06 | `session.rs` multicast task; `stream_client.rs` TCP writer | `recv_packet().await` has no cancellation, so the UDP socket leaks on disconnect. The writer's `JoinHandle` is dropped, not aborted. | ⬜ · **✅ FIXED (WS-06 merged)** |
| TAURI-03 | Medium | 06 | `src-tauri/src/host.rs` | `let _ =` on `emit` and channel sends. `kick_guest`, `set_guest_permission`, `switch_display`, `send_host_clipboard` may be no-op stubs returning `Ok(())`. | ⬜ (Task 11 wired kick/permission for RFB, so check which host type is still stubbed) · **stubs now return Unsupported; the 4 host events still need WS-05 runtime support** |

## UI (React / TypeScript)

| ID | Sev | WS | Where | Issue | Check |
| :--- | :--- | :--- | :--- | :--- | :--- |
| UI-01 | High | 08 | `UnifiedStreamPlayer.tsx` | `setDecodeLatencyMs` runs on every decoded frame (60–120 re-renders/s). `pendingEncodedRef` is filled before `configure()` and never replayed, so the first keyframe is lost. The Annex-B → length-prefixed conversion for `hev1` may be wrong. | ✅ first two (`pendingEncodedRef` only pushed/shifted; `setDecodeLatencyMs` at line 325) · ⬜ hev1 · **✅ FIXED (WS-08 merged)** |
| UI-02 | High | 08 | `MacViewport.tsx`: WebGPU init/cleanup, `renderWebGpu`, file drop | `GPUDevice` never destroyed on unmount or cancelled init. New typed arrays for uniforms every frame. Dropped files are boxed into `number[]`. | ⬜ · **✅ FIXED (WS-08 merged)** |
| UI-03 | Medium | 08 | `StreamView.tsx` | Race when an `onIpcEvent` listener resolves after unmount. Duplicated IPC types. **Mojibake** (`â€¦`, `Ã—`). Swallowing `catch` blocks. | ✅ mojibake · 🟡 the catches are not *empty* (17 in `StreamView.tsx`, mostly commented "already stopped" cases); review each, don't blanket-change · ⬜ listener race · **✅ FIXED (WS-08 merged)** |
| UI-04 | Medium | 08 | `ui/src/types/ipc.ts` | `report_qos_feedback` and `send_host_clipboard` are registered in `main.rs` but missing from `IpcCommands`. `SavedPeerProfile.osKind`/`protocol` are typed as `string`. | ✅ commands missing · **✅ FIXED (WS-08 merged)** |
| SCRIPT-01 | Medium | 08 | `scripts/check-ipc.mjs` | Checks one direction only (TS → Rust). Doesn't check `IpcEvents` against `.emit()`, or ban raw `invoke`/`listen`. | ✅ (explains how UI-04 got through) · **✅ FIXED (WS-08 merged)** |

## Swift

| ID | Sev | WS | Where | Issue | Check |
| :--- | :--- | :--- | :--- | :--- | :--- |
| SWIFT-01 | High | 09 | `macos-host/.../Encoder.swift` (AVCC → Annex-B), `docs/ios-client/BroadcastSpike/Extension/SampleHandler.swift` | `CMBlockBufferGetDataPointer` with `lengthAtOffsetOut: nil`, then reads `totalLength` bytes. That over-reads if the block buffer isn't contiguous. | 🟡 contiguity risk is real · ❌ the "unaligned `storeBytes` traps" claim: since Swift 5.7 (SE-0349), `UnsafeMutableRawPointer.storeBytes(of:toByteOffset:as:)` allows unaligned stores. Check the Swift version in use, then decide. · **🟡 PARTLY FIXED (WS-09 merged): non-contiguous CMBlockBuffer reads fixed; unaligned-storeBytes claim DISPUTED (SE-0349)** |
| SWIFT-02 | High | 09 | `HostClipboard.swift`, `Capturer.swift`, `Server.swift` | `DispatchQueue.main.sync` without a main-thread check, so it deadlocks when already on main. `DispatchSemaphore.wait()` bridges to async code. | ⬜ · **✅ FIXED (WS-09 merged)** |
| SWIFT-03 | High | 09 | `FramePacer.swift`: `restartTimer`; `main.swift`: `log(_:)` | Audit claim: the `fps <= 60` guard freezes video above 60 fps. Also `pool = nil` is set outside the lock, and a global `DateFormatter` is used from several threads. | ❌ **the guard is deliberate**: `Server.swift:574` only creates a `FramePacer` when `steadyCadence && fps <= 60`; above 60 fps frames come straight from the capture callback. · ⬜ the `pool`/`DateFormatter` races are worth checking. · **🟡 races fixed (WS-09 merged, no TSan run); fps<=60 guard DISPUTED and commented** |
| SWIFT-04 | High | 09 | `OPV2Receiver.swift`, `AudioPacket.swift`, `OpusAudioPacket.swift`, `PlaybackClock.swift` | `Int64(ptsUs)` traps when a wire `UInt64` is above `Int64.max`, so a hostile packet crashes the client. | ⬜ (very likely: Swift traps on overflowing integer conversion) · **✅ FIXED (WS-09 merged)** |
| SWIFT-05 | Medium | 09 / 12 | `macos-host/.../Input.swift`; `macos-host/.../Protocol.swift` | New `CGEventSource` per input event. About 500 lines duplicating `OrchardStreamCore`. | ⬜ · **✅ FIXED (WS-09 merged)** |

## Kotlin / Android

| ID | Sev | WS | Where | Issue | Check |
| :--- | :--- | :--- | :--- | :--- | :--- |
| KOTLIN-01 | High | 10 | `StreamClient.kt`: `writerLoop`, `closeSocket` | The writer holds `synchronized(lock)` during a blocking `write`. `closeSocket()` (called from main) waits for the same lock, which can cause an ANR. | ✅ structure (`closeSocket` takes `lock` at 1408; writer takes it at 570) · **✅ FIXED (WS-10 merged; JVM tests only, device checks pending)** |
| KOTLIN-02 | High | 10 | `PlaybackAudioCapture.kt`: `stop`, `available`; `ScreenHostService.kt`: `rotateEncoderIfNeeded` | `MediaCodec` stopped and released without joining its worker threads. `available` creates a codec on every property read. | ⬜ · **✅ FIXED (WS-10 merged; JVM tests only, device checks pending)** |
| KOTLIN-03 | High | 10 | `ScreenHostService.kt` | Encoder input `Surface` never released. `sendVideo` holds `clientLock` across up to 40 × `sleep(5)` calls. Four heap copies per frame. | ⬜ · **✅ FIXED (WS-10 merged; JVM tests only, device checks pending)** |
| KOTLIN-04 | High | 10 | `ScreenHostService.kt` accept path; `MainActivity.kt` scopes | `soTimeout = 0`, so one hung client wedges the host. `MainActivity.scope` and `VideoDecoder.scope` are never cancelled. | ⬜ · **🟡 FIXED except one DISPUTED sub-claim: MainActivity has no scope field (uses lifecycleScope and cancels its jobs) (WS-10 merged)** |

## C / C++ / Objective-C++

| ID | Sev | WS | Where | Issue | Check |
| :--- | :--- | :--- | :--- | :--- | :--- |
| CPP-01 | Critical | 07 | `OrchardNativeVideoWindows.cpp`: `configure`, `RenderLoop`, `SurfaceWindowProc`, `CreateVideoProcessor` | `codec`, `stream_width`/`height` and `fps` are written on the IPC thread and read on the render thread without synchronization. `queue.size()` is read outside the lock. The video processor is not recreated on a resolution change. | ⬜ · **✅ FIXED on Windows (WS-07 merged); callback-pointer sub-claim disputed; no live stream test yet** |
| CPP-02 | High | 07 | same file: `DrainOutputs`, `RenderLoop`, `create` | `pEvents` leaked on stream change and error paths. `CoInitializeEx` and `MFStartup` leaked on early failure. | ⬜ · **✅ FIXED on Windows (WS-07 merged); teardown path unexercised because Rust never calls destroy** |
| CPP-03 | High | 07 | `OrchardNativeVideo.mm`: `reset`, `configure`, `destroy` | An async main-queue block captures the raw `handle`. If `destroy` runs first, the block uses freed memory. `configure` mutates handle fields off `handle->queue`. | ⬜ (`destroy` does `dispatch_sync` on the queue and on main, but async blocks dispatched to main at lines 1224/1239/1305 still need checking) · **✅ FIXED (WS-07 macOS half merged); UAF + 3 TSan races reproduced pre-fix and clean post-fix on the Mac** |
| CPP-04 | Medium | 07 | `OrchardNativeVideoWindows.cpp`, `orchard-transport/include/opv2.h`, `docs/ios-client/Transport/opv2_receiver.h` | Unchecked `size_t → DWORD` and `pts * 10` overflow. Header drift: `opv2_sender_send_frame_borrowed` missing. No `#pragma once` / `extern "C"`. | ⬜ · **✅ FIXED (Windows + macOS halves merged)** |

## CI, scripts, tooling

| ID | Sev | WS | Where | Issue | Check |
| :--- | :--- | :--- | :--- | :--- | :--- |
| CI-01 | High | 01 | `.github/workflows/*.yml` | Actions pinned by mutable tag (`@v4`), not SHA. No `permissions:`. No Cargo cache. No `cargo deny`, `swift test` or Android job. `release.yml` uses `npm install`. | ✅ mutable tags · ⬜ rest · **✅ FIXED (WS-01 merged; CI run only checkable on GitHub)** |
| SCRIPT-02 | Medium | 01 | `smoke-wgc-restart.ps1`, `prepare-win-host.js`, `mock-opv1-host.py` | Infinite loop on EOF. Ignores `CARGO_TARGET_DIR` / `CARGO_BUILD_TARGET`. Leaks file handles. | ⬜ · **✅ FIXED (WS-01 merged; CI run only checkable on GitHub)** |
| TOOL-01 | — | 01 | `deny.toml`, `clippy.toml` | Bring `deny.toml` to the current cargo-deny schema, and add a layering ban (only `orchardpane-tauri` may depend on `tauri`). Add `clippy.toml`. | ✅ `deny.toml` exists, no `clippy.toml` · **✅ FIXED (WS-01 merged; CI run only checkable on GitHub)** |
| TOOL-02 | — | 08 | `ui/eslint.config.js`, `ui/tsconfig.json` | Adopt type-checked strict rules and `no-restricted-imports` for raw Tauri APIs. Add stricter compiler flags, introduced gradually. | ⬜ · **✅ FIXED (WS-08 merged)** |
| TOOL-03 | — | 01 / 09 / 10 | — | No `.editorconfig`, SwiftLint, detekt/ktlint, ruff, PSScriptAnalyzer, gitleaks or pre-commit hooks. | ✅ files absent · **✅ FIXED (WS-01 merged; CI run only checkable on GitHub)** |
| TOOL-04 | — | 07 | `src-tauri/build.rs` | No warning flags (`/W4`, `-Wall`) and no sanitizer build switch for the native video code. | ⬜ · **✅ FIXED (Windows + macOS): warnings-as-errors, opt-in sanitizers, clang-tidy 56 to 0 on the macOS file. CI jobs for the harnesses are WS-01 follow-ups** |

## Performance items (from the audit's §5.2, ranked by its estimates)

| ID | WS | Item |
| :--- | :--- | :--- |
| PERF-1 | 04 | Compare tiles in place, row by row, with a reusable scratch tile (RUST-05). **FIXED (WS-04)** |
| PERF-2 | 05 | Wait until the next pipeline deadline instead of spinning in the DXGI loop (RUST-06). Measure idle CPU and 120 Hz pacing. |
| PERF-3 | 05 / 02 | Double-buffer the GDI capturer. Share frames as `Arc<[u8]>`/`Bytes` across RFB viewers instead of cloning per viewer. |
| PERF-4 | 08 | Keep per-frame values in refs instead of React state. Reuse the WebGPU uniform buffer. **FIXED (WS-08)** |
| PERF-5 | 04 | Cache the Reed–Solomon encoder and shard buffers in `Fragmenter`. · **✅ FIXED (WS-04 merged)** |
| PERF-6 | 10 / 05 | Write the header first and the payload directly on Android (no 4× copy). Use a zero-copy bitstream slice on Windows NVENC. **Android part FIXED (WS-10); NVENC part FIXED (WS-05)** |
| PERF-7 | 02 / 09 | Stop the ZRLE palette scan early once there are more than 16 colors. Cache `CGEventSource`. **macOS part FIXED (WS-09)** |

## Found during the program (not in the original audit)

| ID | Where | What | Status |
| :--- | :--- | :--- | :--- |
| EXTRA-01 | `macos-host/.../Server.swift` | `quality/base` did not compile for macOS: `SHA256` used without `import CryptoKit`. Found by WS-09; confirmed by the orchestrator on the Mac. | ✅ fixed (WS-09 merged) |
| EXTRA-02 | `apple-client-core` `UpgradeTests.pairingRequiresFullEntropyKey` / `PairingCode.swift` | Test expects `PairingCode.key(from: "123456") == nil` but the code returns a key for a 6-digit PIN. The test fails on `quality/base` too. Either the test is stale (legacy PIN mode is intended) or the code is wrong. Owner: WS-03b. | ✅ resolved (WS-03b Swift merged): the test was stale, a 6-digit PIN is a legitimate legacy credential; test now asserts its shape |
| EXTRA-03 | `OrchardNativeVideo.mm` `OrchardSplitAnnexB` | Copied the next start code into every NAL but the last (same defect as UI-01's HEVC split). Found by WS-07 macOS half while writing tests. | ✅ fixed (WS-07 macOS half merged) |
| EXTRA-04 | `macos-host`, `macos-client` | Swift 6 strict concurrency not enabled: `macos-host` emits 58 warnings with `-strict-concurrency=complete`, `macos-client` has 32 errors in Swift 6 mode (mostly main-actor `NSView` access). Needs an isolation redesign, not `@unchecked Sendable`. `apple-client-core` is already Swift 6 with 0 warnings. | ⬜ open (WS-09b) |
| EXTRA-05 | UI, `windows-host` | After WS-03: the desktop viewer cannot PIN-pair with macOS/Android hosts until a legacy-consent UI exists; the host panel shows a PIN that expires after 120 s / one use. Blockers for the master PR. | ✅ DONE: backend (WS-03c), consent dialog (WS-08c phase 1), host PIN panel (WS-08c phase 2); end-to-end event delivery and the 120 s expiry still need a device pass |
| EXTRA-06 | `ui/src/lib/ipc.ts` `uploadFileToPeer`, `MacViewport.tsx` | File drop now uses the raw-body command `transfer_file_to_peer_bytes`. Covered by a mocked-invoke test only. **Device pass: drop a real file onto a Mac viewport and confirm it arrives.** If it fails, revert `uploadFileToPeer` to `Array.from(bytes)` with the old `transfer_file_to_peer` command (still in the backend). | ⬜ needs device test |
| EXTRA-07 | `android-client/.../ConnectActivity.kt` | `quality/base` did not compile for Android: `8f.dp` called an `Int.dp` extension on a Float. Found and fixed by WS-10. | ✅ fixed (WS-10 merged) |
| EXTRA-08 | `android-client/app/lint-baseline.xml` | The Android lint baseline records "Implementing a custom X509TrustManager is error-prone and likely to be insecure": the legacy OPA1 PIN mode trusts any certificate. It is baselined, not fixed. Must be removed from the baseline when WS-03b ports pairing v2 to Kotlin. | ⬜ open: still baselined while legacy OPA1 exists; retirement plan documented in PairingKey.kt (TODO(EXTRA-08)) |
| EXTRA-09 | `PairingStore.kt` `authenticate` | Sets `socket.soTimeout = 0` after the handshake instead of restoring the caller's timeout. `ScreenHostService` re-applies its timeout as a workaround. Owner: WS-03b. | ✅ fixed (WS-03b Kotlin merged): authenticate saves and restores the caller soTimeout |
| EXTRA-10 | `android-client` | detekt is pinned to `2.0.0-alpha.6` (an alpha). It is the only line that supports Kotlin 2.4 / AGP 9.4 (the stable 1.x line ends at 1.23.8). Revisit when a stable 2.x ships. ktlint runs report-only with 1,279 findings (WS-14 formats). | ℹ️ accepted risk |
| EXTRA-11 | `docs/design/pairing-v2.md` section 2.7 | The Swift agent reported a typo (six stray `0x31` bytes at byte 108 of the transcript). **Disputed and verified false by the orchestrator:** the hex block rebuilds exactly from the stated structure (ctx 136 bytes, transcript 220 bytes, both equal). The `0x31` bytes are the 64 ASCII characters of `host_id` (the hex of the binding). Do not edit the vector. | ❌ disputed |
| EXTRA-12 | CI / build notes | (a) The Swift package links `target/release/liborchardpane_pairing.a` by path and the Kotlin JVM tests load `liborchardpane_pairing.dylib`/`.so`: both need `cargo build -p orchardpane-pairing --features "ffi jni" --release` (a plain build, not `--examples`) BEFORE `swift test` / `gradle test`. The WS-01 `swift-test` and `android` jobs do not do this yet. (b) The host PIN policy (single-use, 120 s, 5 attempts) is now implemented three times (Rust, Swift, Kotlin); consider exposing `PinPolicy` through the C ABI. (c) macos-client still speaks plaintext TCP and has no pairing path. 
| EXTRA-13 | `screen-capture`, `windows-host` | WS-11's one nursery trial (`non_send_fields_in_send_ty`) confirmed RUST-12's soundness item: `unsafe impl Send` on `WindowsGdiCapturer` (`dib`, `hdc_mem`, `screen-capture/src/windows_capture.rs`) and `WgcState` (`encoder`, `registered`, `windows-host/src/capture.rs`) covers fields that are not `Send`. Not fixed by WS-05. | ✅ fixed (EXTRA-13): removed unsound `unsafe impl Send` on `WindowsGdiCapturer`, `WgcCapture`, and `WgcState`; `WindowsGdiCapturer` is now strictly `!Send` on its owning thread delivering `CapturedFrame`s, and `WgcState` is strictly `!Send` on the capture callback thread |
| EXTRA-14 | CI, `scripts/check-ipc.mjs`, UI | (a) Add an MSRV job (`rust-version = 1.90`) to CI. (b) `check-ipc.mjs` only recognizes a command when `#[tauri::command]` is immediately followed by the fn; six commands carry `#[expect]` placed before `#[tauri::command]` as a workaround. (c) The initial host PIN in `HostControlPanel.tsx` comes from `Math.random()`; use `crypto.getRandomValues` or let the host generate the first PIN. (d) `fuzz-smoke` has never run on GitHub; flip it to blocking after a first green run. | 🟡 (a) MSRV job, (b) check-ipc scanner, (c) crypto PIN DONE (WS-01b); (d) fuzz-smoke still non-blocking until a first green GitHub run. New CI jobs (native-video-macos/windows, pairing-interop, swift-test, android) are non-blocking until the first GitHub run; flip them then. |
