# ADR 0001: PAKE-Based Pairing v2 (`OPA2`) with CPace and TLS Channel Binding

## Status

**Accepted and merged.** Phase 1 is implemented in `crates/pairing/src/v2.rs`,
`crates/pairing/src/ffi.rs`, `crates/pairing/include/pairing_v2.h`,
`crates/windows-host/src/host.rs`, and the Tauri viewer's PIN path in
`src-tauri/src/stream_client.rs` (`open_paired_v2`). The design was approved by
the operator. Phase 2 (Swift/Kotlin client and host ports) remains `WS-03b`.

Accepted residual risks, carried forward deliberately:

- `pake-cpace 0.1.7` has not had an independent third-party audit.
- The crate does not implement `ZeroizeOnDrop` for its internal CPace scalar and
  shared-key state; the wrapper zeroizes its own copies only.
- `PairingPolicy::allow_legacy_pairing` is still `true` by default until WS-03b,
  so legacy `OPA1` PIN pairing remains available and brute-forceable offline.

## Context

In legacy `OPA1` PIN pairing (`crates/pairing/src/lib.rs`:
`PairingKey::from_pin` and `PinnedVerifier`), the client connects over TLS 1.3
while accepting any server certificate in PIN mode (`PinnedVerifier` returns
`ServerCertVerified::assertion()` when `is_pin` is true). The client sends the
4-byte `"OPA1"` magic followed by the 32-byte
`SHA-256("orchardpane-token-pin:" || pin)` token; the host replies
`"OPA1\x01"` or closes the connection (`authenticate_client` /
`authenticate_server`; `RUST-03` in
`docs/tasks/26-quality-overhaul/FINDINGS.md`).

Because a 6-digit PIN has only $10^6$ possible values (`000000`–`999999`), this
handshake fails against an active LAN attacker:

1. **TLS MITM and relay:** without a pre-pinned certificate, an active attacker
   can terminate the client's TLS connection with its own certificate and
   forward or capture the `OPA1` payload.
2. **Offline dictionary attack:** anyone who captures the token can test all
   $10^6$ SHA-256 candidates offline.
3. **Deterministic long-term credential:** the PIN hash itself is the bearer
   token, so recovering the PIN compromises future sessions.

## Decision

Introduce Pairing v2 (`OPA2`, specified in `docs/design/pairing-v2.md`) for
initial PIN enrolment while keeping `OPA1` for reconnects that already hold a
256-bit token and pinned certificate fingerprint:

1. **Balanced PAKE over TLS 1.3.** Run CPace-Ristretto255/SHA-512 through the
   `pake-cpace 0.1.7` crate inside the TLS stream. This is the crate's
   instantiation, not a claim of byte-for-byte conformance with the latest CFRG
   draft; the C ABI is the cross-language contract.
2. **TLS certificate channel binding.** In PIN mode the client records the
   observed leaf hash through `ObservedCertificate` (`pin_mode_client_config` in
   `crates/pairing/src/lib.rs`); the host uses `HostIdentity::fingerprint`.
   Both sides put that 32-byte binding into `CONTEXT_DOMAIN`
   (`"orchardpane-pair-v2 context"`) and the transcript built from
   `TRANSCRIPT_DOMAIN` (`"orchardpane-pair-v2 transcript"`), together with the
   length-prefixed `client_id` and `host_id`. A MITM with a different
   certificate makes `Hs' != Hs`, so the CPace inputs and confirmation
   transcripts diverge.
3. **Key confirmation and a fresh long-term token.** `derive_key_schedule` in
   `crates/pairing/src/v2.rs` runs
   `Hkdf::<Sha256>::new(Some(transcript), ikm = k1 || k2)` and expands
   `LABEL_CLIENT_CONFIRM` (`"orchardpane-pair-v2 client-confirm"`),
   `LABEL_SERVER_CONFIRM` (`"orchardpane-pair-v2 server-confirm"`), and
   `LABEL_TOKEN` (`"orchardpane-paired-token-v2"`). The client sends `OPC2`, the
   host verifies it before sending `OPS2`; `PairV2Client.key` and
   `PairV2Server::token()` carry the resulting fingerprint and 32-byte token.
