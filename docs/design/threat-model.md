# Oyna Threat Model

**Status:** Living document (Task 26 Quality Overhaul, 2026-10-28)  
**Scope:** Rust domain crates (`crates/*`), Tauri desktop shell (`src-tauri/`), and cross-platform wire protocols (`RFB 3.8`, `OYN1`, `OYN2`, `OPA1`/`OPA2`, `OPMC`).

---

## 1. Who Is on the LAN (Trust Boundary)

Oyna streams desktop and mobile screens, audio, input, clipboard text, and file chunks across a local network. A session connects a **host** (`crates/windows-host/`, `crates/rfb-protocol/src/server.rs`, `macos-host/`, `android-client/.../ScreenHostService.kt`) and a **viewer** (`src-tauri/`, `apple-client-core/`, `macos-client/`, `ios-client/`, `android-client/.../StreamClient.kt`).

**The LAN is untrusted.** Any device on the same Wi-Fi or Ethernet segment (shared office, coffee shop, hotel, or home LAN with an untrusted IoT/guest device) can:

1. **Discover and connect:** Observe mDNS advertisements (`_rfb._tcp`, `_oyna._tcp` in `crates/bonjour-discovery/src/lib.rs`) and open TCP connections or send UDP datagrams to any listening host or viewer port.
2. **Eavesdrop and replay:** Passively capture all unencrypted TCP (`RFB`, un-paired `OYN1`) and UDP (`OYN2`, multicast `239.255.77.88:5991`) traffic, or replay captured UDP media/uplink datagrams.
3. **Actively interpose (MITM):** Spoof mDNS/ARP or intercept connections during first-time pairing, terminating TLS with a self-signed certificate on the viewer leg while opening a second connection to the real host.

Because release builds configure `panic = "abort"` (`Cargo.toml`), any panicking slice index, integer overflow in `modpow`, or unchecked wire-length allocation (`vec![0u8; len]`) is an immediate single-packet remote crash.

---

## 2. Malicious Viewer → Host

A hostile or compromised viewer (authenticated or unauthenticated) can attempt to crash the host, exhaust memory/slots, or escape permission boundaries:

- **Allocation bombs:** Sending a multi-gigabyte `u32` length prefix in RFB `ClientCutText` (msg 6), `FileChunk` (msg 251), `OynaWireControl` (msg 252), `SetEncodings` (msg 2), or an `OYN1` packet header.
  - *Mitigation:* `read_bounded` in `crates/rfb-protocol/src/server.rs` checks every wire length against `MAX_CUT_TEXT_LEN` (1 MiB), `MAX_FILE_CHUNK_LEN` (4 MiB), and `MAX_WIRE_CONTROL_LEN` (64 KiB) in `crates/rfb-protocol/src/limits.rs` **before** allocating, and returns `RfbError::MessageTooLarge` to close the session. `SetEncodings` uses `checked_mul(4)`. `OYN1` `read_packet` in `crates/windows-host/src/protocol.rs` caps payloads at 16 MiB and clipboard writes at `CLIPBOARD_LIMIT` (64 KiB).
- **Stream desynchronization (clamping attack):** Sending an `OynaWireControl` (msg 252) payload larger than 64 KiB so a server that clamps the read length parses the leftover tail bytes as new `KeyEvent`/`PointerEvent` messages (RUST-08).
  - *Mitigation:* `crates/rfb-protocol/src/server.rs` never clamps client messages; `read_bounded` rejects oversized lengths and closes the socket.
- **Slot starvation (slowloris):** Opening `--max-viewers` (default 4) idle TCP connections and never sending a handshake or hello (RUST-10).
  - *Mitigation:* `crates/rfb-protocol/src/server.rs` wraps `server_handshake` in `HANDSHAKE_TIMEOUT` (10 s) and client reads in `DEFAULT_IDLE_TIMEOUT` (60 s, `crates/rfb-protocol/src/limits.rs`). `crates/windows-host/src/host.rs` guards slot ownership with the RAII `ViewerSlot` guard, bounds TLS pairing with `AUTH_TIMEOUT` (10 s), bounds the initial hello with `HELLO_TIMEOUT` (10 s), bounds busy rejections to 5 s, and enforces `IDLE_TIMEOUT` (15 s) once keepalives (`TYPE_PING` or `TYPE_FEEDBACK`) are observed.
