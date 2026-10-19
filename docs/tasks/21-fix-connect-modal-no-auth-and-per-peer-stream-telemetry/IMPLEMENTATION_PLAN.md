# Task 21: Fix `ConnectModal` Blocking `"No Auth (Open)"` Hosts and Isolate Per-Peer `StreamEngine` Telemetry in Multi-Peer Matrix View

## 1. Objective
Fix two UX and architecture defects discovered during the Round 6 audit:
1. [`ui/src/components/ConnectModal.tsx`](../../../ui/src/components/ConnectModal.tsx) (line 153) places the HTML5 `required` attribute on the `Password / Access PIN` input field, which blocks users from submitting the form when connecting to an OrchardPane Host (or VNC server) configured with **`"No Auth (Open)"`** (`HostAuthMode::None`, RFB Security Type 1).
2. [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) (lines 27, 492–521) shares a single global `StreamEngine` across all connected sessions. When 2 to 4 peers are viewed simultaneously in `1x2` or `2x2` Multi-Peer Matrix View, their FPS, bandwidth, decode time, and `Pong` RTT overwrite each other in the same `StreamEngine` instance.

---

## 2. Root-Cause Audit

### 2.1 `ConnectModal.tsx` Rejects Empty Password for `"No Auth (Open)"` Hosts
- In [`ui/src/components/HostControlPanel.tsx`](../../../ui/src/components/HostControlPanel.tsx) (lines 340–355), a host can start sharing with `"No Auth (Open)"` (`HostAuthMode::None`).
- However, in [`ui/src/components/ConnectModal.tsx`](../../../ui/src/components/ConnectModal.tsx) (lines 148–155):
  ```tsx
  <input
    type="password"
    value={password}
    onChange={(e) => setPassword(e.target.value)}
    required
  />
  ```
- Because `required` is set, the browser refuses to submit `ConnectModal` when `password` is `""`, forcing the user to type a dummy character just to connect to an open host.

### 2.2 Global `StreamEngine` Mixes Telemetry Across Peers in `1x2` / `2x2` Matrix View
- In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (line 88), `MacSessionHandle` does not store its `stream_engine: Arc<Mutex<StreamEngine>>` field publicly, and `AppState` (`main.rs` L27) passes a clone of one global `state.stream_engine` into every `MacSessionHandle::spawn` call (`main.rs` L59–60).
- In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (lines 97, 211), `invoke("get_streaming_metrics")` and `invoke("set_streaming_quality_mode", { mode })` do not pass `macId`, so every viewport displays blended metrics from all active peers.

---

## 3. Step-by-Step Implementation Plan

### Step 3.1: Allow Blank Password in `ConnectModal.tsx` for `"No Auth (Open)"` Hosts

1. In [`ui/src/components/ConnectModal.tsx`](../../../ui/src/components/ConnectModal.tsx) (lines 147–155):
   - Remove `required` from the password `<input>`.
   - Add a clear placeholder: `placeholder="Enter password/PIN, or leave blank for No Auth (Open)"`.
   - Update the label to `"Password / Access PIN (Optional for Open Hosts)"`.

### Step 3.2: Isolate `StreamEngine` Per Session (`src-tauri/src/session.rs`, `src-tauri/src/main.rs`, `ui/src/components/MacViewport.tsx`)

1. In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs):
   - Add `pub stream_engine: Arc<Mutex<StreamEngine>>` to `MacSessionHandle` (around line 88).
   - Inside `MacSessionHandle::spawn`, initialize a fresh per-session `StreamEngine::new(server_init.width as u32, server_init.height as u32, StreamingQualityMode::BalancedAdaptive)` (or use the passed `stream_engine` initialized per peer in `connect_mac`) and store `stream_engine` on `MacSessionHandle`.
   - Also when `DecodedUpdate::Resized { width, height }` arrives (`session.rs` L327), update `engine_reader.lock().await` dimensions if applicable.
2. In [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs):
   - In `connect_mac` (line 59), create a dedicated `Arc::new(Mutex::new(StreamEngine::new(1920, 1080, StreamingQualityMode::BalancedAdaptive)))` for each new session instead of sharing `state.stream_engine`.
   - Update `get_streaming_metrics` (line 516) to accept `mac_id: Option<String>`:
     - If `mac_id` is `Some(id)` and exists in `state.sessions`, return `handle.stream_engine.lock().await.get_metrics()`.
     - Otherwise fall back to `state.stream_engine.lock().await.get_metrics()`.
   - Update `set_streaming_quality_mode` (line 492) to accept `mac_id: Option<String>`:
     - If `mac_id` is `Some(id)`, update that session's `handle.stream_engine` and send `SessionCommand::SetQualityMode(mode_str)` only to that session; if `None`, apply to all sessions as before.
3. In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx):
   - In the telemetry polling `useEffect` (line 97), pass `{ macId }`:
     ```ts
     invoke<StreamingMetrics>("get_streaming_metrics", { macId })
     ```
   - In `handleQualityModeChange` (line 211), pass `{ macId, mode }`:
     ```ts
     await invoke("set_streaming_quality_mode", { macId, mode });
     ```

---

## 4. Verification Criteria
1. Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` with 0 warnings.
2. Run `npm run typecheck`, `npm run lint`, and `npm run build` in `ui/` with 0 errors and 0 warnings.
