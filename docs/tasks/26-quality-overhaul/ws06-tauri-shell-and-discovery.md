# WS-06 — Tauri Shell, Sessions & Discovery

**Branch:** `quality/ws06-tauri-shell` · **Wave:** 1

## Goal

The desktop app's Rust side has bounded memory under a slow WebView, cancels every
task on disconnect, never silently drops errors, and never blocks Tokio workers.

## Owns

`src-tauri/src/{main,session,stream_client,host,storage,app_log,win_keyboard_hook}.rs`,
`crates/bonjour-discovery/**`, `crates/mac-input-bridge/**`, `src-tauri/Cargo.toml`.

**Not owned:** `src-tauri/src/native_video*.rs` and `src-tauri/build.rs` (WS-07),
`src-tauri/tauri*.conf.json` (shared, append-only).

## Findings

TAURI-01, TAURI-02, TAURI-03, RUST-11 (discovery part).

## Steps

### 1. Bounded frame channels (TAURI-01)
`session.rs` has `frame_barrier_tx` (around line 250) and `dispatch_tx` (around line
754, which carries `(u16, u16, Vec<DirtyRect>)`).
- Replace both with `mpsc::channel(N)`. Pick the **full-channel policy** deliberately,
  and comment it:
  - Decoded dirty rects: you can't drop them blindly, because they're deltas against the
    canvas. Either **coalesce** (merge pending rects into one full-frame or bounding
    update when the channel is full), or make the producer wait (`send().await`), which
    pushes backpressure into the RFB reader. The reader then naturally sends
    `FramebufferUpdateRequest`s less often. Backpressure is the simpler correct choice.
    Coalescing is the faster one. Measure both, if time allows.
  - The frame barrier: if it's a "frame done" signal, `tokio::sync::Notify` or
    `watch` is the right primitive, because only the latest value matters.
- **Test:** a test with a consumer that stalls. Memory (the channel length) stays bounded,
  and the stream recovers when the consumer resumes.

### 2. Cancellation on disconnect (TAURI-02)
- Give each session a `tokio_util::sync::CancellationToken` (or a `JoinSet` that is
  aborted on drop). Every spawned task `select!`s on `token.cancelled()`.
- The multicast receive loop: `select! { _ = token.cancelled() => break, r = receiver.recv_packet(&mut buf) => … }`.
- `stream_client.rs` TCP writer: keep its `JoinHandle`. On disconnect, cancel the token,
  then await the handle with a short timeout, then abort as a fallback.
- **Test:** connect → disconnect 100 times in a loop against a mock host
  (`scripts/mock-opv1-host.py`, or an in-process Tokio listener). Afterwards the task
  count and UDP sockets don't grow. Check with `tokio::runtime::Handle::metrics()`
  (`num_alive_tasks`), if that's available in your Tokio version.

### 3. No silent drops, no stubs (TAURI-03)
- Replace each `let _ = app.emit(...)` / `let _ = tx.send(...)` with
  `if let Err(e) = … { tracing::debug!/warn!(event = "...", error = %e) }`. Use `debug!`
  for events nobody may be listening to, and `warn!` for control-path sends.
- `host.rs` `HostManager`: find the methods that return `Ok(())` without doing anything
  (`kick_guest`, `set_guest_permission`, `switch_display`, `send_host_clipboard`, per the
  audit). For each, either wire it to the active host's control channel, or return
  `Err("not supported for <host kind>")`, so the UI can show it. A silent `Ok` is the bug.
  Coordinate with WS-08: the UI must display the error.

### 4. No blocking in async (RUST-11, discovery and shell)

```bash
rg -n "thread::sleep|recv_timeout|\.join\(\)|std::fs::" src-tauri/src crates/bonjour-discovery/src crates/mac-input-bridge/src
```

Move the blocking calls inside async contexts to `spawn_blocking` or `tokio::fs`. The
`mdns-sd` receiver is a blocking flume/crossbeam channel: use its async receive API, if
the version you have provides one (check), or run the browse loop on a dedicated thread.

### 5. Errors at the app edge
Commands return `Result<T, String>` to the UI today. That's fine at the Tauri boundary.
But introduce an `AppError` enum with `thiserror` plus `impl From<AppError> for String`
(or `serde::Serialize`), so the inner code is typed and messages stay consistent.

## Verify

The standard gates (AGENT_BRIEF §4), plus:

```bash
npm run tauri:dev
```

Manually: connect to a macOS host and a Windows host, start and stop hosting, switch
displays, and disconnect and reconnect 10 times. Watch the app log for new warnings.
Memory stays flat in Task Manager over 10 minutes of streaming, with the window
minimized (minimizing slows the WebView, which exercises backpressure).

## Done when

- No `unbounded_channel` remains in `src-tauri`. Each bounded channel's
  full-channel policy is commented.
- Disconnect cancels everything, proven by the loop test.
- No `let _ =` remains on sends or emits.
- No silent `Ok(())` stubs remain.