- **Control channel flooding:** Flooding `OynaWireControl::Ping` to block the reader loop.
  - *Mitigation:* `crates/rfb-protocol/src/server.rs` enqueues pong replies over a bounded 16-slot channel via `pong_tx.try_send`, dropping excess probes without stalling the reader.

---

## 3. Malicious Host → Viewer

A viewer connecting to an untrusted or compromised host parses complex media, decompression, and control streams:

- **Tile decompression bombs:** Sending a 4 GiB uncompressed length in the 5-byte tile header or a forged 4-byte prepended size inside an LZ4 block (RUST-04).
  - *Mitigation:* `ZstdDeltaTileDecoder::decode_tile_with_max` in `crates/oyna-stream/src/tile_codec.rs` caps uncompressed output at `MAX_TILE_BYTES` (`64 * 64 * 4 = 16 KiB` by default) before allocating, treats the LZ4 4-byte prefix as advisory (`decompress_lz4` verifies `embedded_len <= max_tile_bytes` and `embedded_len == header_len` before calling `lz4_flex::block::decompress_into`), and verifies exact output lengths for Zstd and XOR deltas.
- **RFB framebuffer, rectangle, and zlib bombs:** Advertising a `65535 × 65535` canvas or rectangle header, or sending a multi-megabyte compressed blob for a tiny rectangle (`RFB-FUZZ-01`, `RFB-FUZZ-02`).
  - *Mitigation:* `crates/rfb-protocol/src/decoder.rs` enforces `MAX_FRAMEBUFFER_DIMENSION` (16,384), `MAX_FRAMEBUFFER_PIXELS` (16,384 × 8,192 = 512 MiB RGBA), and `MAX_CURSOR_PIXELS` (256 × 256). Framebuffer rectangles exceeding `self.width` or `self.height` are rejected with `RfbError::RectOutOfBounds` before allocation; network reads grow incrementally in `READ_CHUNK_BYTES` (64 KiB) chunks via `read_exact_dynamic`; compressed blobs are capped by `compressed_rect_limit`; and `extract_rect` uses checked bounds (`crates/rfb-protocol/src/geometry.rs`).
- **Cryptographic parameter traps in ARD (`SecurityType 30`):** Sending a zero or 1 Diffie-Hellman modulus `p`, which panics `num-bigint`'s `BigUint::modpow` (`RFB-FUZZ-03`).
  - *Mitigation:* `authenticate_apple_ard` and `build_ard_auth_payload` in `crates/rfb-protocol/src/auth.rs` require `key_len` in `1..=1024`, `p > 1`, and `generator >= 2` before exponentiation.
- **Oversized server strings:** Sending huge `reason` or `desktop_name` strings during handshake (RUST-08 client side).
  - *Mitigation:* `read_len_prefixed_string` in `crates/rfb-protocol/src/lib.rs` reads at most `MAX_REASON_LEN` (4,096) or `MAX_DESKTOP_NAME_LEN` (1,024) bytes (`crates/rfb-protocol/src/limits.rs`) and drains any excess bytes to `tokio::io::sink()` so the stream stays aligned.
- **Multicast & OYN2 reassembly exhaustion:** Sending UDP packets with `k == 0`, out-of-bounds `chunk_index`, changing group shapes, or opening thousands of incomplete FEC groups (RUST-09).
  - *Mitigation:* `FecDecoder::ingest_packet` and `MulticastReceiver::recv_packet` in `crates/oyna-stream/src/multicast.rs` validate `k > 0`, shard indices, and `MAX_CHUNK_SIZE` (4,096), and call `FecDecoder::prune(MAX_OPEN_GROUPS = 256)` (`MAX_COMPLETED_GROUPS = 4,096`). `run_multicast_receiver` in `src-tauri/src/session.rs` caps reassembled frames at `MAX_MULTICAST_FRAME_BYTES` (32 MiB). OYN2 `PacketHeader::parse` and `FrameAssembler` (`crates/oyna-transport/src/{packet,reassembler}.rs`) enforce `MAX_FRAME_SIZE` (64 MiB) and bound concurrent incomplete frames to 8.
