# Task 23 — Multi-Viewport Frame Fan-Out, Real-Time Audio Delivery & Auto-Reconnect

## Objective

Close the remaining viewer-side gaps identified by live end-to-end testing against a real
macOS Screen Sharing host (Windows → Mac mini over LAN):

1. **One frame channel per session was last-writer-wins.** `MacSessionHandle.frame_channel`
   was a single `Option<Channel>`; any second viewport (or a remounting one) clobbered the
   previous channel, silently starving the older viewport. There was also no way to detach a
   channel when a viewport unmounted.
2. **Audio PCM crossed the webview IPC as a JSON number array.** Every byte became up to
   four characters plus a comma (~5x payload growth) and JSON parsing of thousands of
   array elements per packet — far too slow for real-time audio. The WebAudio player also
   only filled channel 0, so stereo streams played right-channel-silent.
3. **An unexpected drop left the peer idle forever.** There was no reconnect logic: any
   network blip required the user to click Connect again manually.

## Changes

### 1. Keyed frame-channel fan-out (`src-tauri/src/session.rs`, `src-tauri/src/main.rs`)

- `MacSessionHandle.frame_channel: Arc<Mutex<Option<Channel>>>` →
  `frame_channels: FrameChannels = Arc<Mutex<HashMap<String, Channel>>>` keyed by a
  client-generated `channel_id`.
- New `broadcast_frame(&FrameChannels, Vec<u8>) -> usize` helper sends one packed frame to
  every attached channel (owned payload for the last send, clone for the rest), drops
  channels whose webview send fails, and reports how many viewports received the frame.
  The legacy `mac-frame-update` event fallback now fires only when **zero** channels are
  attached (delivered == 0).
- The multicast receiver path shares the same fan-out helper (no per-viewport clone of the
  reassembled payload).
- `stream_frames` takes `channel_id` and inserts into the map; new `detach_frame_stream`
  command removes exactly one channel.
- `MacViewport.tsx` generates a fresh id per attach
  (`vp-<random>-<seq>`), passes it to `stream_frames`, and calls `detach_frame_stream` in
  the effect cleanup. A fresh id per attach means a stale detach from a StrictMode remount
  or `macId` switch can never remove a newer channel.

### 2. Efficient, correct audio playback (`src-tauri/src/session.rs`, `MacViewport.tsx`)

- `peer-audio-frame` now carries `pcm_i16_le_base64` (standard base64, via the workspace
  `base64` crate) instead of a JSON byte array — ~33% overhead instead of ~400%, and no
  per-element JSON parse.
- The WebAudio handler decodes base64 once and fills **every** channel of the
  `AudioBuffer` (`int16[i * channels + ch]`), so stereo streams no longer play
  right-channel-silent.

### 3. Auto-reconnect with exponential backoff (`ui/src/App.tsx`)

- The Rust reader already suppresses `peer-disconnected` for locally-initiated
  disconnects, so any event reaching the UI is an unexpected drop.
- On `peer-disconnected` for a peer with a stored credential
  (`hasSavedPassword`), schedule a retry: 1s, 2s, 4s, 8s, 10s, 10s (max 6 attempts).
  Each attempt reads the password from the OS keyring (`get_saved_password`) and calls
  `connect_mac` with the saved host/port/username; success restores `connected: true`
  (viewport re-attaches with a fresh channel id and requests a full refresh).
- `cancelAutoReconnect` runs on manual disconnect, peer removal, and manual connect so a
  user-initiated action never races a retry timer.
- The error banner reports `Connection to <peer> lost — reconnecting (attempt N/6)…`
  while retrying and clears on success.

## Verification

- `cargo clippy --workspace --all-targets -- -D warnings` clean.
- `cargo test --workspace --exclude orchardpane-tauri` — 67/67 passing.
- `npm run typecheck` + `npm run lint` (eslint, `--max-warnings 0`) clean.
- Live Windows → macOS (Screen Sharing) end-to-end via WebView2 CDP:
  - connect: `Peer connected successfully` → `Attached binary frame stream channel`
    (~10 ms), full refresh deferred to the next frame barrier, 23 FPS sustained,
    1.5 ms RTT, decode 0.0028 ms.
  - layout switch 1x1 → 1x2: log shows `Detached binary frame stream channel
    channel_id=vp-…-1` followed by a fresh attach; stream renders in the new viewport.
  - auto-reconnect: synthetic drop event → detach, retry exactly 1s later
    (`Connecting to peer …`), clean replace of the old session, new attach, `LIVE`
    restored with frames flowing (200 → 304 frames).
  - manual disconnect: clean teardown, no retry scheduled (verified over 5s window).
