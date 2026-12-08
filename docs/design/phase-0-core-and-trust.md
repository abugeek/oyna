# Phase 0: shared core and trust

Status: **closed 2026-10-31 for the available hardware.** Implemented through
M10 plus the stabilization pass; the two-Mac host/viewer pass is deferred to a
later stabilization phase. Verification:
[../verification/phase-0-device-pairing-2026-10-31.md](../verification/phase-0-device-pairing-2026-10-31.md).
Context: [../vision.md](../vision.md), [../architecture.md](../architecture.md).

## Goal

One Rust core that every native app uses to answer three questions the same
way: *who is this device*, *do I trust it*, and *what may it do*. Pairing must
be safe with a 6-digit code, done once per device, and checkable by eye.

## What is there today

- **Long-code pairing** (`crates/pairing`): Base64 of the host certificate's
  SHA-256 plus a 32-byte client token. The client pins the certificate, then
  sends `OPA1` + token inside TLS 1.3. Sound, but the code is long and has to be
  copied by hand.
- **PIN pairing**, added for convenience, is unsafe in two ways:
  1. **The client accepts any server certificate in PIN mode.**
     `PinnedVerifier::verify_server_cert` returns success when `is_pin` is set
     (`crates/pairing/src/lib.rs`, around line 423), and the PIN identity's pin
     is all zeros. Anyone on the same network who answers first, for example by
     advertising the same mDNS name, receives the client's token.
  2. **The token is `SHA-256("oyna-token-pin:" + PIN)`.** With one
     million possible PINs it is reversed in under a second, and the token alone
     lets the attacker connect to the real host.
  PIN derivation is duplicated in five places: `crates/pairing`,
  `crates/windows-host/src/host.rs`, `android-client/.../PairingKey.kt`,
  `macos-host/.../PairingIdentity.swift` and `Server.swift`, and
  `apple-client-core/.../PairingCode.swift`.
- **Media keys** are already per session for the Windows host, the Android host
  and the desktop viewer ([oyn2-session-keys.md](oyn2-session-keys.md)); the
  macOS host and the mobile viewers still use the token-only key.
- **Pairing is one-directional**: a client trusts a host. Hosts do not know
  which device connected; there is no device list, no permissions, no
  revocation except deleting the host's key file.

## Design

### 1. Device identity

- Every installation creates one **Ed25519 identity key** on first launch.
- The private key lives in platform storage: Keychain (Secure Enclave where
  possible) on Apple, Android Keystore (StrongBox where present), Windows CNG
  with TPM when available, else DPAPI. The core reaches it through a
  `KeyStore` foreign trait the native app implements; the core never writes key
  material to disk itself.
- **Device id** = first 16 bytes of SHA-256 of the public key, shown to users
  only as part of the emblem, never as hex.
- The device's TLS certificate is self-signed by its identity key, so pinning a
  device means pinning its public key.

### 2. Pairing (first meeting of two devices)

Runs over the first TLS connection, where neither side yet trusts the other's
certificate. It is the "numeric comparison" method used by Bluetooth LE Secure
Connections and ZRTP, built only on primitives we already ship in `ring`
(X25519, SHA-256, HKDF).

1. **Commit.** The initiator picks a random 32-byte value and sends only its
   hash, together with its identity public key and an ephemeral X25519 key.
2. **Respond.** The responder sends its identity public key, ephemeral key and
   random value.
3. **Reveal.** The initiator reveals its random value; the responder checks it
   against the commitment. Because the initiator committed first, a
   man-in-the-middle cannot search for values that make the two codes match.
4. Both sides compute the X25519 secret and hash the whole transcript
   (both identity keys, both ephemeral keys, both random values, and the TLS
   exporter value) into a **6-digit code and an emblem seed**.
5. **Confirm**, in one of two ways:
   - **Compare** (default): both screens show the code and emblem; the person
     taps Yes on both.
   - **Type** (fallback, when one screen is out of sight, such as a distant
     display or a headless Mac): one device shows the code and the person types
     it on the other, which compares it automatically.
   A man-in-the-middle succeeds with a chance of one in a million per attempt.
