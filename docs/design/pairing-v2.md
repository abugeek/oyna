# Pairing v2: PAKE with channel binding

Status: **phase 1 design, implemented in `crates/pairing`** (2026-10-28). Swift and
Kotlin ports are WS-03b. This document is the contract those ports must meet.

Finding: **RUST-03**. The audit's proposed fix (send
`HMAC(pin_token, server_cert_sha256)`) is rejected: it stops a relay, but the
attacker still holds a MAC keyed by a 10⁶-value secret and can try every PIN
offline. A low-entropy secret needs a PAKE, where one protocol run gives an
attacker exactly one online guess (see [TIPS.md §1](../tasks/26-quality-overhaul/TIPS.md)).

## 1. Current state (OPA1)

### 1.1 Message flow

`crates/pairing/src/lib.rs` implements a single handshake, `OPA1`, on top of a
TLS 1.3 connection:

```
C → S : "OPA1" ‖ token[32]                  (36 bytes, authenticate_client)
S → C : "OPA1" ‖ 0x01                       ( 5 bytes, authenticate_server)
```

The server reads exactly 36 bytes, compares the token with `constant_time_eq`,
and answers `OPA1\x01`. A mismatch closes the connection. There is no version
field and no negotiation: the first four bytes are the whole protocol tag.

`open_paired` (client) and `accept_paired` (host) wrap TLS and this handshake.
`AUTH_TIMEOUT` (10 s) is applied by the Windows host around `accept_paired`; the
crate itself does not time out individual reads.

### 1.2 How the token is derived

`PairingKey::token()` returns one of two things:

| Mode | Token | Where |
| --- | --- | --- |
| Stored pairing (Base64 code) | 32 random bytes from `OsRng` | `HostIdentity::load_or_create` |
| 6-digit PIN | `SHA-256("orchardpane-token-pin:" ‖ pin)` | `PairingKey::from_pin` |

**The long-term token used by later PIN-mode connections is derived only from
the PIN.** An attacker who recovers a 6-digit PIN therefore gets permanent
access to the host: the token is deterministic, and there is no per-connection
secret. This is the RUST-03 impact, not just a relay problem. Pairing v2 derives
the stored token from the PAKE output instead, so recovering the PIN after the
pairing does not yield the token.

### 1.3 Certificate handling

`PinnedVerifier` implements `rustls::client::danger::ServerCertVerifier`. In
fingerprint mode it compares `SHA-256(leaf DER)` with the pinned fingerprint. In
PIN mode (`PairingKey::is_pin()`) it returns `ServerCertVerified::assertion()`
without looking at the certificate, because the PIN is supposed to authenticate
the host instead. The verifier does compute the observed hash only in
fingerprint mode; v2 needs that hash in both modes, so the verifier is extended
to record it (see §2.8).

### 1.4 Hosts, clients and the other implementations

| Role | Language / location | Notes |
| --- | --- | --- |
| Windows host | Rust, `crates/windows-host/src/host.rs` (`accept_paired`) | links `orchardpane-pairing` |
| macOS host | Swift, `macos-host/Sources/OrchardPaneHost/{PairingIdentity,PairedListener,PairedBridge}.swift` | links `liborchardpane_transport` through `macos-host/Package.swift` |
| Android host | Kotlin, `android-client/.../ScreenHostService.kt` and `StreamClient.kt` | loads `liborchardpane_transport` (`System.loadLibrary`) |
| Tauri client | Rust, `src-tauri/src/stream_client.rs` (`open_paired`) | links `orchardpane-pairing` |
| macOS/iOS client | Swift, `apple-client-core/Sources/OrchardStreamCore/PairingCode.swift`, `TLSParameters.swift` | **does not link Rust today** |
| Android client | Kotlin, `android-client/.../PairingKey.kt`, `StreamClient.kt` | loads the Rust transport library |

The Swift client core and the Kotlin client re-implement OPA1 byte-for-byte
(`PairingCode.swift` lines 18–27 derive the same `orchardpane-token-pin:` hash;
`PairingKey.kt` lines 40–50 do the same). The macOS host and Android app already
link Rust today; `apple-client-core` does not, which is a cost recorded for
WS-03b.

Existing stored pairings (certificate fingerprint + 32-byte token) are unchanged
and keep using OPA1.

## 2. Design

### 2.1 Goals and non-goals

Goals:

- An active LAN attacker cannot complete a pairing without guessing the PIN, and
  gets **one** guess per protocol run.
- A passive attacker cannot test PIN guesses offline from captured traffic.
- A certificate-swapping man in the middle cannot relay the handshake, even if it
  knows the PIN: the PAKE is bound to the TLS certificate each side sees.