- **WebView IPC queue exhaustion and half-open freezes:** Flooding frames faster than the WebView renders (TAURI-01) or going silent on TCP (TAURI-02).
  - *Mitigation:* `src-tauri/src/session.rs` bounds decoded rects (`FRAME_DISPATCH_CAPACITY = 4`, backpressure) and barriers (`FRAME_BARRIER_CAPACITY = 16`, coalesce). `src-tauri/src/stream_client.rs` enforces `PEER_IDLE_TIMEOUT` (20 s), `STREAM_WRITE_TIMEOUT` (10 s), and a 16 MiB `OYN1` packet cap.

---

## 4. What Pairing Protects and What It Does Not

### Stored Pairings (`OPA1` over Pinned TLS 1.3 + `OYN2` AES-256-GCM)
Once paired, a `PairingKey` (`crates/pairing/src/lib.rs`) stores the 32-byte `SHA-256` fingerprint of the host's self-signed DER leaf certificate plus a 32-byte secret token.
- **Control channel:** `PinnedVerifier::verify_server_cert` rejects any TLS 1.3 certificate whose hash does not match the pinned fingerprint in constant time (`constant_time_eq`). The client then proves possession of the 32-byte token (`OPA1`).
- **UDP media & uplink:** Paired `OYN2` sessions seal every video/audio/parity datagram and uplink NACK with AES-256-GCM (`crates/oyna-transport/src/crypto.rs`), using separate downlink/uplink keys derived via HKDF-SHA256 from the pairing token and a fresh 16-byte per-session host nonce (`derive_session_media_key`, `derive_session_uplink_key`, `docs/design/oyn2-session-keys.md`), plus a 128-packet `ReplayWindow` (`crates/oyna-transport/src/crypto.rs`).

### First-Time PIN Enrolment (`OPA2` / Pairing v2 vs. Legacy `OPA1`)
- **Pairing v2 (`OPA2`):** Implemented in `crates/pairing/src/v2.rs` and `crates/pairing/src/ffi.rs` (`docs/design/pairing-v2.md`), wired into `crates/windows-host/src/host.rs`, and used by the Tauri viewer for PIN credentials in `src-tauri/src/stream_client.rs` (`open_paired_v2`). Also implemented in Swift (`apple-client-core`, `macos-host`) and Kotlin (`android-client`) via the shared Rust C ABI and JNI bridge (WS-03b merged; 15/15 interop cases pass). Runs **CPace-Ristretto255/SHA-512** (`pake-cpace 0.1.7`) inside TLS 1.3, binding the PAKE associated data and transcript to the certificate hash observed by each peer (`Hs'` on client, `Hs` on host), `client_id`, and `host_id`, followed by constant-time HMAC-SHA256 key confirmation (`OPC2`/`OPS2`). A successful Tauri enrolment stores the returned fingerprint+token in the OS keychain through `src-tauri/src/storage.rs`; there is no plaintext fallback. While hosting in PIN mode, the host maintains a valid PIN at all times, emitting `host-pin-updated` on startup, successful pairing, 120 s expiry, and 5 failed attempts, and supports manual rotation via `rotate_host_pin` (WS-03c backend, WS-08c phase 2 UI). The host logs only `attempts_remaining` and the error kind on a failed PIN attempt; the live PIN is never a tracing field.
  - **Protects against:** Passive offline PIN guessing (transcript contains no PIN-verifiable hash), active MITM certificate swapping (divergent `Hs' != Hs` causes confirmation failure without leaking the PIN), online brute force (`PinTracker` enforces single-use PINs, 120 s expiry, and rotation after 5 failed attempts), and post-enrolment PIN compromise (the 32-byte long-term token is derived from the ephemeral PAKE output via HKDF-SHA256, never from the PIN).