6. Both people also choose the trust tier on the confirm step (`PairingTier`:
   `Once = 1`, `Saved = 2`, or `Mine = 3`), carried inside the signed
   `Confirm` message (pairing protocol **v3**). The resolved tier is
   `min(local_tier, peer_tier)` (`Once < Saved < Mine`), so adding a device to
   My Devices requires both sides to choose `Mine`. Pairing v2 peers are
   refused (`Malformed("update Oyna")`).
7. Each side stores the other's identity public key, name, platform, and tier
   (or holds it in memory only for `Once`). The code is never needed again.
8. A pairing offer expires after 2 minutes. The host refuses new pairing
   attempts for 30 seconds after 5 rejected ones. Rejections are logged with
   `tracing::warn!`.

No PAKE is used. The two Rust PAKE crates we looked at (RustCrypto `spake2`,
`pake-cpace`) are unaudited, and numeric comparison needs no shared secret
typed in advance. A PAKE would only be needed if users had to type a code
before the devices connected, which no flow here requires.

### 3. Trust store and device group

- A `TrustStore` in the core (`FORMAT_VERSION = 2`) holds stored devices
  (`DeviceKind::Personal` for "My Devices" and `DeviceKind::Saved` for
  one-to-one remembered peers): public key, name, optional local nickname,
  platform, kind, permissions, `ask_each_time`, `last_seen`, `feature_switches`,
  paired date, `name_counter`, and who introduced it.
- When opening an existing `trust.sealed` at `version == 1`, `TrustStore` moves
  it aside to `trust.sealed.v1.bak`, logs `tracing::warn!`, and creates an empty
  v2 store so the person re-pairs cleanly; corrupt v2 files still return
  `TrustError::Unusable`.
- **Introductions:** when device A pairs with B as **My Devices** (`Personal`),
  A sends B a record of A's other `Personal` devices, each signed by A. B accepts
  records signed by a `Personal` device it trusts and marks them "introduced by
  A". The other devices learn about B the same way the next time they talk to A
  or B. `MY_DEVICES_SOFT_CAP = 8` warns when adding beyond 8 devices in My
  Devices (without blocking), and `MY_DEVICES_REVIEW_AFTER` (90 days) prompts
  the person to review stale My Devices.
- **Revocation** is a signed record too, and it spreads the same way. A revoked
  key is refused even if an old introduction arrives later (records carry a
  monotonic counter per signer).
- Stored as a small JSON file sealed with a key from `KeyStore`.
- **Adding a device needs the person's presence.** Confirming a persistent
  pairing (`Saved` or `Mine`), promoting a device to My Devices, and sending an
  introduction first ask for the device's own unlock (system passcode,
  Touch ID / Face ID, Windows Hello, Android screen lock). A stolen but locked
  device cannot add anyone, and the "added by…" notice with Undo covers the
  rest.

#### Devices without a screen (headless hosts)

Nobody can tap Yes on a headless Mac mini, so:

- A new device pairs with **any group device that has a screen** (the Windows
  PC, the phone). The headless host learns about it through an introduction and
  never needs a second direct pairing.
- The headless host's **first** pairing uses the typed code, read from its
  screen during the one-time macOS Screen Sharing setup.
- A device that asks a headless host for access directly gets a request on the
  owner's other devices: "Someone wants to use Mac mini. Allow?" The answer is
  signed by the approving device and accepted by the host because it trusts
  that device.

#### Saved devices

A friend's, work, or shared computer is remembered one to one as a **Saved**
device (`DeviceKind::Saved`) and must never join anyone's My Devices group.

- **One to one, no group graph:** Saved devices are never included in
  `records_for` / `records_for_without_prompt` (neither as subject nor as
  recipient), never receive or spread introductions, and cannot sign
  `SignedRecord`s (`TrustError::NotTrusted`) or headless `Approval`s.
  (An `Introduction` signed by a My Device for a locally Saved key upgrades it
  to `Personal`, and a `Revocation` from a My Device removes it and stays
  sticky.)
- **Consent and default permissions:** `"Ask me each time"` (`ask_each_time`)
  defaults to `true`, so the host raises the Allow prompt on each connect
  (skipping code comparison); the person can toggle `"Connect without asking"`
  per device. Default permissions are `Permissions::SAVED_DEFAULT`
  (`VIEW | CONTROL`). In-session clipboard and files are per-device toggles,
  off by default (`FeatureSwitches::default_for(DeviceKind::Saved)`).
