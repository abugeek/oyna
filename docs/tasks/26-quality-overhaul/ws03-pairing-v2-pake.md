# WS-03 — Pairing v2: PAKE with Channel Binding

**Branch:** `quality/ws03-pairing-v2` · **Wave:** 1 (phase 1: Rust) → Wave 2 (phase 2:
Swift and Kotlin ports, as WS-03b) · **PR title must start with `[protocol]`**

## Goal

Make first-time PIN pairing safe against an active attacker on the same LAN. Today
the client accepts *any* certificate in PIN mode, then sends a token derived from the
PIN. Someone in the middle can relay the token, or brute-force the 6-digit PIN offline
in milliseconds.

**Why the audit's fix is not enough:** binding an HMAC of the PIN token to the server
certificate stops relaying. But the attacker still receives
`HMAC(SHA256(pin), attacker_cert)` and can try all 10⁶ PINs offline. A low-entropy
secret needs a **PAKE**: each protocol run gives an attacker exactly one online guess.

## Owns

- **Phase 1:** `crates/pairing/**`, `docs/design/pairing-v2.md` (new), and the call sites in
  `src-tauri` / `crates/windows-host` that select the protocol version. Keep those edits
  minimal, and list them in the PR, since those files belong to WS-05 and WS-06.
- **Phase 2 (WS-03b, after WS-09 and WS-10 merge):**
  `apple-client-core/Sources/OrchardStreamCore/{PairingCode,TLSParameters}.swift`,
  `android-client/.../{PairingKey,PairingStore}.kt`, and the pairing functions in
  `android-client/.../StreamClient.kt` and the hosts.

## Finding

RUST-03.

## Step 0: read and map the current protocol (write this down first)

Before designing anything, write `docs/design/pairing-v2.md` §1 "Current state", covering:
- the `OPA1` message flow (`authenticate_client` / `authenticate_server` in
  `crates/pairing/src/lib.rs`)
- how `PairingKey::token()` is derived (PIN mode vs. stored pairing)
- **whether the long-term token used by later paired connections is derived from the
  PIN.** If it is, an attacker who recovers the PIN also gets permanent access. v2 must
  derive it from the PAKE output instead.
- which binaries host pairing (Windows host in Rust, macOS host in Swift, Android host
  in Kotlin) and which connect (Tauri in Rust, iOS/macOS client in Swift, Android in
  Kotlin)
- where Swift and Kotlin re-implement OPA1 (`PairingCode.swift`, `TLSParameters.swift`,
  `PairingKey.kt`, `StreamClient.kt`)

## Design (put it in `docs/design/pairing-v2.md` §2, and get the user's sign-off in the PR before merging)

```
TLS 1.3 (client still accepts any cert in PIN mode — the PAKE authenticates instead)
  client records Hs' = SHA-256(server leaf cert as seen)
  server knows      Hs  = SHA-256(own leaf cert)

C → S : "OPA2" ‖ version ‖ pake_msg_C
S → C : "OPA2" ‖ pake_msg_S
        both derive K from the PAKE, with context
        ctx = "orchardpane-pair-v2" ‖ Hs(as known to each side) ‖ client_id ‖ host_id
C → S : confirm_C = HMAC(K_c, "client-confirm" ‖ transcript)
S → C : confirm_S = HMAC(K_s, "server-confirm" ‖ transcript)   (only after confirm_C checks out)
        long_term_token = HKDF(K, "orchardpane-paired-token-v2")   (never derived from the PIN)
        client pins Hs'; server stores the token for client_id
```

- A MITM has a different `Hs` on each leg, so the contexts differ, key confirmation
  fails, and the attacker learns nothing that allows an offline guess.
- **PAKE choice:** CPace (the CFRG-selected balanced PAKE) or SPAKE2 (RFC 9382). Before
  choosing a crate, check its maintenance and audit status, and whether it implements
  the RFC/draft byte-for-byte (this matters if Swift/Kotlin implement it natively).
  Record the choice and the reasons in the design doc.