- Old peers keep working through an explicit, configurable legacy path, or fail
  with a typed error. A v2 client never silently downgrades.
- PINs are single-use, expire, and are rate limited.

Non-goals for phase 1:

- Replacing OPA1 for *reconnects* of already-paired devices. v2 is enrolment
  only. A v2 pairing produces a normal 32-byte long-term token; later
  connections authenticate that token with OPA1 over pinned TLS, exactly as an
  existing stored pairing does.
- Protecting against a compromised host or a user who reveals the PIN.
- Hiding the fact that pairing is happening from the LAN.
- Swift/Kotlin ports (WS-03b).

### 2.2 Threat model

| Adversary | Capability | Result |
| --- | --- | --- |
| Passive LAN attacker | records the TLS ciphertext and, at most, the OPA2 PAKE messages if TLS is terminated elsewhere | cannot derive the PIN or the PAKE key; no transcript value can be checked offline |
| Active MITM, no certificate | terminates TLS with its own certificate on the client leg | client computes `Hs' = SHA-256(MITM cert)`, host computes `Hs = SHA-256(host cert)`; PAKE context and key confirmation differ; pairing fails on both sides |
| Active MITM that relays bytes | forwards the client leg to the real host | same as above; PAKE messages cannot be replayed across contexts, and the confirmation MACs cover the transcript |
| Online PIN guesser | opens one pairing connection per guess | exactly one guess per connection; host expires/rotates the PIN after 5 failures and on success |
| Attacker who learns the PIN *after* pairing | knows the PIN | cannot derive the stored token; token came from the one-time PAKE |
| Attacker who steals the stored token | has the token | can impersonate the client, same as any bearer token; out of scope for RUST-03 |

The security of the offline-guessing property reduces to the CDH assumption in
ristretto255 for CPace, plus the PAKE construction in `pake-cpace`.

### 2.3 PAKE choice

**Chosen: CPace-Ristretto255/SHA-512, via `pake-cpace` 0.1.7.**

Checked on 2026-10-28:

| Candidate | Version / date | Downloads | Audit | Why not / why |
| --- | --- | --- | --- | --- |
| `pake-cpace` | 0.1.7, 2023-12-15 | 50,733 | none (no RUSTSEC advisory) | **chosen** |
| `spake2` (RustCrypto) | 0.4.0, 2023-07-28; 0.5.0-pre.0, 2026-01-25 | 1.56 M | none | 0.4.0 follows the earlier draft API and has no associated-data input; 0.5.0-pre.0 pulls pre-release `curve25519-dalek 5.0.0-pre.5`, `sha2 0.11.0-rc.4`, `hkdf 0.13.0-rc.4`, and its docs.rs build fails |
| `pakery-spake2` | 0.6.2, 2026-10-26 | 3,343 | none | RFC 9382, but seven months old, a single maintainer, and 0.3→0.6 in six weeks; too young to depend on for pairing |
| `spake2-conflux` | 0.6.0, 2025-10-05 | 1,333 | none | fork of the RustCrypto crate with no independent review |
| `cpace` | 0.1.0, old | small | none | older, undocumented; `pake-cpace` is the maintained port |

Reasons for `pake-cpace`:

- CPace is the CFRG-selected balanced PAKE, and its associated-data (`ad`) input
  is exactly the channel binding this protocol needs. SPAKE2's identities would
  have to carry the same bytes, but the crate's own key schedule makes the
  transcript harder to pin down.
- It is a port of jedisct1's libsodium CPace implementation by the same author,
  stable since 2020, 50 k downloads, and `#![forbid(unsafe_code)]`.
- It is small (197 lines, one file). We reviewed the version we pin; the
  workspace review is recorded here rather than treating it as a black box.
- It uses the RustCrypto `curve25519-dalek 4.1` and `hmac-sha512 1.1` stack, not
  pre-release crates.
- **No PAKE crate in this list has an independent audit.** This is the main
  residual risk. Mitigations: one implementation shared by all platforms (C ABI
  below), constant-time confirmation, fuzzing, boundary tests, and a pinned
  exact version. A future audit should cover `pake-cpace` and this transcript.

`pake-cpace` implements the CPace-Ristretto255/SHA-512 instantiation with the
`CPaceRistretto255-1/2` DSI strings. It is not claimed to match the latest
CFRG draft byte-for-byte. That is acceptable because Swift and Kotlin will call
the Rust core through the C ABI, not re-implement the PAKE. If a native port is
ever wanted, it must reproduce this crate's bytes; the test vectors in §2.7
cover our key schedule, not the PAKE internals.

