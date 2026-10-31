# WS-02 — RFB Protocol Hardening

**Branch:** `quality/ws02-rfb-hardening` · **Wave:** 1 · **Priority: start first**

## Goal

No byte sequence from a peer can crash, desynchronize or hang an RFB host or viewer, or
let a view-only guest inject input. Every parser has bounds, every wait has a deadline,
and every message type has a fuzz target.

## Owns

`crates/rfb-protocol/**`, `fuzz/fuzz_targets/rfb_*.rs` (new). You may append `[[bin]]`
entries and an `oyna-rfb-protocol` path dependency to `fuzz/Cargo.toml`. WS-04 also
appends there; keep both sides on rebase.

## Findings

RUST-01, RUST-07, RUST-08, RUST-10 (RFB part), PERF-7 (ZRLE part), and the RFB half of PERF-3.

## Steps

### 1. A shared limits module
Create `crates/rfb-protocol/src/limits.rs` with named constants and one doc line each:

```rust
/// Largest clipboard text accepted from a peer (bytes).
pub const MAX_CUT_TEXT_LEN: u32 = 1 << 20;          // 1 MiB
/// Largest single file-transfer chunk (bytes).
pub const MAX_FILE_CHUNK_LEN: u32 = 4 << 20;        // 4 MiB
/// Largest OynaWireControl (msg 252) payload.
pub const MAX_WIRE_CONTROL_LEN: u32 = 64 << 10;     // 64 KiB
/// Largest server reason / desktop-name string.
pub const MAX_REASON_LEN: u32 = 4096;
pub const MAX_DESKTOP_NAME_LEN: u32 = 1024;
/// Handshake and idle-read deadlines.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
```

Check the real sizes the app sends (the file-transfer chunk size in `src-tauri` and
`ui/src/components/FileDropOverlay.tsx`) so the caps don't break legitimate traffic.

### 2. Reject before you allocate (RUST-01, RUST-08)
Add one helper, and use it at every length-prefixed read in `server.rs` and `lib.rs`:

```rust
async fn read_bounded<R: AsyncRead + Unpin>(
    r: &mut R, len: u32, max: u32, what: &'static str,
) -> Result<Vec<u8>, RfbError> {
    if len > max {
        return Err(RfbError::MessageTooLarge { what, len, max });
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}
```

- `ClientCutText` (msg 6), `FileChunk` (251) and `OynaWireControl` (252): an oversized
  message **ends the session** with a `tracing::warn!` that includes the peer and the
  length. Don't clamp and continue.
- Client side (`lib.rs` reason and name reads): there the excess bytes are discarded
  with `tokio::io::copy(&mut (&mut r).take(excess), &mut tokio::io::sink())`, because the
  server is semi-trusted. Truncate the *string* instead of failing the connection.
- **View-only enforcement:** collect every client → server message type that changes
  host state (pointer, key, cut text, file chunk, wire controls that switch displays
  or quality). Check the view-only flag in one place, a
  `fn requires_control(msg_type) -> bool`, before dispatch. Read **and discard** the
  payload of a rejected message, so the stream stays in sync.

### 3. Bounds-checked rect math (RUST-07)
- `encode_oyna_xor_rect`, `FrameDecoder::extract_rect` and any `blit`: validate
  `x + w <= fb_w && y + h <= fb_h` with `checked_add`, and that
  `offset + row_bytes <= buf.len()`, before slicing. Use `.get(a..b)` and return
  `RfbError::RectOutOfBounds`.
- Add a `Rect::checked_within(fb: Size) -> Option<Rect>` helper. Don't sprinkle
  ad-hoc checks.

### 4. Deadlines (RUST-10, RFB side)
- Wrap the server handshake (version → security → ClientInit) in
  `tokio::time::timeout(HANDSHAKE_TIMEOUT, ...)`.
- Server per-client idle: if no message arrives for N seconds (configurable, default 60 s;
  viewers send `FramebufferUpdateRequest` constantly), drop the client and free its slot.
  Check how this interacts with view-only viewers that are only watching.
- Client side: the handshake timeout too, so a black-holed host doesn't hang the UI.

### 5. Hot-path wins (PERF-7, PERF-3 RFB part)
- ZRLE palette scan: stop as soon as the unique-color count exceeds 16. Use a small fixed
  array, not a `HashSet`, for at most 16 entries.
- If `ServerFrame` clones the full frame per viewer, change it to `Arc<[u8]>` or
  `bytes::Bytes`. This is visible in `windows-host` and `src-tauri` call sites. If
  changing the type there is required, add the new API **alongside** the old one, and
  file a cross-workstream request to WS-05/WS-06 to switch over.
- Add a criterion bench `benches/zrle.rs` (photo-like vs text-like 64×64 tiles). Record
  the numbers before and after in the PR.

### 6. Fuzz targets
New in `fuzz/fuzz_targets/`:
- `rfb_server_messages.rs`: feed arbitrary bytes as a client byte stream into the server
  message loop over an in-memory duplex (`tokio::io::duplex`). Use a current-thread
  runtime inside the target.
- `rfb_client_decoder.rs`: feed arbitrary `FramebufferUpdate` bytes into
  `FrameDecoder` with a small framebuffer (for example 64×48).
- `rfb_handshake.rs`: both sides of the handshake.

Cap allocations: run with `-rss_limit_mb=512`, so an allocation bomb shows up as a crash.

## Tests to add (in `crates/rfb-protocol`)

- `rejects_oversized_cut_text`, `rejects_oversized_file_chunk`,
  `rejects_oversized_wire_control`: a 4 GiB length header ends the session with no
  big allocation. Assert by checking the returned error.
- `view_only_cannot_inject_after_oversized_control`: the desync regression for RUST-08.
- `view_only_rejects_file_chunk`, `view_only_rejects_key_and_pointer`.
- `extract_rect_out_of_bounds_errors`, `xor_rect_out_of_bounds_errors`.
- `handshake_times_out` (with `tokio::time::pause()`).

## Verify

```bash
cargo test -p oyna-rfb-protocol
```

```bash
cargo +nightly fuzz run rfb_server_messages -- -max_total_time=120 -rss_limit_mb=512
```

Plus the standard gates in AGENT_BRIEF §4.

## Done when

All the listed tests pass. Each new fuzz target runs for 120 s locally with no
findings. A live session against a real macOS host still works. Run
`npm run tauri:dev`, connect, type, paste and transfer a file, and note the result
in the PR.
