# ADR 0001: PAKE-Based Pairing v2 (`OPA2`) with CPace and TLS Channel Binding

## Status

Accepted (Phase 1 implemented in `crates/pairing/src/v2.rs`, `crates/pairing/src/ffi.rs`, and `crates/windows-host/src/host.rs` on branch `quality/ws03-pairing-v2`; Phase 2 Swift/Kotlin client ports pending in `WS-03b` and Tauri client wiring pending in `src-tauri/src/stream_client.rs`).

## Context

In legacy `OPA1` PIN pairing (`crates/pairing/src/lib.rs`: `PairingKey::from_pin` and `PinnedVerifier`), the client connects over TLS 1.3 while accepting any server certificate when no fingerprint is pinned yet (`expected_sha256: None`). The client then sends a 4-byte `"OPA1"` magic header followed by `SHA-256("orchardpane-token-pin:" || pin)` and receives `"OPOK"` or `"OPER"` (`RUST-03` in `docs/tasks/26-quality-overhaul/FINDINGS.md`).

Because a 6-digit numeric PIN has only $10^6$ possible values (`000000`–`999999`), this handshake fails against an active LAN attacker (e.g., ARP/NDP or mDNS spoofing):
1. **TLS MITM & Relay:** Without a pre-pinned certificate fingerprint, an active attacker can terminate the client's TLS connection with its own certificate and forward or capture the 36-byte `OPA1` payload.
2. **Offline Dictionary Attack:** Any attacker who captures the wire token can test all $10^6$ SHA-256 candidates offline in under a millisecond to recover the PIN.
3. **Deterministic Long-Term Credential:** The PIN hash itself acts as the bearer token, so recovering the PIN compromises future sessions.

## Decision

We introduce Pairing v2 (`OPA2` wire magic, specified in `docs/design/pairing-v2.md` and implemented in `crates/pairing/src/v2.rs`) for initial PIN enrolment while keeping `OPA1` for reconnects that already hold a 256-bit random token and pinned server certificate fingerprint:

1. **Balanced PAKE over TLS 1.3:** Run **CPace-Ristretto255/SHA-512** (`pake-cpace = "0.1.7"`, `draft-irtf-cfrg-cpace`) inside the TLS 1.3 stream.
2. **TLS Certificate Channel Binding:** Both sides extract the SHA-256 digest of the leaf certificate presented on their own TLS connection (`peer_cert_sha256` / `Hs'` on the client; `own_cert_sha256` / `Hs` on the host) and bind it into the CPace context string (`"orchardpane-pake-v2-ctx"` + length-prefixed `client_id`, `host_id`, and `cert_sha256`) and full transcript hash. If a MITM substitutes its certificate, `Hs' != Hs`, causing the two peers to derive unrelated CPace secrets (`k1`, `k2`).
3. **Key Confirmation & Fresh Long-Term Token Derivation:** Using `HKDF-SHA256(salt = SHA-256(transcript), ikm = k1 || k2)`, derive separate confirmation keys (`K_c`, `K_s`) and a fresh 32-byte long-term `token` (`info = "orchardpane-pake-v2-token"`). Exchange explicit HMAC-SHA256 tags (`OPC2` from client, `OPS2` from host) before returning `PairedSession { stream, peer_cert_sha256, token }`.
4. **PIN Rate Limiting & Expiry:** `PinTracker` enforces single-use PINs, a 120-second TTL (`PIN_LIFETIME`), and automatic PIN invalidation/rotation after 5 failed attempts (`MAX_FAILURES`).
5. **Single C ABI Core for Mobile/macOS:** Expose an opaque C ABI (`crates/pairing/src/ffi.rs`, `crates/pairing/include/pairing_v2.h`, gated behind `--features ffi`) so Swift (`apple-client-core`, `macos-host`, `macos-client`) and Kotlin (`android-client`) call the same Rust state machine rather than reimplementing elliptic-curve cryptography.
6. **Staged Rollout without Silent Downgrade:** `accept_paired_v2` inspects the 4-byte magic (`OPA2` vs `OPA1`) and gates legacy `OPA1` behind `PairingPolicy::allow_legacy_pairing` (default `true` until `WS-03b` ships, then `false`). `open_paired_v2` never auto-downgrades (`PairingError::LegacyRejected`).

## Consequences

- **Positive:** An active MITM gets at most one online guess per TLS handshake (capped at 5 tries per 120 s PIN window) and obtains zero offline brute-force material. Compromising a historical PIN after enrolment does not reveal the HKDF-derived `token`. Ephemeral secrets (`Pin`, `LongTermToken`, `Subkeys`) are scrubbed on drop via `zeroize`.
- **Negative / Risks:** Adds 2 round-trips during initial PIN pairing (reconnects still use 1-RTT `OPA1`). `pake-cpace 0.1.7` has not undergone an independent third-party cryptography audit and does not implement `ZeroizeOnDrop` on its internal `CPace` scalar struct. Until `WS-03b` disables `allow_legacy_pairing`, hosts remain vulnerable to `OPA1` brute-force against active PINs.

## Alternatives

- **Audit sketch `HMAC(pin_token, server_cert_sha256)`:** Prevents naive byte replay across connections, but a MITM terminating TLS with its own certificate still receives a single HMAC over a $10^6$ keyspace and cracks the PIN offline in milliseconds.
- **Argon2id / scrypt PIN stretching without PAKE:** Even at 100 ms per hash on a client, $10^6$ candidates take minutes on a single GPU offline and provide no mutual proof of PIN knowledge to the client.
- **SPAKE2 (`spake2 = "0.4.0"` or `"0.5.0-pre.0"`, `pakery-spake2 = "0.6.2"`):** `spake2 0.4.0` lacks associated-data context inputs in `start_symmetric`; `0.5.0-pre.0` pulls pre-release RustCrypto dependencies and fails `docs.rs` builds; `pakery-spake2` is too new (`2026-03`, single maintainer).
- **SRP-6a or OPAQUE:** Augmented PAKEs designed for persistent server password verifiers; unnecessary round-trips and state complexity for an ephemeral 120-second host PIN.