### 2.4 Wire protocol

Two peers first complete TLS 1.3. In PIN mode the client still accepts any
certificate; the PAKE authenticates the host. The client records
`Hs' = SHA-256(server leaf DER)` from the verifier, the host knows
`Hs = SHA-256(own leaf DER)`. `host_id` is the lowercase hex of that hash (64
ASCII characters), so both sides derive the same identifier without sending it.

All integers are big-endian. All frames are fixed-length except the client
hello, whose client id is length-prefixed and bounded.

```
C → S  client hello     "OPA2" | version:u8 | id_len:u8 | client_id[id_len] | pake_msg_c[48]
S → C  server reply     "OPA2" | version:u8 | pake_msg_s[32]
C → S  client confirm   "OPC2" | confirm_c[32]
S → C  server confirm   "OPS2" | confirm_s[32]
S → C  abort (any time) "OPAE" | reason:u8 | detail:u8
```

- `version = 1` for this document.
- `client_id` is 1..=64 bytes of printable ASCII. It identifies a client
  installation, is generated once by the client, and is stored alongside the
  token by the host.
- `pake_msg_c` is the 48-byte CPace step-1 message (16-byte session id +
  32-byte compressed point). `pake_msg_s` is the 32-byte step-2 point.
- `detail` carries the rejected version for reason 5 and is zero otherwise.
- The server sends its reply only after the client hello parses and the PIN has
  not expired. It verifies `confirm_c` in constant time before sending
  `confirm_s`.

Sizes (named constants in `crates/pairing`):

| Constant | Value |
| --- | --- |
| `MAX_CLIENT_ID_LEN` | 64 |
| `PAKE_STEP1_LEN` | 48 |
| `PAKE_STEP2_LEN` | 32 |
| `MAX_CLIENT_HELLO_LEN` | 6 + 64 + 48 = 118 |
| `SERVER_REPLY_LEN` | 5 + 32 = 37 |
| `CONFIRM_FRAME_LEN` | 4 + 32 = 36 |
| `ABORT_FRAME_LEN` | 4 + 1 + 1 = 6 |

Every read is preceded by a length check against these constants and wrapped in
`tokio::time::timeout(AUTH_TIMEOUT, ...)`.

Abort reasons: `1` confirm mismatch, `2` PIN expired/consumed, `3` too many
attempts, `4` legacy rejected, `5` unsupported version, `6` malformed message,
`7` unexpected protocol. They map to `PairingError` variants; none carries a
secret.

### 2.5 Context, transcript and key schedule

Domain strings (exact bytes):

```
context    = "orchardpane-pair-v2 context"
transcript = "orchardpane-pair-v2 transcript"
label_c    = "orchardpane-pair-v2 client-confirm"
label_s    = "orchardpane-pair-v2 server-confirm"
label_t    = "orchardpane-paired-token-v2"
```

The PAKE context (CPace `ad`, and also the CPace identifiers) is:

```
ctx = context
   ‖ binding[32]              (Hs' on the client, Hs on the host)
   ‖ u8(len(client_id)) ‖ client_id
   ‖ u8(len(host_id))   ‖ host_id

id_a = client_id             (CPace client identifier)
id_b = host_id               (CPace server identifier)
password = the 6-digit PIN as ASCII
```

The transcript binds the wire messages and the channel binding:

```
transcript = transcript_domain
          ‖ u8(version)
          ‖ u8(len(client_id)) ‖ client_id
          ‖ u8(len(host_id))   ‖ host_id
          ‖ binding[32]
          ‖ pake_msg_c[48]
          ‖ pake_msg_s[32]
```

Key schedule. CPace returns two 32-byte keys `k1`, `k2`; concatenate them and
run HKDF-SHA256 with the transcript as salt:

```
ikm = k1 ‖ k2
prk = HKDF-Extract(salt = transcript, ikm = ikm)
K_c = HKDF-Expand(prk, label_c, 32)
K_s = HKDF-Expand(prk, label_s, 32)
token = HKDF-Expand(prk, label_t, 32)

confirm_c = HMAC-SHA256(K_c, "client-confirm" ‖ transcript)
confirm_s = HMAC-SHA256(K_s, "server-confirm" ‖ transcript)
```

The client verifies `confirm_s` in constant time and the host verifies
`confirm_c` in constant time. The long-term token is `token` on both sides; the
client stores it with the pinned `Hs'`, the host stores it for `client_id`.
`token` is never derived from the PIN, so two runs with the same PIN and the
same certificate still produce different tokens (different CPace session ids and
scalars).

