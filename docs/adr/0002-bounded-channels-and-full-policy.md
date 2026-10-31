# ADR 0002: Bounded Channels with Explicit Full-Queue Policies

## Status

Accepted (Implemented in WS-05 and WS-06 on `quality/base`; lint enforcement scheduled in WS-11 / ADR 0004).

## Context

In the Tauri viewer (`src-tauri/src/session.rs`), the RFB client pipeline originally used `tokio::sync::mpsc::unbounded_channel` for two high-rate queues (`TAURI-01` in `docs/tasks/26-quality-overhaul/FINDINGS.md`):
1. `dispatch_tx`: carrying decoded `Vec<DirtyRect>` pixel batches (`Vec<u8>` RGBA buffers per dirty rectangle) from the socket reader task to the IPC dispatcher task (` IPC` / binary stream to the WebView).
2. `frame_barrier_tx`: carrying `FrameBarrier` notifications from the synchronous `on_frame_header` callback in the reader task to the writer task that paces `FramebufferUpdateRequest` messages.

When the WebView paused rendering (e.g., window minimized, tab backgrounded, or GPU/IPC congestion), the reader kept decoding incoming TCP frames into `dispatch_tx` without bound until the process exhausted memory. Conversely, diagnostic logging in `src-tauri/src/app_log.rs` performed synchronous `OpenOptions` + `writeln!` + `flush` directly on caller and Tokio worker threads.

## Decision

We forbid `unbounded_channel` on media, control, and diagnostic paths (`docs/tasks/26-quality-overhaul/AGENT_BRIEF.md` §3) and require every bounded channel to document and implement one of three explicit full-queue policies depending on data semantics:

1. **Backpressure (`send().await` with cancellation) — Stateful Deltas & Control Commands:**
   - Used for `FRAME_DISPATCH_CAPACITY = 4` (`src-tauri/src/session.rs`: `send_frame_batch`), session command channel (`mpsc::channel(256)` in `src-tauri/src/session.rs`), and TCP packet/control channels (`mpsc::channel(64)` in `crates/windows-host/src/host.rs` and `src-tauri/src/stream_client.rs`).
   - RFB `DirtyRect` batches are incremental deltas over a stateful client canvas; dropping a batch silently corrupts the screen until a full non-incremental refresh occurs. Blocking the reader via `send().await` stops socket reads, fills the OS TCP receive window, and prevents the writer from issuing further `FramebufferUpdateRequest`s.
   - Every awaiting send selects on a `CancellationToken` (`SessionTasks` / `Connection` shutdown with `TASK_SHUTDOWN_TIMEOUT = 500 ms` in `src-tauri/src/session.rs` and `CONNECTION_SHUTDOWN_TIMEOUT = 500 ms` in `crates/windows-host/src/host.rs`) so a stalled consumer never deadlocks session teardown.
2. **Coalesce (`try_send` + overflow merge) — Synchronous Non-Lossy Counters:**
   - Used for `FRAME_BARRIER_CAPACITY = 16` via `FrameBarrierQueue` (`src-tauri/src/session.rs`).
   - Because `FrameDecoder::read_framebuffer_update` invokes `on_frame_header` synchronously, it cannot `.await`. Dropping a barrier would leak `outstanding_requests` credits (`MAX_IN_FLIGHT_REQUESTS = 2`) and permanently stall the RFB request loop. When the 16-slot channel is full, `FrameBarrier::coalesce` merges the new barrier into a `Mutex<Option<FrameBarrier>>` overflow slot (summing `replies` while keeping the latest geometry, encoding, and dirty bounds) and signals a `tokio::sync::Notify`.
3. **Drop Newest (`try_send`) — Expendable Telemetry & Live-Edge Video:**
   - Used for `APP_LOG_CAPACITY = 256` (`src-tauri/src/app_log.rs`: `std::sync::mpsc::sync_channel` feeding the dedicated `orchard-app-log` background thread), RFB ping replies (`mpsc::channel(16)` in `crates/rfb-protocol/src/server.rs`), and live `MediaSink` video/timing `try_send` on TCP fallback (`crates/windows-host/src/host.rs`), where `ThreadedSender` also bounds `queue_frames: 4` and triggers `force_keyframe` (IDR) when a video frame is dropped.

## Consequences

- **Positive:** Memory usage per viewer session is strictly bounded by `FRAME_DISPATCH_CAPACITY` (4 frame batches) even when the WebView is minimized or frozen. Diagnostic logging never blocks Tokio workers or media threads.
- **Negative:** Every new `send().await` path must thread a `CancellationToken` or shutdown select branch to guarantee bounded teardown.

## Alternatives

- **Keep `unbounded_channel`:** Rejected; causes reproducible OOM growth under slow WebView consumption (`TAURI-01`).
- **Drop decoded RFB `DirtyRect` batches on full channel:** Rejected; leaves stale pixels on the viewer canvas because subsequent incremental updates assume prior rectangles were applied.
- **Replace `FrameBarrier` channel with `tokio::sync::watch` or `Notify` alone:** Considered in the WS-06 plan, but rejected during implementation because `watch` overwrites unread values—losing the cumulative `replies` count needed to decrement `outstanding_requests`.