- **One implementation for all three languages (recommended):** Swift already links a
  Rust static library (`liborchardpane_transport`), and Android loads a Rust JNI library.
  Expose a small C ABI for the PAKE state machine (`pair_v2_start`, `pair_v2_finish`,
  `pair_v2_confirm`). Then Swift and Kotlin only do I/O, which avoids three diverging
  crypto implementations. Check that both platforms really link Rust today. If they
  don't, note the cost and decide with the user.
- **Host policy:** PIN is single-use, expires (2 minutes default), and is regenerated
  after 5 failed attempts. Each failure is logged with the peer address. Use
  constant-time comparisons everywhere (the existing `constant_time_eq` is fine).
- **Versioning and downgrade:** hosts accept `OPA1` and `OPA2` behind a setting,
  `allow_legacy_pairing` (default **on** until WS-03b ships, then **off**). Clients that
  speak v2 **never silently fall back** to v1, because an attacker could force the
  downgrade. If the host only speaks v1, show a clear UI warning and require explicit
  consent.
- Existing stored pairings (fingerprint + token) keep working. Only *new* pairings use v2.

## Phase 1 steps (Rust)

1. Add a typed `PairingError` variant for each failure: `ConfirmMismatch`, `PinExpired`,
   `TooManyAttempts`, `LegacyRejected`.
2. Implement `pair_v2_client` / `pair_v2_server` in `crates/pairing`, as pure functions
   over `AsyncRead + AsyncWrite`, so they're testable over `tokio::io::duplex`.
3. Keep `PinnedVerifier` accepting any cert in PIN mode, but expose the observed leaf
   hash to the v2 flow. In fingerprint mode, nothing changes.
4. Wire version selection into the Rust client (Tauri) and the Rust host (Windows host).
   Keep the call-site edits small.
5. Add the C ABI (if chosen) behind a `ffi` feature, with a header in
   `crates/pairing/include/pairing_v2.h`, and a Rust-side test that drives it through the
   C functions.

## Tests

- `v2_pairs_with_correct_pin`, `v2_rejects_wrong_pin`, `v2_detects_mitm_cert_swap` (the
  test proxies TLS with a different cert, and both sides fail confirmation).
- `v2_token_independent_of_pin`: two pairings with the same PIN give different tokens.
- `pin_single_use`, `pin_expires`, `pin_regenerates_after_5_failures` (paused tokio time).
- `v1_still_accepted_when_legacy_allowed`, `v1_rejected_when_legacy_disallowed`.
- A fuzz target, `pairing_v2_server.rs`, that feeds arbitrary client bytes into the
  server state machine.

## Phase 2 steps (WS-03b, Swift and Kotlin)

1. Call the shared PAKE core from Swift (`apple-client-core`) and Kotlin (Android) for
   both the client and host roles.
2. Run cross-language interop tests: Rust host ↔ Swift client, Rust host ↔ Kotlin client,
   Swift host ↔ Rust client, Kotlin host ↔ Rust client. Use `scripts/` smoke tests, or a
   new `scripts/pairing-interop.py` driver.
3. Flip `allow_legacy_pairing` to default **off**. Update `README.md` and
   `android-client/README.md`.

## Verify

```bash
cargo test -p orchardpane-pairing
```

Then pair the Tauri app with the Windows host on two machines, and check that an
existing paired device still reconnects without re-pairing.

## Done when

- The design doc is approved.
- Every phase 1 test passes.
- The MITM test proves that a certificate swap fails.
- Legacy behavior sits behind the setting.
- The phase 2 work is filed as WS-03b.

## Tips

- Don't invent crypto. Use the PAKE crate's API as documented, and HKDF/HMAC from
  RustCrypto. The only original parts are the transcript and the context strings, and
  those belong in the design doc.
- Put test vectors (inputs → expected messages) in the design doc, so a later native
  port can be checked byte-for-byte.