Why the certificate is bound: `binding` is in `ctx`, which CPace hashes into its
generator, and also in `transcript`. A MITM that presents certificate `M` on the
client leg makes the client use `Hs' = SHA-256(M)`, while the host uses
`Hs = SHA-256(H)`. The two CPace runs derive different `prk`; the confirmation
MACs cannot match. Relaying PAKE messages does not help because the CPace
generator (and therefore the shared point) differs.

Under a MITM, the client and host also see different `client_id`? No:
`client_id` is public and is relayed by the attacker; `host_id` differs, which is
the binding. The `client_id` is included so a token is bound to the client
installation and so the host can store it.

### 2.6 PIN lifecycle and attempt limiting

`PinTracker` owns the current PIN and its policy:

| Rule | Value |
| --- | --- |
| Format | exactly 6 ASCII digits, leading zeros allowed |
| Generation | `rand::Rng::gen_range(0..1_000_000)` (uniform, not modulo) |
| Lifetime | 120 s (`PinPolicy::lifetime`) |
| Attempts before rotation | 5 (`PinPolicy::max_attempts`) |
| Single use | a successful pairing consumes the PIN |
| Failure log | `tracing::warn!` with the peer address and remaining attempts; never the PIN |
| Rotation | on the 5th failure, a successful pairing, explicit `rotate_host_pin`, or expiry: new PIN, counter reset, `regenerations += 1` |
| Expiry | after the lifetime, the host timer rotates it; attempts in the meantime return `PinExpired` |
| UI update | every rotation sends the new state through the host's latest-wins `watch` channel |

`PinTracker::begin_attempt` is called before the PAKE so an expired, consumed,
or locked-out PIN is rejected early. A failed confirmation calls
`record_failure`; the 5th failure regenerates the PIN and returns
`TooManyAttempts`. `record_success` marks the PIN used. The same tracker also
guards the legacy OPA1 path in PIN mode, so an attacker cannot bypass the limit
by forcing v1.

An attacker can still make five guesses per PIN. That is the designed bound: the
PIN rotates and the user must read the new one; there is no offline oracle.

### 2.6.1 Host PIN updates (WS-03c)

The initial PIN is still supplied by the host UI as `auth_mode: { Pin: ... }`
and becomes a `PinTracker` (`PinTracker::from_pin`). While hosting in PIN mode
the host now keeps a valid PIN at all times and publishes it to its own UI:

- Emit `host-pin-updated` once at startup and after every rotation.
- Rotate automatically when the current PIN is consumed by a successful
  pairing, when `DEFAULT_PIN_LIFETIME` (120 s) expires, or when
  `DEFAULT_MAX_ATTEMPTS` (5) failed confirmations are reached.
- Expose `rotate_host_pin` (Tauri command, no arguments, result `void`) to
  rotate immediately. It returns an error when no host is running or the host is
  not in PIN mode.
- `src-tauri/src/host.rs` re-emits the update as the `host-pin-updated` event;
  the payload is snake_case:
  `{ pin: string | null, attempts_remaining: number, expires_at_ms: number | null, active: boolean }`.
- The host-to-Tauri channel is a `tokio::sync::watch` carried in
  `HostArgs.pin_updates`/`PairingConfig.pin_updates`. Latest value wins: a slow
  or absent UI must never queue stale PINs or block pairing. The same watch
  sender is kept in the Tauri host session so `rotate_host_pin` can publish the
  new value.
- The expired case is driven by a one-second `tokio::time::interval` in the
  host accept loop (`pin_tick`), which calls `PinTracker::expire_if_needed` and
  publishes only when a rotation happened.
- The PIN is secret. It is only inside this in-process event and the zeroizing
  `PinUpdate`; it is never put in tracing fields, error strings, panic messages,
  or `Debug` output. `PinUpdate` redacts `pin` in `Debug` and zeroizes it on
  drop.

For clients, a legacy-only host produces an error whose message starts with the
single constant prefix `legacy_pairing_required:` (defined in
`src-tauri/src/stream_client.rs`). The UI may use that prefix to show the legacy
warning, but the retry still requires explicitly passing
`allowLegacyPairing: true`; there is no automatic fallback.

### 2.7 Test vectors

Fixed inputs (all values are hex unless quoted):

```
binding   = 1111...11 (32 × 0x11)
client_id = "client-0001" (11 bytes)
host_id   = "1111...11" (64 ASCII characters: the hex of binding)
pake_msg_c = 2222...22 (48 × 0x22)
pake_msg_s = 3333...33 (32 × 0x33)
k1        = 4444...44 (32 × 0x44)
k2        = 5555...55 (32 × 0x55)
```