4. **PIN rate limiting and expiry.** `PinTracker` in
   `crates/pairing/src/v2.rs` enforces single-use PINs,
   `DEFAULT_PIN_LIFETIME` (120 s), and rotation after
   `DEFAULT_MAX_ATTEMPTS` (5). The host creates a persistent
   `HostIdentity::load_or_create` identity for PIN mode and no longer logs the
   live PIN.
5. **Single C ABI core for mobile and macOS.** The opaque C ABI
   (`crates/pairing/src/ffi.rs`, `crates/pairing/include/pairing_v2.h`, gated
   behind `--features ffi`) lets Swift (`apple-client-core`, `macos-host`,
   `macos-client`) and Kotlin (`android-client`) call the same Rust state
   machine rather than reimplementing elliptic-curve cryptography.
6. **Staged rollout without silent downgrade.** `accept_pairing` in
   `crates/pairing/src/v2.rs` reads the 4-byte magic and gates legacy `OPA1`
   behind `PairingPolicy::allow_legacy_pairing` (default `true` until WS-03b
   ships, then `false`). The Tauri `connect_orchard_stream` command exposes
   `allowLegacyPairing` (default `false`) and never retries `OPA1`
   automatically; `open_paired_v2` returns `PairingError::LegacyRejected`
   instead.

## Consequences

- **Positive:** An active MITM gets at most one online guess per TLS handshake
  (capped at five tries per 120 s PIN window) and obtains zero offline
  brute-force material. Compromising a historical PIN after enrolment does not
  reveal the HKDF-derived token. The host's own copies of the PIN, PAKE keys,
  confirmation keys, and token are zeroized on drop via `zeroize`; pairing codes
  in the Tauri viewer live in the OS keychain (`src-tauri/src/storage.rs`), not
  in plaintext.
- **Negative / accepted risks:** Adds two round-trips during initial PIN
  pairing (reconnects still use one-round-trip `OPA1`). `pake-cpace 0.1.7` is
  unaudited and does not implement `ZeroizeOnDrop` on its internal `CPace`
  scalar/shared-key state. Until WS-03b disables `allow_legacy_pairing`, hosts
  remain vulnerable to `OPA1` brute-force against active PINs. The desktop
  viewer also cannot yet PIN-pair with macOS/Android hosts because they only
  speak legacy `OPA1` and no UI supplies the explicit legacy consent (known
  open issue (b) in `docs/design/threat-model.md`). The host token store
  (`<key_file>.clients.json`) and host `private-key.der` inherit the Windows
  user-profile ACL without DPAPI hardening (known limitation, see
  `docs/design/pairing-v2.md` §3).

## Alternatives

- **Audit sketch `HMAC(pin_token, server_cert_sha256)`:** Prevents naive byte
  replay across connections, but a MITM terminating TLS with its own
  certificate still receives a single HMAC over a $10^6$ keyspace and cracks the
  PIN offline.
- **Argon2id / scrypt PIN stretching without PAKE:** Even at 100 ms per hash on
  a client, $10^6$ candidates take minutes on a single GPU offline and provide
  no mutual proof of PIN knowledge to the client.
- **SPAKE2 (`spake2 = "0.4.0"` or `"0.5.0-pre.0"`, `pakery-spake2 = "0.6.2"`):**
  `spake2 0.4.0` follows an earlier draft and lacks associated-data context
  inputs; `0.5.0-pre.0` pulls pre-release RustCrypto dependencies and fails
  `docs.rs` builds; `pakery-spake2` is too new (single maintainer, 0.6.x churn).
- **SRP-6a or OPAQUE:** Augmented PAKEs designed for persistent server password
  verifiers; unnecessary round-trips and state complexity for an ephemeral
  120-second host PIN.
