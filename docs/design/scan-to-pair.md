# Scan to pair

Status: **N8 approved by the owner on 2026-11-04** ("a camera scan of the QR
replaces the code comparison"). This document is the design for review before
code. It changes pairing, so the owner reviews it as protocol and trust work
(Phase 1 approval: "the owner reviews protocol, TLS/trust").
Context: [phase-0-core-and-trust.md](phase-0-core-and-trust.md) §2,
[native-experience.md](native-experience.md) §9 item 1,
[phase-2-effortless-connection.md](phase-2-effortless-connection.md) track B.

## 1. What the person does

1. The computer shows a QR code: on first launch (F1), and under
   **Add a device**.
2. On the phone or tablet, open Oyna (or the system camera) and point it at the
   code.
3. The computer asks one question: **"Add Aziza's iPhone?"** with **Add** and
   **Not now**. The phone asks nothing after a scan inside Oyna; scanning was
   its answer. A link from outside Oyna, which includes the system camera, a
   web page and other apps, asks on the phone first, because Oyna can't tell
   who opened it (owner, 2026-12-22).
4. Bloom and the dutar pluck on both. The phone joins your device group.

No digits and no emblems to compare. Comparing and typing the code stay for
every case without a camera.

## 2. What exists

- Pairing is commitment-based numeric comparison in `crates/core/src/pairing`
  (sans-IO `PairingSession`; messages `Commit`, `Response`, `Reveal`,
  `Confirm`, `Reject`). The transcript includes the TLS 1.3 exporter value, so
  a relayed exchange gives each side a different transcript.
- Three confirmation modes today: **compare** (both tap Yes), **show** (this
  side only shows the code, `show_only`), **type** (`enter_code` checks the
  typed digits in constant time). Each side then signs the transcript with its
  identity key (`Confirm`).
- `OfferGate`: an offer lives 120 s; 5 rejections lock pairing for 30 s.
- Android already parses `oyna://host:port?code=…` invite links
  (`ConnectActivity.kt:69`); nothing else reads them.

## 3. Design

Scan adds a fourth mode: **scan**. The camera carries a 256-bit secret, chosen
before the connection exists, instead of a 6-digit code typed after it.

### 3.1 The QR payload

```text
https://<site>/p#v=1&o=<offer id>&s=<secret>&k=<key tag>&a=<addresses>
```

| Field | Size | Meaning |
|---|---|---|
| `v` | — | Payload version, `1`. |
| `o` | 8 bytes | Offer id: names the offer on the host. |
| `s` | 32 bytes | One-time secret from the system CSPRNG. |
| `k` | 16 bytes | Key tag: `HMAC-SHA256(s, "oyna-scan-key-v1" ‖ host identity public key)`, first 16 bytes. |
| `a` | ≤ 4 entries | LAN addresses and port of the host, e.g. `192.168.1.10:5901`. |

Bytes are base64url without padding. The values sit in the **fragment**
(after `#`), which a browser never sends to a server, so if the phone has no
Oyna yet and the link opens the website, the secret still stays on the phone.
With Oyna installed, the link opens the app (universal link on Apple, App
Link on Android). `<site>` is the product domain once it is chosen ("Oyna
Share"); until then the app also accepts the same fields as `oyna://p#…`.

The QR has **no name and no device id**. The key tag is keyed by the secret,
so a photo of the code doesn't reveal which device it belongs to, and two codes
from the same device can't be linked.

Rust generates the payload and the QR matrix (one shared encoder, rendered by
each platform as a bitmap or path). Swift, Kotlin and C# never build it, per the
rule that only Rust speaks the protocol.

### 3.2 The exchange

The phone (scanner) connects to an address from `a` and runs the existing
exchange over TLS, with the offer id in the first message. Then:

1. **The phone checks the computer.** After `Response`, it recomputes the key
   tag from the computer's identity public key and `s` and compares it with `k`
   in constant time. A mismatch ends the session: the phone reached a device
   other than the one on the screen.
2. **The phone proves it saw the screen.** It sends a new message,
   `ScanProof { mac }`, where

   ```text
   scan_key = HKDF-SHA256(salt = transcript, ikm = s, info = "oyna-scan-proof-v1")
   mac      = HMAC-SHA256(scan_key, "oyna-scan-proof-v1" ‖ transcript)
   ```

   The transcript already binds both identity keys, both ephemeral keys, both
   nonces and the TLS exporter value, so the proof can't be replayed on
   another connection or moved to another device.
3. **The computer verifies** `mac` in constant time (`ring::hmac::verify`).
   A wrong proof counts as a rejection in `OfferGate`.
4. **The computer asks the person** "Add Aziza's iPhone?". The name is the
   one the phone sent in the exchange. On **Add**, both sides send the
   existing signed `Confirm`, and the pairing is stored as a direct pairing
   (default personal permissions), then announced to the group by
   introduction as today.

The commit, reveal and X25519 steps run unchanged. Scan mode only replaces how
the person confirms, which keeps one state machine and one set of tests.

### 3.3 Offer lifetime

- A scan offer is **single use**: the first valid proof consumes it.
- While the QR is on screen, the secret **rotates every 30 s** (new `o`, `s`
  and `k`). The previous one stays valid for 5 s so a scan in progress
  doesn't fail.
- The whole offer still ends after 120 s (`OFFER_LIFETIME`). The QR is
  replaced by **Show code again**.
- 5 bad proofs lock scan pairing for 30 s (`MAX_REJECTIONS`, `LOCKOUT`), and
  the screen says "Too many tries. Wait 30 seconds."
- The QR is shown only while the person has F1 or **Add a device** open. It is
  never in a notification, a widget, a log or a crash report.

### 3.4 Where it applies

| Case | Scan to pair? |
|---|---|
| Your own devices (personal group) | Yes |
| Room pairing (classroom panel) | No: stays code comparison with the admin PIN (Phase 2 D3) |
| Help someone / one-off visitor | No: that is not pairing |
| Headless Mac | No: no screen to show a QR; existing setup flow |
| Over the relay (Phase 4) | No, LAN only, until a separate decision |

Who shows and who scans: a device with a screen shows (Windows, Mac, Android,
iPad). A device with a camera scans (iPhone, iPad, Android). A phone can show a
code for another phone. Laptop webcams don't scan in this version.

### 3.5 Compatibility

- The host advertises `"pairing": {"scan": 1}` in its capabilities. A scanner
  that read a `v=1` QR refuses any host that doesn't advertise scan mode. It
  never falls back to an unconfirmed pairing.
- `ScanProof` is a new pairing message type, sent only in scan mode, so older
  peers never see it. Pairing versions follow the 12-month rule as before.

## 4. Threats

| Attack | Result |
|---|---|
| Someone else on the network intercepts the connection | Fails: the phone checks the key tag, and the computer checks the proof bound to the TLS exporter. |
| Someone photographs the QR from across the room | Within 30 s and on the same LAN, they could try first. The computer still shows **their** device name and needs **Add**. The rotation and single use limit the window. |
| A scammer asks the victim to send a photo of the screen | The scammer must be on the victim's LAN (no relay pairing, §3.4) and still needs the victim to tap **Add** on a name they don't know. The Add sheet carries the same warning as consent: "Only add your own devices." |
| A fake QR on someone else's screen | The phone pairs with the device whose screen it scanned, as with comparing codes on that screen. The phone shows the device's name on success, and the pairing can be removed from any device. |
| A web page or another app opens a pairing link | The phone asks "Add …?" first and pairs only on **Add**. |
| Brute force of the proof | 256-bit secret, 5 tries per 30 s. |
| Linking a photographed QR to a device | Not possible: no name or id in the payload, and the key tag changes with every secret. |

Compared with code comparison (a 1-in-a-million chance per attempt for an
active attacker), scan mode is stronger against a network attacker and
removes the human comparison step, which is where people make mistakes.

## 5. Platform work

| Platform | Show | Scan |
|---|---|---|
| Windows | QR in F1 and Add a device | — |
| Mac | Same | — |
| iPad | Same | VisionKit `DataScannerViewController` in the app; the system camera opens the universal link |
| iPhone | Same | Same |
| Android | Same | CameraX with a bundled open-source decoder so F-Droid builds work; the system camera opens the App Link |

The phone asks for camera permission only when the person taps **Scan**, after
one sentence of explanation. "Type a code instead" is always on the scan
screen.

## 6. Milestones

1. `crates/core`: scan offers (`ScanOffer` with rotation, single use and the
   gate), the payload encoder and parser, key tag, `ScanProof`, test vectors,
   and a fuzz target for the payload parser.
2. QR matrix generation in Rust and the FFI surface (UniFFI for Swift and
   Kotlin, the C ABI for Windows).
3. Show the QR on all four apps (F1 and Add a device).
4. Scan on iPhone, iPad and Android, plus universal links and App Links.
5. Rig check: pair a fresh iPhone and a fresh Android phone with the Windows PC
   and the Mac by scanning only, and record time from scan to Bloom (target
   ≤ 3 s).

## 7. Tests

- Unit: valid scan pairing; wrong key tag; wrong proof; replayed proof on a
  second connection (different exporter); expired, rotated and consumed
  offers; lockout after 5 bad proofs; a scanner that refuses a host without
  scan capability.
- Test vectors for the key tag and the proof, as for the existing derivation.
- Fuzz: payload parser (`fuzz/fuzz_targets/scan_payload.rs`).
- No logging of `s`, `k`, `mac` or the full payload; zeroize `s` on drop.

## 8. Open points for the owner

- [x] The computer's one question "Add Aziza's iPhone?" stays (owner,
      2026-11-04). Scanning alone never completes a pairing.
- [ ] Product domain for the universal link (until then `oyna://p#…`).
- [ ] Android scanner library for F-Droid builds (open-source decoder,
      licence to check against AGPL-3.0).