- **Personal features excluded:** Personal continuity features (universal
  clipboard, shared pointer and keyboard, handoff, webcam, notification
  mirroring, find) are gated on `DeviceKind::Personal`
  (`TrustedDevice::is_mine()`) in `crates/core/src/features.rs`, never on
  permission bits, so a Saved device can never be widened into them.
- **Promotion to My Devices:** A Saved device can be promoted to My Devices from
  the device page (`TierUpgradeRequest` / `TierUpgradeAccept` over a mutually
  authenticated session) after OS unlock on **both** devices
  (`promote_to_mine`, no new pairing code required); signed introductions then
  spread it to the person's other My Devices.

### 4. Sessions

- Every connection is **mutually authenticated TLS 1.3**: both sides present
  their identity certificate and check it against the trust store. There is no
  token anymore.
- Per-session media keys come from the TLS exporter
  (`export_keying_material`), so every session has fresh keys and old recordings
  stay sealed if a device is later stolen. This replaces the token-plus-nonce
  derivation on every platform at once, because they all move to the core.
- Capabilities and the protocol version are exchanged in the first control
  message (see compatibility below).

### 5. Permissions and strangers

- Per device: `view`, `control`, `clipboard`, `files`. Own devices (`Personal`,
  "My Devices") default to `ALL_PERSONAL` (all four); Saved devices default to
  `SAVED_DEFAULT` (`VIEW | CONTROL`) with clipboard and files opt-in. An
  introduced My Device gets the same permissions as the device that introduced
  it, and each of your other My Devices shows a one-time notice ("iPad was
  added by Mac mini") with **Undo**, which revokes it everywhere.
- A device outside the group can still connect for a one-off session after the
  host's Allow prompt: view-only by default, control after a 10-second wait, a
  one-hour cap, and a warning about callers asking for access. Nothing is
  stored unless the person chooses **"Save this device"**, which stores the
  visitor as `DeviceKind::Saved` (not `Personal`), with `SAVED_DEFAULT`
  permissions and `ask_each_time = true`.
- **Just this once.** The compare-codes screen offers **Just This Once**,
  **Save Device**, and a **"This is my own device"** checkbox (which turns the
  primary button into **Add to My Devices**). The chosen `PairingTier`
  (`Once = 1`, `Saved = 2`, `Mine = 3`) travels in the signed `Confirm`
  (pairing v3), and `min(local, peer)` decides the result. If either person
  picks **Just This Once**, both devices keep the other in memory only: no
  unlock, nothing written, never listed, never part of the group (no
  introductions, records or approvals). The host lets it open a session within
  two minutes, holds it while that session runs (visitor rules: control after
  10 seconds, no clipboard or files, one-hour cap) and forgets it 30 seconds
  after the session ends. A device that is already stored keeps its stored
  trust. See `crates/core/src/trust/once.rs`.

### 6. Core API (UniFFI)

A first sketch; names will change in review.

```text
Core::new(keystore: KeyStore, data_dir) -> Core
Core::this_device() -> DeviceInfo
Core::trusted_devices() -> Vec<TrustedDevice>
Core::start_pairing_as_host() -> PairingOffer { code, expires_at }
Core::pair_with(peer: PeerAddress, code) -> PairingSession
PairingSession::confirmation() -> Confirmation { digits, emblem_seed }
PairingSession::accept() / reject()
Core::set_permissions(device_id, Permissions)
Core::revoke(device_id)
Core::events() -> stream of DeviceEvent (paired, introduced, revoked, request)
```

The emblem is drawn by each native app from `emblem_seed` with the same
algorithm, specified in this crate's docs and covered by test vectors so the two
screens always match.

### 7. Where the code lives

- New crate `crates/core` (package `oyna-core` until the rename), with
  `identity`, `pairing`, `trust`, `session` modules, and a UniFFI layer.
- `crates/pairing` is folded into it; the long-code path stays readable only for
  migration.
- Swift, Kotlin and the Windows host stop deriving tokens and call the core.

## Migration

- **PIN pairing is removed outright**, not deprecated, because it is unsafe
  today. Builds that only know PIN pairing must pair again.
- Devices paired with the long code **upgrade automatically**: on the first
  connection after the update, the client runs the identity exchange inside the
  existing pinned channel (the pin already authenticates the host, so no code
  is shown), both sides store each other's identity key, and the token is
  forgotten. The upgrade path stays for the 12-month compatibility window, so an
  infrequently updated device is still covered.
- The 12-month compatibility promise starts with the first release that ships
  this design; older Oyna builds are not covered.

## Tests

- Unit: matching codes on both sides, a wrong typed code, a reveal that does
  not match its commitment, offer expiry, the attempt limit, and transcript
  binding (a relayed exchange with swapped certificates gives different codes);
  pairing v3 `PairingTier` round-trip and `min(local, peer)` resolution,
  unknown tier byte refused, pairing v2 refused.
- Trust: introductions accepted only from `Personal` signers; revocation beats
  a late introduction; counter rollback refused; `Saved` devices excluded from
  `records_for`, refused as record/approval signers, default to `SAVED_DEFAULT`
  and `ask_each_time = true`, upgraded when introduced by a `Personal` device,
  and promoted via `promote_to_mine`; v1 `trust.sealed` moved to
  `trust.sealed.v1.bak` on load.
- Headless approval: a host accepts an approval signed by a trusted `Personal`
  device and refuses one signed by a `Saved`, untrusted, or revoked device.
- Sessions: mutual TLS refuses an unknown key; media keys differ per session and
  match on both sides.
- Emblem test vectors shared by the Rust, Swift, Kotlin and C# renderers.
- `apple-client-core`'s `pairingRequiresFullEntropyKey` and the PIN tests are
  rewritten against the new API.
- End to end on the rig: Windows PC ↔ Mac mini, Windows PC ↔ Honor phone.

## Out of scope for Phase 0

QUIC (Phase 2 measurement first), the relay, the new UI (it consumes this API
in Phase 1), store or signing work (deferred until near release), and shared
family computers (several people's groups on one device), noted for later.

## Decisions (2026-10-31)

1. Pairing confirms by comparing the code and emblem by default, with typing
   the code as the fallback.
2. Introduced devices get the introducer's permissions, with a notice and Undo.
3. Long-code pairings upgrade automatically within the compatibility window.
4. No PAKE: commitment-based numeric comparison on `ring` primitives, because
   the available PAKE crates are unaudited and no flow needs a pre-shared code.
5. Non-personal remembered pairings use the one-to-one `Saved` tier (no
   introductions, no record or approval signing, `SAVED_DEFAULT` permissions),
   never the personal My Devices group (see ADR 0006).
6. Headless hosts join through any My Devices peer with a screen; direct
   requests are approved from the owner's other My Devices.
7. Adding a device requires the confirming device's own unlock.

## Implementation notes

What changed from the plan while building it, in the order it was built.

- **Identity key (M1).** Secure Enclave and TPM/CNG cannot hold Ed25519 keys, so
  the core generates the Ed25519 key and the `KeyStore` only seals it under a
  hardware-held wrapping key (`seal` / `unseal`). The plain key lives in memory
  inside `Identity`. `KeyStore::authenticate` carries the unlock prompt.
- **Pairing (M2).** Each side also signs the transcript with its identity key
  when its person accepts (`Confirm`), so a device cannot claim a key it does
  not hold. The emblem is four slots (shape and color, three bits each) read
  from the emblem seed; native renderers decide how each looks.
- **Trust (M3).** Counters are kept per (signer, subject) so records that
  arrive out of order still apply. Revocation is sticky: a revoked key is
  refused in later introductions, and only a direct re-pairing (with unlock)
  brings it back, on that device only. Receiving records and approvals never
  asks for an unlock; sending them does.
- **Sessions (M4).** Both ends present identity certificates; `AnyKeyForPairing`
  is used only for the connection that carries a pairing exchange. The TLS
  exporter gives the pairing channel binding and a media secret plus nonce that
  plug into the existing transport constructors in place of the pairing token
  and host nonce. Apple's Network.framework has no exporter, so the macOS host
  and iOS viewer have to run these rustls configurations from the core.
- **Migration (M5).** PIN pairing is gone from the Rust crates, the Windows and
  Tauri hosts, the desktop UI, the Android client and both Apple stacks. A
  long-code pairing upgrades with the `OPA2` exchange: after the token check,
  each side sends its identity key signed over the pinned certificate
  fingerprint and a TLS exporter value, and the caller stores the peer with
  `TrustStore::add_paired`. Hosts from before the upgrade refuse the unknown
  magic, and `open_paired_auto` then reconnects with plain `OPA1`. The desktop
  UI shows and accepts the long code until the new pairing UI lands in Phase 1.
- **Bindings (M6).** `crates/core-ffi` exports identity, pairing, trust,
  approvals and the upgrade through UniFFI as byte strings and plain records,
  with `PlatformKeyStore` and `DeviceEventListener` as foreign traits. It does
  not yet expose TLS sessions: the app still builds its own connection, and
  passes the exporter values in. Running the rustls connection inside the core
  (needed for Apple, which has no exporter) is a later step.
- **End to end on Windows (M7).** A new `crates/device` (package
  `oyna-device`) is the tokio side of the sans-IO core: `HostAcceptor`
  tells sessions, pairings and old pinned-code clients apart by the TLS server
  name, and `connect_session` / `pair_with` / `connect_legacy` are the viewer
  side. The Windows host serves trusted-device sessions and upgrades long-code
  clients on the same connection. The Tauri host and desktop viewer share one
  `DeviceRuntime`; the viewer pairs from the connection dialog by comparing the
  six digits and four-slot emblem, and the host offers pairing for two minutes
  from the sharing panel. A device without `view` is refused and one without
  `control` is served view-only. The exporter nonce, not a host-chosen one, is
  what both ends use for OYN2 media keys; `crates/windows-host/examples/device_session.rs`
  checks that a real host's sealed datagram decrypts with the exporter keys.
- **Native apps on the core (M7 continued).** `crates/core-ffi` now exposes a
  sans-IO `TlsSession` (`startClientSession`, `startServerSession`, `receive`,
  `send`, `read`, exporter bindings and `sessionKeys`) so apps that own their
  sockets still get mutual TLS and per-session media keys. The Android viewer
  uses it with an Android Keystore wrapping key and pairs from its TLS dialog;
  a real Windows host and the emulator exchanged authenticated video. The
  macOS host terminates core TLS in a proxy listener and passes the exporter
  keys and the device's control permission to the loopback backend over the
  `OYI2` preamble, so OYN2 stays per-session encrypted on a headless Mac. The
  macOS viewer and the shared `apple-client-core` package have the same client
  path; a Windows-host ↔ macOS-host/viewer comparison and video run passed.
  iOS consumes `apple-client-core`, but its app project lives outside this
  repository and still has to call the new helpers.
- **Trust records over sessions (M7 continued).** The hosts and viewers now
  exchange OYN1 type 17 packets carrying `SignedRecord`s after the hello ack.
  The Windows host, the Android viewer and both macOS apps send
  `records_for(peer)` and apply what they receive; the core keeps revocation
  sticky. A real phone learned another device by introduction, applied a
  revocation, and a stale introduction for a revoked key was refused. Android
  and the desktop host have a trusted-device list with Revoke; introductions
  show as "added by a device".
- **Unlock, typed pairing and platform (M7 continued).** Adding a device now
  asks for the platform unlock where it exists: Windows Hello through
  `UserConsentVerifier`, Android's biometric/device-credential prompt, and
  Apple `LocalAuthentication`; headless macOS falls back to the device-bound
  key with a log. The pairing prompt can show the code and have the other
  person type it (`show_only` / `enter_code`); the desktop, Android and macOS
  viewer dialogs offer the typed path, and the Windows/macOS hosts have
  `--pair-typed`. Pairing messages now carry the sender's platform (protocol
  version 2), so a comparison-paired device is stored as Windows/macOS/Android
  instead of Unknown. Emblem vectors are shared in
  `docs/design/emblem.md` and tested in Rust, Kotlin and Swift; the Windows
  host dialog prints the four shape/color names because it is a text dialog.
- **One-off access and headless approvals (M8).** An unknown device can ask
  the host for a session on `oyna-once` without pairing. The host asks
  its person (Windows/macOS dialog, Android notification) and serves the visit
  view-only, unremembered, and capped at one hour. With `--headless`, the
  Windows host instead sends an `ApprovalRequest` to connected trusted devices
  (`TYPE_APPROVAL_REQUEST`), and a trusted viewer signs an `Approval`
  (`TYPE_APPROVAL`) after its unlock. The store accepts only a signer it
  trusts. The desktop, Android, macOS and iOS viewers answer these requests.
- **Android host on the core.** The Android screen host now accepts the same
  mutual-TLS sessions as the desktop hosts, runs the pairing comparison in
  `CoreTls.pairAccept`, stores peers in the shared trust store, and applies the
  stored view/control permissions.
- **Long-code `OPA2` on Android and Apple.** The core now runs the old pinned
  TLS configuration itself (`legacy_client_config` / `startLegacySession`) so a
  platform without a TLS exporter can still compute the upgrade binding.
  Android and iOS upgrade a long code to device identities, then use device TLS
  on later connections.
- **iOS app adoption.** `ios-client` now uses `apple-client-core` for
  device TLS, pairing, trust sync, approvals and the long-code upgrade. It
  builds for the iOS Simulator with the shared core and transport libraries.
- **Hardware pass (M9).** The Android host accepts core TLS sessions and
  serves video; long-code `OPA2` upgraded the Honor to a device identity on the
  Windows host; a live headless approval request went from a macOS host to a
  connected Windows approver and back before the Honor's one-off session. The
  iOS app pairs and streams in the Simulator against the same shared core. The
  Android host pairing dialog and a large-frame TLS send bug were found and
  fixed in this pass.
- **One-off control and Save this device (M10).** When the host person
  allows control, a one-off viewer is view-only for ten seconds and then may
  type, click and use the clipboard; choosing "watch only" keeps it view-only
  for the hour. The Windows prompt and the Android notification also offer
  **"Save this device"**, which stores the visitor as a `Saved` device after
  the unlock.
- **Stabilization after M10.** The iOS UI suite pairs through the shipping
  device path (the Simulator skips the unusable LocalAuthentication prompt) and
  all nine tests pass. Trust listing and revocation were exercised on the macOS
  host and in the desktop sharing panel; the latter exposed a synchronous Tauri
  command that deadlocked on the Windows Hello prompt and is now async. The
  desktop showed clear errors for a stopped host and a wrong pairing code.
  One-off hints now describe the host person's control choice, the ten-second
  delay and the hour cap, and a headless Windows host honours the control bit
  in the signed approval.
- **Platform key stores (M10).** Windows now wraps a random AES-GCM key with a
  persisted CNG key from the Microsoft Platform Crypto Provider (TPM), keeps
  draft-DPAPI blobs readable, and falls back to DPAPI when TPM wrapping is not
  available; `keystore_probe` reports `TPM/CNG + AES-GCM`. Android Keystore
  prefers StrongBox and falls back to the normal hardware-backed Keystore key.
  Apple continues to use a device-only Keychain item.
- **Three device tiers (Task 27).** Pairing protocol bumped to v3 with
  `PairingTier` (`Once`, `Saved`, `Mine`) inside `Confirm` and `min(local, peer)`
  resolution (`PairingSession::tier()`). `TrustStore` bumped to
  `FORMAT_VERSION = 2` (moving v1 `trust.sealed` aside to `trust.sealed.v1.bak`),
  replacing the legacy shared-panel mode with `DeviceKind::Saved` (`SAVED_DEFAULT`,
  `ask_each_time`, `last_seen`, `nickname`, `FeatureSwitches`) and adding
  `promote_to_mine`, `MY_DEVICES_SOFT_CAP = 8`, and `MY_DEVICES_REVIEW_AFTER`
  (90 days). Personal continuity features are gated on `DeviceKind::Personal`
  (`TrustedDevice::is_mine()`) in `crates/core/src/features.rs`.
- **Still open after M10.** The macOS headless fallback is still a mode-0600
  file key when Keychain is unavailable over SSH. A two-Mac pass remains
  verification work; the desktop pairing/streaming click-through, real-UI
  headless approval, and ten-second control dialog now pass. Generated
  bindings are not committed; `crates/core-ffi/README.md` says how to produce
  them.