- **What Pairing Does NOT Protect (Legacy `OPA1` Exposure):**
  - **Legacy `OPA1` PIN mode:** In `OPA1` PIN mode (`PairingKey::from_pin` in `crates/pairing/src/lib.rs`), the client accepts *any* TLS certificate (`PinnedVerifier` returns `assertion()` when `is_pin` is true) and sends `SHA-256("oyna-token-pin:" || pin)`. An active MITM or passive attacker who captures that 32-byte hash can test all $10^6$ 6-digit PINs offline in milliseconds, and—because the `OPA1` PIN token is deterministic—gains permanent access until the host's PIN identity is replaced. legacy OPA1 stays brute-forceable while allow_legacy_pairing is true (default). However, v2 clients using `open_paired_v2` never silently fall back to `OPA1`; when connecting to legacy-only hosts, the desktop viewer presents an explicit legacy-pairing consent dialog warning that a PIN sent this way can be intercepted on the LAN (WS-08c phase 1) before allowing a single retry with `allowLegacyPairing: true`.
  - **Unpaired / legacy modes and RFB auth:** Unpaired `OYN1`/`OYN2` (`pairing: None` in `crates/windows-host/src/host.rs`), `HostAuthMode::None` (`crates/rfb-protocol/src/server.rs`), and LAN multicast (`239.255.77.88:5991` in `crates/oyna-stream/src/multicast.rs`) provide **no encryption or authentication**. Standard RFB `SecurityType 2` (VNC DES, 8-char password in `crates/rfb-protocol/src/auth.rs`) and `SecurityType 30` (ARD DH without certificate pinning) do not stop an active LAN MITM.

### Three-Tier Trust Model (`crates/core/src/trust/`, `crates/core/src/features.rs`)

Device trust in `crates/core` uses three tiers negotiated in pairing v3 (`Confirm { signature, tier: PairingTier }` with downward resolution `min(local_tier, peer_tier)` so `Once < Saved < Mine`) and persisted in `TrustStore` (`FORMAT_VERSION = 2`; v1 `trust.sealed` files are moved aside to `trust.sealed.v1.bak`):

- **Just This Once (`PairingTier::Once`):** Held in memory only (`OnceList`), never written to `trust.sealed`, requires no OS unlock, and expires after the session (visitor rules: control after 10 s, no clipboard or files, one-hour cap).
- **Saved (`DeviceKind::Saved`):** Strictly **pair-local**. `Saved` devices never enter the group introduction graph (`records_for` and `records_for_without_prompt` exclude them), cannot sign `SignedRecord`s (introductions or revocations; rejected with `TrustError::NotTrusted`), and cannot sign or receive headless `Approval`s (`approve` and `apply_approval` require `DeviceKind::Personal`). Remembering a one-off visitor ("Save this device") creates a `Saved` entry, not `Personal`. Default consent is `ask_each_time = true` and default permissions are `Permissions::SAVED_DEFAULT` (`VIEW | CONTROL`), with in-session clipboard and files opt-in. Promoting a `Saved` device to `Personal` requires OS unlock (`KeyStore::authenticate`) on **both** devices (`TierUpgradeRequest` / `TierUpgradeAccept` -> `promote_to_mine`).
- **My Devices (`DeviceKind::Personal`):** The owner's device group (`Permissions::ALL_PERSONAL`, `ask_each_time = false`). Only `Personal` devices may sign and receive introductions/revocations or sign headless approvals; `MY_DEVICES_SOFT_CAP = 8` warns against unintended group growth, and `MY_DEVICES_REVIEW_AFTER` (90 days) prompts review of stale devices.
- **Personal continuity gating:** Ambient/personal continuity features (`UniversalClipboard`, `SharedPointer`, `Handoff`, `Webcam`, `Notifications`, `Find`) are gated on `DeviceKind::Personal` (`TrustedDevice::is_mine()`) in the single core policy table `crates/core/src/features.rs` (`access(...)`), rather than on `Permissions` bits or `FeatureSwitches`. Flipping a per-device switch on a `Saved` device can never widen it into personal features.

### Drop (`crates/drop`)

