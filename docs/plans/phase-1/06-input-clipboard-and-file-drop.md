# 06 — Input, clipboard and file drop

Decision: D6 (file drop) in the [design](../../design/phase-1-mac-mini-from-windows.md).
Dependencies: 03-M1 (protocol), 03-M3 (viewer), 03-M7 (session window), 09 M5 (Rust Mac host) for M4.
Approved by the owner: destination `~/Downloads/Oyna/`, the limits below,
no per-transfer prompt for own devices.

## Goal

Typing on Windows does what a Mac user expects, text copied on one side pastes
on the other, and files dragged from Explorer onto the session window arrive in
the Mac's Downloads folder safely.

**User-visible outcome:** Ctrl+C / Ctrl+V / Ctrl+Tab work as Cmd shortcuts;
copy on the Mac, paste on Windows; drop three files on the window, see progress,
find them in Downloads → Oyna.

**Non-goals:** Mac → Windows file drag-out; folders (offered as "zip it first");
resumable transfers; rich clipboard (images, RTF, files on the clipboard);
universal clipboard across devices without a session; game-mode relative mouse
changes; host → viewer transfers.

## Current state (verified)

- **Key mapping:** `crates/mac-input-bridge` (`MacInputConfig { swap_ctrl_and_cmd,
  right_ctrl_is_terminal_ctrl, scroll_friction }`, `MacSystemGesture`), used by
  `src-tauri/src/stream_client.rs` (~line 2147: "Honour the same Ctrl/Cmd swap
  setting"). Keys travel as X11 keysyms (OYN1 type 5); the Mac maps keysyms to
  virtual key codes (`Input.swift`, `KeyMapping`, Control 0xFFE3/E4 → 59/62,
  Command 0xFFE7/E8 → 55/54).
- **Win/Alt-Tab capture:** `src-tauri/src/win_keyboard_hook.rs` (low-level hook).
- **Clipboard:** OYN1 type 14 UTF-8 text, `CLIPBOARD_LIMIT` 65,536
  (`crates/windows-host/src/protocol.rs:47`); viewer asks with control 23
  `clipboardRead`; Tauri commands `request_oyna_clipboard`,
  `send_oyna_clipboard`, `write_local_clipboard` (manual, not automatic).
  Mac side `HostClipboard.swift` (14 lines). Permission `clipboard` exists in Phase 0.
- **File transfer:** none on the wire. `ui/src/components/FileDropOverlay.tsx`
  is UI only; `FileChunk` in `crates/oyna-stream/src/protocol.rs:143` is not
  used by any shipping path. Permission `files` exists in the trust store.
- **Framing limits:** Rust reader rejects payloads > 16 MiB
  (`protocol.rs:351`); Swift > 8 MiB (`Server.swift:788`). Swift disconnects on
  unknown packet types (`Protocol.swift:195`).

## Design

### A. Ctrl/Cmd mapping (WinUI)

- Reuse `MacInputBridge` inside `crates/viewer` (`input.rs`); the WinUI pill's
  "Keys" menu sets `swap_ctrl_and_cmd` (default on when the host platform is
  macOS, from the trust store) and `right_ctrl_is_terminal_ctrl` (default on).
- Move `win_keyboard_hook.rs` into `crates/viewer` (Windows module), installed
  only while a session window is focused, so Win, Alt+Tab, Ctrl+Esc reach the
  Mac (as Cmd-Tab etc. via `MacSystemGesture`). Released on focus loss, and all
  held keys are released on the host (existing `releaseAll` on stream end, plus a
  new "release all" on focus loss: send key-ups for every key down).
- C# sends the scan code + extended flag (+ `VirtualKey` for logging). Rust
  maps scan code → DOM `code` string (new table in `crates/viewer/src/input.rs`,
  the standard USB-HID/Windows set-1 mapping) and then reuses
  `mac_input_bridge::keymap::map_physical_dom_code` / `map_special_dom_code`,
  which the Tauri path already feeds with DOM codes. Only
  `keysym_to_win_vk` (the reverse direction) exists in `crates/input-injector` today.

### A2. Keyboard layouts: physical keys + layout sync (owner decision)

- Keys are sent as **physical positions** (`hid_usage` in plan 10's key event,
  from the Windows scan code), so shortcuts and games use the same keys
  whatever the layout. The keysym stays in the message for older hosts.
- **Layout sync** (capability `layoutSync`): the viewer reports the active
  Windows input language when the session starts and on every change
  (`GetKeyboardLayout`, `WM_INPUTLANGCHANGE`) in OYN1 type **30
  `KEYBOARD_LAYOUT`**: `klid u32`, BCP-47 tag, layout name. The Mac host maps
  it to a macOS input source with a table (e.g. `00000409` US →
  `com.apple.keylayout.US`, `00000419` Russian → `com.apple.keylayout.RussianWin`,
  `00000443` Uzbek (Latin) and `00000843` Uzbek (Cyrillic) → the matching
  macOS Uzbek input sources (identifiers confirmed on macOS 14 and 27 in M1b), Spanish → `com.apple.keylayout.Spanish-ISO`), then
  `TISSelectInputSource` if that source is enabled. If it is not enabled, the
  viewer shows "Mac mini doesn't have Russian – PC enabled. Enable it?"; on yes
  the host calls `TISEnableInputSource`. Never changed silently; the Mac's
  previous input source is restored when the session ends.
- **Physical-key mapping on the Mac:** HID usage → macOS virtual key code
  (positional table including the ISO `<>`/`§` keys and JIS keys), posted with
  `CGEventCreateKeyboardEvent`; the active input source produces the letter.
- **"Type characters" mode** (pill → Keys) for mismatched layouts: sends the
  character instead (existing Unicode posting path).
- The login-window helper applies layout sync too, so a password typed at the
  login window uses the expected layout.

### B. Clipboard sync

- Automatic, text only, both directions, only with the `clipboard` permission:
  - Windows → Mac: on session window focus-in and on `Clipboard.ContentChanged`
    while focused, send type 14 if the text changed (hash compare).
  - Mac → Windows: the host already pushes type 14 on change when the viewer
    asked once (control 23); WinUI asks at session start and writes incoming
    text to the Windows clipboard only while the window is focused, else on next focus-in.
- Limit stays 64 KB (truncated on a character boundary, as today). A pill
  toggle turns sync off per session. No wire change.

### C. File transfer protocol (OYN1 additions, version 1)

Gate: host adds to its capabilities JSON
`"files": {"version": 1, "maxFileBytes": 4294967296, "maxTransferBytes": 17179869184, "maxFiles": 256, "chunk": 16384, "window": 1048576}`
only for **mutually authenticated device sessions whose device has the `files`
permission**, and for **one-off visitors once they are allowed control** (after
the 10 s delay, never in watch-only). Never for legacy `OPA1` sessions (plaintext sessions no longer exist, plan 13).
The viewer sends file packets only after seeing it.

All integers big-endian, in the standard 16-byte OYN1 header. Defined and
parsed only in `crates/protocol::files`.

| Type | Name | Direction | Payload |
|---|---|---|---|
| 20 | `FILE_OFFER` | viewer → host | `transfer_id u32, file_count u16, total_bytes u64`, then per file `size u64, name_len u16, name[name_len] (UTF-8)` |
| 21 | `FILE_REPLY` | host → viewer | `transfer_id u32, status u8, credit u32` (status 0 accepted, 1 declined, 2 no permission, 3 too large, 4 no space, 5 bad name, 6 busy) |
| 22 | `FILE_DATA` | viewer → host | `transfer_id u32, file_index u16, offset u64, bytes[≤ chunk]` |
| 23 | `FILE_CREDIT` | host → viewer | `transfer_id u32, credit u32` (bytes written to disk since last credit) |
| 24 | `FILE_CANCEL` | either | `transfer_id u32, reason u8` (0 user, 1 error, 2 disconnect) |
| 25 | `FILE_DONE` | host → viewer | `transfer_id u32, status u8, saved_count u16` (0 ok, 1 partial, 2 failed) |

Rules (enforced by the sans-IO `FileReceiver` / `FileSender` state machines):

- One active transfer per session in Phase 1 (`busy` otherwise).
- `FILE_DATA` must be in order per file (`offset` == bytes received), files in
  index order, never beyond the declared size or outstanding credit; any
  violation → `FILE_CANCEL(error)` and partial files deleted.
- A file is complete when `offset + len == size` (zero-length files complete on offer).
- **Names:** basename only; reject empty, `.` / `..`, any `/`, `\`, `:`, NUL or
  control character, leading `.`, longer than 255 UTF-8 bytes, or not valid
  UTF-8; normalise to NFC; on the Mac, also refuse names that collide
  case-insensitively within one offer. The viewer pre-checks to give a nice error.
- **Writing (host):** destination `~/Downloads/Oyna/` (created 0700).
  Partial file `.<name>.oynapart-<id>` opened with
  `open(O_CREAT|O_EXCL|O_WRONLY|O_NOFOLLOW|O_CLOEXEC, 0600)` relative to the
  destination directory fd (`openat`), so a symlinked component cannot redirect
  it. On completion `fsync`, set `com.apple.quarantine` (agent name
  "Oyna"), `renameat` to a free final name (`name (2).ext`, ...). Never
  opened, executed or revealed automatically; the host shows a notification
  with "Show in Finder".
- **Limits:** per file `maxFileBytes`; per transfer `maxTransferBytes`; reject
  if free space after the transfer would drop below 2 GiB.
- **Consent:** own devices with `files` → no prompt, a banner "Receiving 3
  files from ABUPC" with Cancel. **One-off visitors (owner decision): every
  transfer asks the person at the Mac** through `HostPrompter`
  ("<visitor> wants to send 2 files (14 MB): report.pdf, notes.txt. Only accept
  files you expect." Accept / Decline; no answer in 25 s = declined, status 1).
  Visitor transfers count against the one-hour cap, end with the session, and
  use the same names, limits, quarantine and no-auto-open rules. A headless host
  routes the prompt to trusted devices like other approvals.
- **Backpressure:** initial credit = window (1 MiB); the host grants credit
  after bytes are written; the sender never has more than the window in flight.
- **Fairness on the single TCP connection:** the viewer's writer keeps two
  queues: control/input (mouse, key, NACK, feedback, clipboard, viewport) is
  always drained first; `FILE_DATA` is written only when the control queue is
  empty, one 16 KiB chunk at a time. File data is paced to
  `max(1 Mbps, 0.5 × (ABR link estimate − current video bitrate))`, so video
  and input keep their share on 2.4 GHz. (One 16 KiB chunk at 20 Mbps is about
  6.5 ms of head-of-line delay.)
- **Cancellation:** either side sends `FILE_CANCEL`; the host deletes partial
  files of the transfer; session close = cancel with reason 2.
- **Integrity:** TLS already authenticates every byte; no extra hash in v1.

### Where the code runs

- `crates/protocol::files` — codecs + `FileReceiver` (sans-IO: `on_packet(type,
  payload, &mut dyn FileSink) -> Vec<OutPacket>`) + `FileSender` (offer
  building, chunking, credit, pacing decisions) + name validation.
- `crates/protocol::files::fs_sink` (`cfg(unix)`) — the `openat`/`O_NOFOLLOW`
  file sink, quarantine xattr via `libc`, free-space check via `statvfs`.
- **Hosts:** `crates/host` drives `FileReceiver` in the session loop for both
  the Mac and Windows hosts; the platform backend supplies the file sink and the
  "receiving files" notification. The frozen Swift host never advertises `files`.
- **Windows host** (`crates/windows-host`): same receiver with a Windows file
  sink (`CreateFileW` with `CREATE_NEW`, `FILE_FLAG_OPEN_REPARSE_POINT`, Mark of
  the Web `Zone.Identifier` stream) — M6, optional for Phase 1.
- **Viewer:** `crates/viewer` `SessionHandle::send_files(paths) -> TransferHandle`
  (progress events, cancel), reading files with a bounded buffer pool.
- **WinUI:** `SessionWindow` handles `DragOver`/`Drop` (`StorageItems`),
  shows a copy cursor only when the capability is present, otherwise
  "This Mac can't receive files" (honest state). Progress in the pill; Cancel.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Ctrl/Cmd mapping + keyboard hook in `crates/viewer`; WinUI key handling; release-all on focus loss | Unit: mapping table (Ctrl+C → Cmd+C, right Ctrl stays Ctrl), stuck-key release | Copy/paste/Cmd-Tab/Spotlight on the Mac from Windows; no stuck modifiers after Alt-Tab away |
| M1b | Physical keys + layout sync: HID usage tables (Windows scan code → HID; HID → macOS key code), `KEYBOARD_LAYOUT` (30) and the KLID → input-source table, enable prompt, restore on session end | Unit: tables round-trip, every KLID in the table maps, restore logic | Russian, Uzbek (Latin and Cyrillic), Spanish and US layouts on Windows type the same letters on the Mac; Cmd shortcuts unchanged |
| M2 | Automatic text clipboard in WinUI both ways, permission-gated | Unit: change detection, truncation at 64 KB on char boundary | Copy 10 KB of Cyrillic text both ways |
| M3 | `crates/protocol::files` codecs, validation, `FileReceiver`/`FileSender` state machines; fuzz target | Unit: every status, one-off prompt decline/timeout, ordering violations, credit overrun, name table (traversal, NUL, RTL override, NFC/NFD, 255-byte limit); `fuzz/fuzz_targets/files.rs` | n/a |
| M4 | Unix fs sink; `crates/host` handles 20/22/24 and advertises `files` for permitted device sessions; Mac banner + notification through `HostObserver` | `cargo test` with tempdir: symlink in destination refused, partial deleted on cancel, quarantine xattr set, collision naming; engine test with a fake viewer | A Rust test client sends 1 GB to the Mac; checksum matches; Finder shows quarantine |
| M5 | Viewer `send_files` with pacing and priority writer; WinUI drop UI, progress, cancel | Unit: writer prioritisation (input never waits behind > 1 chunk), pacing math | Drop 3 files (1 KB, 200 MB, 2 GB) over 5 GHz and throttled 2.4 GHz; measure input latency during transfer |
| M6 | Windows host file sink with Mark of the Web (the engine logic is shared, so this is only the sink) | Unit: Windows sink | Honor/Mac viewer later; Phase 1 checks with a test client |

## File map

New: `crates/protocol/src/files/{mod.rs, codec.rs, names.rs, receiver.rs,
sender.rs, fs_unix.rs, fs_windows.rs}`; `crates/viewer/src/{input.rs,
keyboard_hook_windows.rs, clipboard.rs, transfer.rs, writer.rs}`;
`fuzz/fuzz_targets/files.rs`; `crates/host/src/files.rs`;
`macos-host/App/Sources/HostApp/FileReceiveBanner.swift`;
`windows-app/Oyna.WinUI/Views/TransferPill.xaml(.cs)`.

Modified: `crates/host/src/{session.rs, capabilities.rs}`; `crates/host-ffi`
(transfer events for the banner); `apple-client-core/Sources/OynaStreamCore/HostFeatures.swift`
(optional `files` field, decoded leniently); `crates/windows-host` (sink, M6); `src-tauri/src/win_keyboard_hook.rs` (moved);
`windows-app/.../SessionWindow.xaml(.cs)`; `fuzz/Cargo.toml`.

## Test plan

- Unit and fuzz as above; `cargo test --workspace --exclude oyna-tauri`;
  fuzz for 10 minutes per target in the nightly rig run (plan 08).
- Security review checklist for M4: traversal, symlink races (`openat` on a
  directory fd), resource exhaustion (credit, max files, free space), no auto-open,
  no secrets or full paths in logs (log the transfer id and sizes only).
- Hardware: Windows PC → Mac mini, Ethernet, 5 GHz, throttled 2.4 GHz.
- Measure: throughput (target ≥ 80% of `iperf3` TCP on the link while idle),
  input latency during a transfer (≤ +10 ms p95 vs no transfer), video freezes
  during transfer (none > 200 ms at 3% loss).

## Compatibility and rollback

OYN1 types 1–19 unchanged; 20–25 exist only after the `files` capability.
Hosts without it (all current Swift, Windows and Android hosts) never receive
them. `HostFeatures` decoders ignore unknown keys (verify in Swift and Kotlin
before M4; if not, add lenient decoding first). OYN2 untouched. No Tauri IPC
change (Tauri keeps manual clipboard; file drop stays unwired there). Rollback:
host stops advertising `files`.

## Risks

- TCP head-of-line blocking hurts input on weak Wi-Fi → priority writer, small
  chunks, pacing; QUIC streams fix it later (non-goal).
- Keyboard hook interferes with Windows shortcuts outside the window → install
  only while focused; Ctrl+Alt+Del is never capturable (documented).
- Clipboard loops (A→B→A) → hash compare, ignore echoes for 1 s.

## Open questions / decisions for the user

Decided (2026-10-31): `~/Downloads/Oyna/`; 4 GiB per file, 16 GiB and
256 files per transfer; own devices get a banner with Cancel, no prompt.

Decided (2026-10-31): one-off visitors may send files after the person at the
Mac accepts each transfer.
