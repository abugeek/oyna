# WS-07 — Native Video (C++ / Objective-C++) and the FFI Boundary

**Branch:** `quality/ws07-native-video` · **Wave:** 1 · **Runs on:** Windows (the `.cpp`
half) and the Mac (the `.mm` half). Split it into two PRs if one agent can't reach both machines.

## Goal

The native decoders and presenters are free of data races and use-after-free bugs.
They manage every COM and CoreMedia resource with RAII, validate every size that
crosses the FFI boundary, and build with warnings as errors, with an opt-in sanitizer
build.

## Owns

`src-tauri/native-video-windows/**`, `src-tauri/native-video/**`,
`src-tauri/src/native_video.rs`, `src-tauri/src/native_video_windows.rs`, `src-tauri/build.rs`,
`crates/oyna-transport/include/**`, `macos-host/Sources/COYN2/**`,
`docs/ios-client/Transport/*.h`, `.clang-format` (new, but not applied repo-wide until
WS-14), `.clang-tidy` (new).

## Findings

CPP-01, CPP-02, CPP-03, CPP-04, TOOL-04, and the native-video part of RUST-14.

## Steps

### 1. Map the threads first (write it at the top of each source file)
For `OynaNativeVideoWindows.cpp` and `OynaNativeVideo.mm`, write a comment block
listing:
- each thread or queue (IPC/Tauri thread, decode thread, render loop, window proc,
  main queue, `handle->queue`)
- each field of the handle, and **which thread may read or write it**

Every fix below follows from this table. Reviewers check it first.

### 2. Data races (CPP-01, Windows)
- Fields written by `configure` and read by the render loop or window proc (`codec`,
  `stream_width`, `stream_height`, `fps`, callback pointers): group them into one
  `StreamConfig` struct. Publish it under a `std::mutex`, plus a generation counter
  (`std::atomic<uint64_t>`). The render loop copies the config when the generation
  changes. Separate atomics would let a reader see a new width with an old height.
- `handle->queue.size()` read outside the lock: move it under the lock, or keep an atomic count.
- `CreateVideoProcessor`: track the input and output sizes it was created for, and
  recreate it when they change.

### 3. RAII (CPP-02)
- `MFT_OUTPUT_DATA_BUFFER`: a guard that releases `pSample` (if the decoder allocated it)
  and `pEvents` on every exit, including the `MF_E_TRANSFORM_STREAM_CHANGE` path.
- `CoInitializeEx`/`CoUninitialize` and `MFStartup`/`MFShutdown`: small scope classes.
  On partial-init failure in `create`, everything already acquired is released.
- Use `Microsoft::WRL::ComPtr` (or `winrt::com_ptr`) for every COM pointer, with no manual
  `Release()`. Search with `rg -n "->Release\(\)" src-tauri/native-video-windows`.

### 4. Use-after-free on macOS (CPP-03)
- Every block dispatched to the main queue (around lines 1224, 1239, 1305 and 1429)
  must not capture the raw `handle`. Capture **strong ObjC references** to what it needs
  (`AVSampleBufferDisplayLayer *layer = handle->layer;`), or a refcounted
  `std::shared_ptr<State>`, with `destroy` setting an `alive` flag that the blocks check.
- `destroy` already drains `handle->queue` with `dispatch_sync`. Make sure *async*
  main-queue blocks enqueued before `destroy` can't touch `handle` afterwards. The
  shared-state pattern solves this.
- `configure` mutates handle fields: do the mutation on `handle->queue`
  (`dispatch_sync` or `dispatch_async`, matching the caller's expectations).

### 5. FFI sizes and headers (CPP-04)
- At every `extern "C"` entry, convert `(const uint8_t* p, size_t n)` to
  `std::span<const uint8_t>` right away. Reject `p == nullptr && n != 0`.
- Before `static_cast<DWORD>(n)`, check `n <= std::numeric_limits<DWORD>::max()`.
- `pts_us * 10` (100-ns units): guard against overflow. Clamp, or reject values that
  would overflow `LONGLONG`.
- Headers: add `#pragma once` and `extern "C"` guards to `opv2_receiver.h` and similar.
  Reconcile `crates/oyna-transport/include/opv2.h` with
  `macos-host/Sources/COYN2/include/opv2.h`: one canonical header, with the other a
  copy checked by a CI diff step, or a symlink if the build allows it. `.github/` belongs
  to WS-01, so file the CI step as a cross-workstream request rather than adding it
  yourself. Add
  `opv2_sender_send_frame_borrowed` if it's exported from Rust. Better: generate the
  header with `cbindgen` from `oyna-transport`, and check in the output.
- Rust side (`native_video*.rs`): remove the crate-level
  `allow(clippy::undocumented_unsafe_blocks)`, and write a `// SAFETY:` comment on every
  FFI call. Each one should state who owns the pointer and how long it lives.

### 6. Build flags and sanitizers (TOOL-04)
In `src-tauri/build.rs`:
- MSVC: `/W4 /WX /permissive- /std:c++20`. Clang (macOS): `-Wall -Wextra -Werror
  -std=c++20 -fobjc-arc`. Fix the warnings. Suppress a third-party header warning only
  locally, with a pragma and a reason.
- An opt-in `OYNA_NATIVE_SANITIZE=address|thread|undefined` env var adds the
  matching `-fsanitize=` flags (Clang), or `/fsanitize=address` (MSVC). Document it in
  the file header.
- `.clang-tidy`: enable the `bugprone-*`, `cert-*`, `cppcoreguidelines-*` (minus noisy
  ones: `avoid-magic-numbers`, `pro-bounds-pointer-arithmetic` on FFI shims),
  `performance-*` and `concurrency-*` check groups. Run it on these two files, and fix
  or justify every hit.
- Add a small native **test harness**, if feasible: a `#[cfg(test)]` Rust test that
  loads the native module and feeds a recorded bitstream (`docs/verification/data/` may
  have samples) through configure → decode → resize → destroy, 1,000 times. Run it
  under ASan and TSan on the Mac.

## Verify

The standard gates, plus:
- Windows: `npm run tauri:dev`. Stream from the Windows host and the Android host,
  resize the window rapidly, and switch codec presets for 5 minutes. No crash, no
  handle growth.
- macOS: the same, with `OYNA_NATIVE_SANITIZE=thread` and then `=address`. Attach the
  TSan/ASan output (it should be clean) to the PR.

## Done when

- The thread-ownership tables are written.
- No raw `Release()` calls remain, and no main-queue block captures `handle`.
- The headers are reconciled, with a CI check against future drift.
- The code builds clean with warnings as errors.
- The sanitizer runs are clean.