Files sent outside a session arrive on their own TLS server names, always over mutual TLS 1.3. A Drop connection carries no screen, sound or input, and takes no viewer slot.

- **Off until switched on.** `DropService` starts as `Receiving::Off`. `oyna-drop` accepts only keys in the trust list; `oyna-drop-nearby` accepts any key, but only during the ten minutes of `Everyone`.
- **Who is asked.** Only My Devices save without a question. Saved devices and strangers always wait for an answer. A revoked device is refused under both names.
- **Strangers** may send no picture before the person accepts, and five declined offers block their key until the window is opened again. A new key resets that count, so the time limit and the connection cap are what bound a determined sender.
- **Hostile input.** Lengths are checked before allocation, only the Drop and file message types are read, and connections, transfers, motion and previews are capped (`crates/drop/src/receive.rs`).
- **"Show my screen here" (`dropShow`).** A trusted device may ask this one to open its screen. The question needs the same permission as a Drop, and even My Devices wait for a yes, so no screen appears by itself. The message holds only a port; the address is the connection's own, so it can't point this device elsewhere. The viewing session is a normal `oyna-device` one with all its checks, and it grants the sender nothing on this device.
- **What the network sees.** `_oyna-drop._tcp` carries a rotating id. The device name is added only while it is open to everyone.
- **What Bluetooth carries.** One service UUID: a fixed Oyna prefix and eight bytes that only holders of the advertising key can recognise, new every 15 minutes (`beacon_for_key`). Anyone near can tell that an Oyna device is there, not whose. It is a hint and proves nothing: someone who repeats it can at most make a different one of the person's own devices look nearest. The name is on the screen, the person still has to send, and the connection still checks the key.

---

## 5. What View-Only Guarantees

- **RFB Server (`crates/rfb-protocol/src/server.rs`):** Every client message is fully read and length-checked by `read_client_message` *before* checking `GuestInfo::view_only` (`handle_client_session`). When `is_view_only && message.requires_control()` holds, the server drops `Key` (4), `Pointer` (5), `CutText` (6), `FileChunk` (251), and `OynaWireControl::{SetQualityMode, SwitchDisplay}` (252). A view-only guest may only send stream-local messages (`SetPixelFormat`, `SetEncodings`, `FramebufferUpdateRequest`, `EnableContinuousUpdates`, and `OynaWireControl::Ping`).
- **Windows Host (`crates/windows-host/src/host.rs`, `crates/input-injector/src/lib.rs`):** `authorize_viewer` combines `--view-only` and the local operator's consent prompt (`crates/windows-host/src/consent.rs`) into `GuestPermission { allow_mouse, allow_keyboard, allow_clipboard }`. `InputInjector` refuses pointer, relative-mouse, scroll, and keyboard synthesis when the corresponding flag is `false`, and `serve_client` blocks `TYPE_GAMEPAD`, `TYPE_CLIPBOARD`, and `CONTROL_CLIPBOARD_READ`. *(RUST-15, fixed in WS-05b: a view-only `OYN1` guest may send only `CONTROL_REQUEST_KEYFRAME` and `CONTROL_REQUEST_CAPABILITIES`. `CONTROL_SET_BITRATE`, `CONTROL_SET_FPS`, `CONTROL_AUDIO` and `CONTROL_CLIPBOARD_READ` are dropped by `view_only_control_allowed` in `crates/windows-host/src/protocol.rs`, enforced in `handle_control` and `handle_audio_control`.)*

---

## 6. Out of Scope

1. **Stolen long-term token or key file:** A stored `PairingKey` is a bearer credential (`crates/pairing/src/lib.rs`, `src-tauri/src/storage.rs`). The Tauri viewer stores pairing codes in the OS keychain (service `dev.oyna.app.pairing`, account `pairing:<host:port>`); the Windows host stores per-client tokens in `<key_file>.clients.json`. On Windows that file and `<key_file>.identity/private-key.der` inherit the user profile ACL without DPAPI or explicit ACL hardening, so local credential theft remains out of scope.
2. **Compromised host or viewer OS, or physical access:** Malware running under the user's account or an attacker at the physical keyboard can capture displays, inject input, or read process memory directly.
3. **Code signing, certificate provisioning, and notarization:** Deferred until release packaging (`docs/tasks/26-quality-overhaul/AGENT_BRIEF.md` §1.6).
4. **Traffic analysis:** TLS 1.3 and AES-256-GCM hide payload contents, not packet sizes or frame cadence.