```
ctx (136 bytes):
6f72636861726470616e652d706169722d763220636f6e746578741111111111
1111111111111111111111111111111111111111111111111111110b636c6965
6e742d3030303140313131313131313131313131313131313131313131313131
3131313131313131313131313131313131313131313131313131313131313131
3131313131313131

transcript (220 bytes):
6f72636861726470616e652d706169722d7632207472616e736372697074010b
636c69656e742d30303031403131313131313131313131313131313131313131
3131313131313131313131313131313131313131313131313131313131313131
3131313131313131313131311111111111111111111111111111111111111111
1111111111111111111111112222222222222222222222222222222222222222
2222222222222222222222222222222222222222222222222222222233333333
33333333333333333333333333333333333333333333333333333333

prk       = 38cd2097c53c54fcca3bfebf048849e7e2c2a2e8daf47b634408cf3de906faf2
K_c       = 0e7cdf77fa8aa9ba86095d7f714f272fa82aacfffe7caca2340cd85ab81a0409
K_s       = 404338640965774d34afa81544fc23c0c1d637538dfe529a86f70dd4c825630d
token     = e7d3174612a1ccb477dcc4f1f07c1ac06da82a8c37d6769b2a47efedc7c19901
confirm_c = d02e89ebf41c8b9dfb69d01db6825ce87c119351dd43f4e2e01b514eb40bca3c
confirm_s = c35b6fb5e363dca614d4a65f04c9558943651987392ff6d99bee400ca8d18f56
```

The Rust unit test `key_schedule_matches_design_vector` asserts these bytes.
`confirm_c` and `confirm_s` are the 32-byte MAC values; the wire frames prepend
`"OPC2"` / `"OPS2"`.

A client hello for these inputs is:

```
4f504132 01 0b "client-0001" 2222...22
```

### 2.8 Version negotiation and downgrade

Host policy (`PairingPolicy`):

- `allow_legacy_pairing`: default **on** until WS-03b ships, then **off**.
- `pin`: lifetime and attempt limit.

Host dispatch (`accept_pairing`) reads the 4-byte magic with a timeout:

| First bytes | `ServerAuth` | Policy | Result |
| --- | --- | --- | --- |
| `OPA1` | `Token(t)` | either | existing OPA1 token check; `PairingProtocol::V1` |
| `OPA1` | `Pin(tracker)` | `allow_legacy_pairing = true` | OPA1 with `SHA-256(pin)` token, counted by the tracker; `V1` |
| `OPA1` | `Pin` | `false` | `PairingError::LegacyRejected`; connection closes (a v1 client cannot parse the abort frame) |
| `OPA2`, version 1 | `Pin` | `allow_legacy_pairing` ignored | v2 flow; `V2` |
| `OPA2`, version 1 | `Token` | either | `UnexpectedProtocol`; a paired client should use OPA1 |
| `OPA2`, other version | any | any | `OPAE` reason 5 + `UnsupportedVersion(v)` |
| anything else | any | any | `OPAE` reason 6 + `MalformedMessage` |

The legacy OPA1 PIN path keeps the old deterministic `SHA-256(pin)` token, so it
remains brute-forceable offline. It is acceptable only as a temporary
compatibility window: it is behind `allow_legacy_pairing`, still governed by the
PIN tracker, and must be turned off when WS-03b ships. v2 clients never select
it automatically.

Client side:

- `open_paired` (existing) is the v1 path.
- `open_paired_v2` is the v2 path. It never retries v1. If the peer closes
  before an `OPA2` reply, it returns `LegacyRejected`; the UI treats that as
  "this host may only support legacy pairing" and requires explicit user
  consent before the caller invokes the v1 path. There is no automatic
  fallback, so an active attacker cannot force a downgrade.
- `PairingError::LegacyRejected` is also what a v2 client returns when it sees
  an `OPA1` magic in the server reply.

### 2.9 API surface (phase 1)

Public additions to `orchardpane-pairing`:

```rust
pub const OPA2_VERSION: u8 = 1;
pub const MAX_CLIENT_ID_LEN: usize = 64;

pub enum PairingProtocol { V1, V2 }

pub struct PinPolicy { pub lifetime: Duration, pub max_attempts: u8 }
impl Default for PinPolicy { /* 120 s, 5 */ }

pub struct PinTracker { /* redacted Debug; zeroizing PIN */ }
impl PinTracker {
    pub fn new(policy: PinPolicy) -> Self;
    pub fn from_pin(pin: &str, policy: PinPolicy) -> Result<Self, PairingError>;
    pub fn pin(&self) -> &str;
    pub fn attempts_remaining(&self) -> u8;
    pub fn regenerations(&self) -> u32;
    pub fn begin_attempt(&self) -> Result<(), PairingError>;
    pub fn record_success(&mut self);
    pub fn record_failure(&mut self, peer: &str) -> Result<(), PairingError>;
    pub fn regenerate(&mut self);
}

pub struct PairV2ClientState { /* sync state machine, zeroized */ }
pub struct PairV2ServerState { /* sync state machine, zeroized */ }

pub async fn pair_v2_client<S>(stream: &mut S, pin: &str, client_id: &str,
                               channel_binding: &[u8; 32])
    -> Result<PairV2Client, PairingError>;
pub async fn pair_v2_server<S>(stream: &mut S, pins: &mut PinTracker,
                               channel_binding: &[u8; 32], peer: &str)
    -> Result<PairV2Server, PairingError>;

pub async fn open_paired_v2(stream: TcpStream, pin: &str, client_id: &str)
    -> Result<(TlsStream<TcpStream>, PairingKey), PairingError>;

pub enum ServerAuth<'a> { Pin(&'a mut PinTracker), Token(&'a [u8; 32]) }
pub struct PairingPolicy { pub allow_legacy_pairing: bool, pub pin: PinPolicy }
pub async fn accept_pairing<S>(stream: &mut S, auth: ServerAuth<'_>,
                               channel_binding: &[u8; 32],
                               policy: &PairingPolicy, peer: &str)
    -> Result<ServerPairing, PairingError>;
```

`PairV2Client::key` is a `PairingKey` whose fingerprint is the observed `Hs'`
and whose token is the PAKE-derived long-term token. `PairV2Server` carries the
`client_id`, the token (zeroized on drop), and the protocol used. The sync state
machines are public so the C ABI and the fuzz target can drive them without an
async runtime.

### 2.10 C ABI (shared core for Swift and Kotlin)

The PAKE and key schedule live in Rust on every platform. `crates/pairing/`
builds a `staticlib` and `cdylib` when the `ffi` feature is on. The header is
`crates/pairing/include/pairing_v2.h`:

```c
typedef struct pair_v2_ctx pair_v2_ctx;

pair_v2_ctx *pair_v2_client_new(const char *pin, const char *client_id,
                                const uint8_t binding[32]);
int pair_v2_client_hello(pair_v2_ctx *, uint8_t *out, size_t cap, size_t *out_len);
int pair_v2_client_finish(pair_v2_ctx *, const uint8_t *server_reply, size_t len,
                          uint8_t *out_confirm, size_t cap, size_t *out_len,
                          uint8_t out_token[32]);
int pair_v2_client_verify(pair_v2_ctx *, const uint8_t *server_confirm, size_t len);
void pair_v2_ctx_free(pair_v2_ctx *);

pair_v2_ctx *pair_v2_server_new(const char *pin, const uint8_t binding[32]);
int pair_v2_server_reply(pair_v2_ctx *, const uint8_t *hello, size_t len,
                         uint8_t *out, size_t cap, size_t *out_len);
int pair_v2_server_verify(pair_v2_ctx *, const uint8_t *confirm, size_t len,
                          uint8_t *out_confirm, size_t cap, size_t *out_len,
                          uint8_t out_token[32],
                          char *out_client_id, size_t client_id_cap);
void pair_v2_ctx_free(pair_v2_ctx *);
```

Status codes: `0` ok, `-1` invalid argument, `-2` wrong state, `-3` confirm
mismatch, `-4` malformed message, `-5` legacy/incompatible, `-6` internal. The
functions copy into caller buffers and never retain pointers. The test
`ffi::tests::c_abi_round_trip` drives both sides through the C functions.

The macOS host and Android already link a Rust library. `apple-client-core` does
not; WS-03b must add the static library there (or use the macOS host's
`Package.swift` linker settings as the template). This is a build-system cost,
not a protocol cost.

### 2.11 Zeroization, constant time and logging

- `PairingKey` zeroizes its token on drop. `PairV2ClientState`,
  `PairV2ServerState`, `PinTracker` and `ServerPairing` zeroize their secrets.
  Transient `k1`, `k2`, `prk`, `K_c`, `K_s`, tokens and MAC keys are
  `Zeroizing`.
- Confirmation MACs are checked with `hmac::Mac::verify_slice` (constant time).
  The legacy token comparison keeps `constant_time_eq`.
