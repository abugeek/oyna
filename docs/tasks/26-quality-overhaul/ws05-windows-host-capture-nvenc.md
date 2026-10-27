# WS-05 — Windows Host, Capture, Input & NVENC

**Branch:** `quality/ws05-windows-host` · **Wave:** 1 · **Runs on:** this Windows PC
(an NVIDIA GPU is needed for some checks; see the device notes)

## Goal

The Windows host starts on any GPU, never spins a core on a static desktop, never
leaks COM or Win32 resources, never leaves keys stuck, and returns typed errors.

## Owns

`crates/windows-host/**`, `crates/screen-capture/**`, `crates/input-injector/**`, `third_party/nvenc/**`.

## Findings

RUST-02, RUST-05b, RUST-06, RUST-10 (host part), RUST-11 (windows-host part), RUST-12,
RUST-13, RUST-14 (windows-host and screen-capture part), PERF-2, PERF-3 (GDI part),
PERF-6 (NVENC part).

Suggested order: **A → B → C → D → E**. Commit after each stage, so a reviewer can follow along.

## A. Never panic on a missing encoder (RUST-02), first and small

- `third_party/nvenc/src/safe/session.rs`: replace `crate::nvenc_init().unwrap()` (two
  sites) with `?`, mapping to an `NvEncError` variant (`LibraryLoad`). Check that
  `capture.rs` (`initialize_encoder`, around `Session::open_dx`) really falls through
  to `WmfH264Encoder` on that error.
- `Drop` impls in `encoder.rs`, `bitstream.rs` and `input_buffer.rs`: never unwrap in
  `Drop`. Log failures with `tracing::warn!` instead. A panic in `Drop` during
  unwinding aborts. With `panic = "abort"` it aborts anyway.
- Record every patch to the vendored crate in `third_party/nvenc/PATCHES.md`.
- **Test:** a unit test that calls the init path with a library loader that fails
  (inject the loader, or test `nvenc_init` error mapping), and asserts `Err`, not a panic.
- **Device check:** run the host on a machine (or VM) without NVIDIA. It must start and
  stream with WMF.

## B. Capture loop pacing and WMF leaks (RUST-06, PERF-2)

- `capture.rs` DXGI `capture_loop`: today it uses `acquire_next_frame(0)` with no sleep.
  The comment there explains why a 16 ms wait was rejected (static 120 fps refresh).
  Keep that requirement. Use a **deadline-based wait** instead:

  ```rust
  let wait = next_pipeline_deadline(pipelines)
      .saturating_duration_since(Instant::now())
      .min(Duration::from_millis(8));
  let timeout_ms = u32::try_from(wait.as_millis()).unwrap_or(8);
  dup.acquire_next_frame(timeout_ms)
  ```

  `acquire_next_frame` itself blocks until a frame arrives or the deadline passes, so no
  extra sleep is needed. Check that `pipelines` exposes each pipeline's next due time.
  If not, add it.
- Measure, and put in the PR: the capture thread's CPU on a static desktop (Task
  Manager, or `scripts/desktop-motion.ps1` off). Frame pacing at 60 and 120 fps with
  `scripts/latency-probe.html` / `measure-latency.py`. The target: idle CPU < 3 % of
  one core, and 120 fps pacing unchanged.
- `wmf.rs` `WmfH264Encoder::encode`: release `MFT_OUTPUT_DATA_BUFFER.pSample` and
  `pEvents` on **every** path. Use a small RAII guard struct whose `Drop` calls
  `ManuallyDrop::drop` on both fields. Test it by encoding 10,000 synthetic frames,
  and check that the process handle and private bytes stay flat (sample
  `GetProcessMemoryInfo` in an `#[ignore]` test).

## C. Win32 resource safety (RUST-12, RUST-05b, PERF-3)

- `screen-capture/src/windows_capture.rs` (GDI):
  - Remove `unsafe impl Sync` unless you can write the `// SAFETY:` justification. Most
    likely only `Send` is needed.
  - Destroy in the right order: `SelectObject(hdc_mem, old_bitmap)`, then `DeleteObject(hbm)`,
    then `DeleteDC(hdc_mem)`. Wrap each handle in a small RAII newtype.
  - Double-buffer: keep two frame `Vec`s and hand out `Arc<[u8]>`/`Bytes`. Don't
    allocate per frame.
- `windows-host` `capture.rs`: wrap `Map`/`Unmap` in a guard, so `?` can't skip `Unmap`.
- `audio.rs`: free `GetMixFormat`'s `WAVEFORMATEX*` with `CoTaskMemFree` via a guard.
- `clipboard.rs`: `GlobalFree` on every failure after `GlobalAlloc`, and on success
  ownership passes to the clipboard. Comment it.
- Check whether the `windows` crate version in use already provides owned handle
  types (`Owned<HDC>` and similar). Prefer those over hand-written guards.

## D. Timeouts and blocking in async (RUST-10 host part, RUST-11)

- `host.rs` `serve_client`: wrap the initial `read_packet` (hello) in
  `tokio::time::timeout(Duration::from_secs(10), …)`. On timeout, log the peer and drop
  the connection, so the `ViewerSlot` is released. Add an idle timeout on later reads
  that matches the keepalive interval. Check what the clients send, and when.
- Find blocking calls inside `async fn` (`thread::sleep`, `JoinHandle::join`,
  `recv_timeout`, blocking COM waits):

  ```bash
  rg -n "thread::sleep|\.join\(\)|recv_timeout|WaitForSingleObject" crates/windows-host/src
  ```

  Move each one to `spawn_blocking` or a dedicated thread, and await the handle.
- **Test:** `hello_timeout_releases_slot` (paused tokio time, a duplex stream that never
  sends).

## E. Input injection and typed errors (RUST-13, RUST-14)

- `input-injector` `release_all`: release keys using **the same flags they were pressed
  with** (scan code + `KEYEVENTF_SCANCODE`, plus `KEYEVENTF_EXTENDEDKEY` for extended
  keys). Track pressed keys as `(vk, scan, extended)`.
  Extend `windows-host/tests/keyboard_injection.rs`.
- Replace `Result<_, String>` in `screen-capture` and `windows-host` library code with
  `thiserror` enums (`CaptureError`, `HostError`, `EncodeError`). Keep `String` only at
  the binary's `main` edge.
- Remove `#![allow(clippy::undocumented_unsafe_blocks)]` from `windows-host/src/capture.rs`
  (and from the test file, where practical), and write a `// SAFETY:` comment on every
  `unsafe` block. This is the long, careful part. Do it file by file, in separate commits.

## Tests (summary)

The tests named in A–E, plus the existing `cargo test -p` suites for the four crates.

## Verify

```bash
cargo clippy -p orchardpane-windows-host -p orchardpane-screen-capture -p orchardpane-input-injector --all-targets -- -D warnings
```

```bash
cargo test -p orchardpane-windows-host -p orchardpane-screen-capture -p orchardpane-input-injector
```

```bash
node scripts/prepare-win-host.js
```

Then:
- `scripts/smoke-real-device.ps1` and `scripts/smoke-wgc-restart.ps1` pass.
- A manual run: stream to the Tauri viewer for 10 minutes. Record the host's private
  bytes and handle count at the start and end (they should be flat), and its idle CPU.

## Device notes

- Non-NVIDIA test: any Intel/AMD laptop, or a VM with a basic display adapter
  (WGC/DXGI may behave differently in VMs; note which you used).
- Bluetooth on the test machines causes Wi-Fi stalls. Turn it off for latency
  measurements, or note it.