---

## 7. Adversary Matrix

| Adversary | Capability | Mitigations in Code Today | Residual Risk |
| :--- | :--- | :--- | :--- |
| **Passive LAN eavesdropper** | Captures TCP/UDP unicast and multicast packets on the subnet. | Pinned TLS 1.3 for paired `OYN1` (`crates/pairing/src/lib.rs`); AES-256-GCM with per-session HKDF keys (`crates/oyna-transport/src/crypto.rs`); CPace PAKE for v2 enrolment (`crates/pairing/src/v2.rs`, Swift in `apple-client-core`, Kotlin in `android-client`). | Legacy `OPA1` PIN handshakes expose `SHA-256(pin)` to offline brute force if used (legacy OPA1 stays brute-forceable while allow_legacy_pairing is true (default)); unpaired `OYN1`/`OYN2`, `RFB`, and multicast (`crates/oyna-stream/src/multicast.rs`) are cleartext; macOS host and mobile viewers still use token-derived `OYN2` keys until ported (`docs/design/oyn2-session-keys.md`). |
| **Active LAN MITM during pairing** | Terminates TLS with own cert on client leg; relays or modifies pairing frames. | `OPA2` binds CPace `ad` and transcript to each peer's observed leaf cert hash (`Hs'` vs. `Hs`) and verifies HMAC confirmation across Rust, Swift (`apple-client-core`, `macos-host`), and Kotlin (`android-client`) (WS-03b merged; 15/15 interop cases pass); `open_paired_v2` never auto-downgrades to `OPA1` (`crates/pairing/src/v2.rs`, `src-tauri/src/stream_client.rs`); the desktop viewer requires explicit user confirmation via a legacy-pairing consent dialog before retrying with `allowLegacyPairing: true` (WS-08c phase 1). | legacy OPA1 stays brute-forceable while allow_legacy_pairing is true (default); `pake-cpace` 0.1.7 has no external third-party audit. |
| **Online PIN guesser** | Opens repeated connections to guess the 6-digit PIN. | `PinTracker` (`crates/pairing/src/v2.rs`) enforces `DEFAULT_PIN_LIFETIME` (120 s), single-use consumption, and PIN rotation after `DEFAULT_MAX_ATTEMPTS` (5) across both `OPA2` and legacy `OPA1`. Host PIN panel contract provides live updates via `host-pin-updated` and manual rotation via `rotate_host_pin` (WS-03c backend, WS-08c phase 2 UI). | Up to 5 online guesses per generated PIN (5 × 10⁻⁶ success probability per rotation). |
| **Active LAN UDP injector / replayer** | Spoofs or replays `OYN2` media/uplink or `OPMC` multicast datagrams. | Paired `OYN2` authenticates headers + counters as AES-256-GCM AAD with a 128-packet `ReplayWindow` (`crates/oyna-transport/src/crypto.rs`). `FecDecoder` and `FrameAssembler` bound group/frame sizes and prune state (`crates/oyna-stream/src/multicast.rs`, `crates/oyna-transport/src/reassembler.rs`). | Unpaired `OYN2` and LAN multicast (`239.255.77.88:5991`) have no cryptographic authentication; an on-LAN sender can corrupt or spoof broadcast frames within memory caps. |
| **Malicious or fuzzed viewer** | Sends 4 GiB lengths, clamped control tail bytes, or holds idle sockets. | Pre-allocation caps (`crates/rfb-protocol/src/limits.rs`), reject-not-clamp in `read_bounded` (`crates/rfb-protocol/src/server.rs`), `HANDSHAKE_TIMEOUT`/`DEFAULT_IDLE_TIMEOUT`, and `ViewerSlot` + `HELLO_TIMEOUT`/`IDLE_TIMEOUT` (`crates/windows-host/src/host.rs`). | A TCP-only `OYN1` viewer that never sends `TYPE_PING` or `TYPE_FEEDBACK` does not arm `IDLE_TIMEOUT` in `crates/windows-host/src/host.rs` (kept for Android TCP compatibility until `WS-10` adds keepalives). |
| **View-only guest** | Attempts to inject keys, mouse clicks, clipboard text, file chunks, or display switches. | Single post-parse gate `ClientMessage::requires_control()` in `crates/rfb-protocol/src/server.rs`; `GuestPermission` checks in `crates/input-injector/src/lib.rs` and `crates/windows-host/src/host.rs`. | A view-only `OYN1` viewer can still request a keyframe and the capabilities list (deliberately allowed; `view_only_control_allowed` in `crates/windows-host/src/protocol.rs`). |
| **`Saved` or one-off peer** | Attempts to inject introductions/revocations, sign headless approvals, or trigger personal continuity features. | `TrustStore::apply_record`, `approve`, and `apply_approval` reject non-`Personal` signers (`TrustError::NotTrusted`); `records_for` excludes `Saved` devices; pairing v3 resolves `min(local, peer)` and `promote_to_mine` requires dual OS unlock; personal continuity features check `DeviceKind::Personal` (`is_mine()`) in `crates/core/src/features.rs`. | A `Personal` device whose OS unlock is bypassed or whose host is compromised can still introduce or approve peers until revoked. |
| **Malicious or compromised host** | Sends tile/zlib/LZ4 bombs, oversized rects, `p = 0` ARD DH modulus, or frame floods. | `MAX_TILE_BYTES` & advisory LZ4 prefix check (`crates/oyna-stream/src/tile_codec.rs`); `MAX_FRAMEBUFFER_PIXELS`, `read_exact_dynamic`, and rect bounds (`crates/rfb-protocol/src/decoder.rs`); ARD modulus check (`crates/rfb-protocol/src/auth.rs`); string draining (`crates/rfb-protocol/src/lib.rs`); bounded channels (`src-tauri/src/session.rs`). | Swift (`SWIFT-01`, `SWIFT-04`), Kotlin (`KOTLIN-04`), and C++ (`CPP-01..04`) native decoder/client hardening is in progress under `WS-07`, `WS-09`, and `WS-10`. |

---

## 8. Known Open Issues and Mitigations

1. **(a) RUST-15 — view-only guests could send encoder control commands.** Fixed in WS-05b. A view-only guest may send only `CONTROL_REQUEST_KEYFRAME` (the shared Rust engine answers at most two a second) and `CONTROL_REQUEST_CAPABILITIES`; `CONTROL_SET_BITRATE`, `CONTROL_SET_FPS`, audio control and `CONTROL_CLIPBOARD_READ` are dropped (logged at warn) by `view_only_control_allowed` in `crates/windows-host/src/protocol.rs`. A test enumerates every `CONTROL_*` constant so a new command must be classified.
2. **(b) Desktop viewer legacy PIN pairing and cross-platform OPA2.** Mitigated. WS-03b implemented pairing v2 (`OPA2`) in Swift (`apple-client-core`, `macos-host`) and Kotlin (`android-client`) with 15/15 interop cases passing. For legacy-only hosts, the desktop viewer presents an explicit legacy-consent dialog (WS-08c phase 1) that warns the user before retrying with `allowLegacyPairing: true`.
3. **(c) Host PIN live updates and rotation.** Mitigated. The host keeps a valid PIN while hosting in PIN mode and emits `host-pin-updated` at startup, upon pairing success, after 120 s expiry, and after 5 failed attempts; the host panel displays the live PIN with a countdown timer and provides manual rotation via `rotate_host_pin` (WS-03c backend, WS-08c phase 2 UI).
4. **(d) Still open.** `allow_legacy_pairing` defaults to `true` (legacy OPA1 stays brute-forceable until it is flipped after the device pass); `macos-client` has no pairing support yet; the PIN policy (120 s, single-use, 5 attempts) is implemented separately in Rust, Swift and Kotlin and is covered by the interop matrix only.