- PINs, tokens, PAKE messages, and confirmation values are never logged as
  diagnostic fields. The host must expose the PIN to its own UI or operator
  through a non-log channel; tracing gets only the peer address, remaining
  attempts and an error kind. No token, PAKE message or MAC is ever logged.
- `Debug` for `PairingKey` already redacts the token; new secret-bearing types
  implement redacted `Debug` and do not derive `Debug` on raw arrays.

Residual risks:

- `pake-cpace` keeps its internal scalar and shared keys in plain structs and
  does not zeroize them on drop. We zeroize our copies, but the crate's copies
  are outside our control. This is recorded for the audit. Replacing the crate
  with a vetted, zeroizing implementation is a follow-up.
- No PAKE crate in the candidate set is independently audited (see §2.3).
- Pairing protects the *enrolment* secret. A stolen long-term token is still a
  bearer credential.

## 3. Cross-workstream requests

WS-05 and WS-06 merged before phase 1 finished, so the call sites below are now
wired in `crates/windows-host` and `src-tauri`. The snippets remain the intended
shape for reviewers and for WS-03b; the implementation notes after them record
the storage choices.

### WS-05 (Windows host, `crates/windows-host`)

`crates/windows-host/src/host.rs` currently calls
`accept_paired(&acceptor, stream, identity.pairing_key())` inside
`AUTH_TIMEOUT`. Replace the pairing branch with a version-negotiating call:

```rust
// new: one tracker per host process, PIN shown in the host UI
let mut pins = PinTracker::new(PinPolicy::default());
let policy = PairingPolicy { allow_legacy_pairing: true, ..Default::default() };
// TLS is accepted first; pairing runs inside the encrypted stream.
let mut tls_stream = acceptor.accept(stream).await?;

let stream = match tokio::time::timeout(
    AUTH_TIMEOUT,
    accept_pairing(&mut tls_stream, ServerAuth::Pin(&mut pins),
                   identity.fingerprint(), &policy, &peer.to_string()),
).await {
    Ok(Ok(pairing)) => {
        if let Some(client_id) = pairing.client_id() {
            store_v2_token(client_id, pairing.token()); // persistent, 0600
        }
        tracing::info!(%peer, protocol = ?pairing.protocol(), "pairing accepted");
        tls_stream
    }
    Ok(Err(error)) => return Err(format!("pairing: {error}")),
    Err(_) => return Err("pairing timed out".to_string()),
};
```

Notes for WS-05:

- Use a persistent `HostIdentity::load_or_create` for the certificate, not
  `HostIdentity::from_pin`, so a v2 client can pin `Hs'` across reconnects.
- The token returned by `accept_pairing` is the media token for this session
  (`admit_and_serve(..., Some(pairing.token()))`) and the token to store for
  that `client_id`.
- On the 5th failure the tracker rotates the PIN; the host UI must re-read
  `pins.pin()` and display it. Log the peer address, never the PIN.
- WS-05's host currently wraps `accept_paired` in a timeout; `accept_pairing`
  also applies per-read `AUTH_TIMEOUT`, so keep the outer timeout as a cap.
- Do not change the OPV1/OPV2 handshake. Pairing returns the same
  `AsyncRead + AsyncWrite` stream.

### WS-06 (Tauri client, `src-tauri`)

`src-tauri/src/stream_client.rs` calls `open_paired(stream, key)` in
`open_session`. Split the PIN and stored-pairing paths:

```rust
let stream: BoxedStream = if let Some(key) = pairing_key {
    if key.is_pin() {
        // Only after the user explicitly chose "pair with PIN" / legacy consent.
        let pin = key.pin_text()?;              // see request below
        let (tls, new_key) = tokio::time::timeout(
            Duration::from_secs(15),
            open_paired_v2(stream, pin, &client_id),
        ).await??;
        persist_pairing(&new_key);              // fingerprint + PAKE token
        Box::new(tls)
    } else {
        let tls = tokio::time::timeout(
            Duration::from_secs(15),
            open_paired(stream, key),
        ).await??;
        Box::new(tls)
    }
} else {
    Box::new(stream)
};
```

`client_id` must be generated once per installation and persisted (for example
in the existing peer profile store). It must be printable ASCII, 1–64 bytes.
`PairingKey` does not expose the original PIN text today; add a safe accessor in
a follow-up or keep the PIN in the caller (do not log it).

On `PairingError::LegacyRejected`, do not retry automatically. Show a warning
that the host may only support legacy pairing and require an explicit user
choice before calling `open_paired` with the PIN.

Implementation notes (phase 1 wiring):

- `crates/windows-host` creates or loads `<key_file>.identity` and stores v2
  tokens in `<key_file>.clients.json`, keyed by `client_id`. POSIX platforms get
  `0600`; on **Windows** the file inherits the user's profile ACL and has no
  additional DPAPI or explicit ACL hardening. The host identity private key
  (`<key_file>.identity/private-key.der`) has the same exposure: any process
  running as that user can read both. This is accepted for phase 1 and recorded
  as a follow-up hardening item.
  `--pairing-pin` without a key file uses
  `%LOCALAPPDATA%\orchardpane\host-identity.key`.
- The host accepts OPA1 token reconnects from the token store even when legacy
  *PIN* pairing is disabled; the policy only gates the deterministic
  `SHA-256(pin)` path.
- Tauri keeps the non-secret `client-id` in the config directory
  (`<config>/orchardpane`). A successful OPA2 enrolment stores the Base64
  fingerprint+token in the **OS keychain** under service
  `dev.orchardpane.app.pairing` and account `pairing:<host:port>`. The old
  `pairings.json` is migrated into the keychain and removed; keychain errors are
  returned as `AppError`, never replaced by a plaintext fallback.
- The Tauri command accepts `allowLegacyPairing` (default `false`). It is the
  only way to select OPA1 for a PIN credential; the UI must show the legacy
  warning and ask before setting it.

### WS-03b (Swift and Kotlin)

- Call the C ABI for client and host roles; do not re-implement CPace.
- `apple-client-core` must link the Rust static library first (see §2.10).
- Add interop tests: Rust host ↔ Swift client, Rust host ↔ Kotlin client,
  Swift host ↔ Rust client, Kotlin host ↔ Rust client.
- Flip `allow_legacy_pairing` to `false` after the ports ship.

## 4. Test plan

`cargo test -p orchardpane-pairing` must cover:

| Test | What it proves |
| --- | --- |
| `v2_pairs_with_correct_pin` | happy path over `tokio::io::duplex`; client and server derive the same token |
| `v2_rejects_wrong_pin` | typed `ConfirmMismatch`, no token |
| `v2_detects_mitm_cert_swap` | real TLS proxy with a different certificate; both sides fail confirmation |
| `v2_token_independent_of_pin` | two runs with the same PIN/cert give different tokens |
| `transcript_does_not_permit_offline_pin_guessing` | a captured transcript has no value checkable with a candidate PIN; the old `SHA256(pin)` token never appears |
| `pin_single_use` | second success with the same PIN is `PinExpired` |
| `pin_expires` | paused time + 121 s → `PinExpired` |
| `pin_regenerates_after_5_failures` | 5 failures rotate the PIN and return `TooManyAttempts` |
| `v1_still_accepted_when_legacy_allowed` | OPA1 PIN pairing works through `accept_pairing` |
| `v1_rejected_when_legacy_disallowed` | `LegacyRejected` |
| `v2_client_does_not_fall_back` | a v1-style reply yields `LegacyRejected`, never OPA1 |
| `key_schedule_matches_design_vector` | §2.7 bytes |
| `ffi::tests::c_abi_round_trip` | C entry points drive a full pairing |
| fuzz `pairing_v2_server` | arbitrary client bytes never panic or allocate unboundedly |

The fuzz target lives in `fuzz/fuzz_targets/pairing_v2_server.rs` and is
registered in `fuzz/Cargo.toml`.

Host-level end-to-end tests live in `crates/windows-host/src/host.rs`:
`e2e_v2_client_pairs_with_the_host_and_token_reconnects`,
`e2e_v1_client_works_when_legacy_is_allowed`,
`e2e_v1_client_is_rejected_when_legacy_is_disallowed` and
`e2e_existing_pairing_code_still_reconnects`.

## 5. Alternatives considered

- **HMAC(PIN token, certificate hash)** (the audit's fix): rejected, because the
  attacker can still test all 10⁶ PINs offline against the MAC. See TIPS §1.
- **Hash the PIN with Argon2/scrypt before sending it**: still an offline
  dictionary attack on a 10⁶ space; stretching only slows it.
- **SRP**: an augmented PAKE would protect a stored verifier, but the host holds
  the PIN only for two minutes and does not need a password file. SRP also needs
  a large prime group and more wire messages.
- **OPAQUE**: overkill; it protects a server-side password file that this
  protocol does not have, and it needs a registered envelope per client.
- **SPAKE2 via RustCrypto `spake2` 0.4.0**: no associated-data input and an
  older draft; a wrapper would have to invent the binding. CPace gives us the
  binding directly.
