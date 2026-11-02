# Oyna threat model (Phase 1 review)

Status: **reviewed 2026-11-02**, re-checked at phase close (SEC9).
Scope: Oyna Host on macOS, the Windows WinUI viewer, the iOS/Android clients,
the login-window helper and the privileged daemon, the update channel and the
developer/build supply chain. The Tauri viewer is frozen and out of scope.

This document is the expanded form of the table in
[plan 13](../plans/phase-1/13-security-hardening.md). It records what an
attacker can do, what the build actually prevents today (with the file that
does it), and what is still open so the external audit has a precise target.

## Assets

| Asset | Why it matters |
|---|---|
| The Mac screen and its pixels | A session is a live view of everything on the desktop, including notifications, mail and password managers |
| Host input | Injected clicks/keys can install software, approve prompts, or sign in |
| Device identity and pairing key | Impersonating the Mac to a viewer, or a viewer to the Mac |
| Files received from a visitor | Unwanted code execution on the Mac |
| The login-window session | Pre-auth access to the Mac; the highest-value surface |
| The update channel | Code execution on every installed host/viewer |
| Logs and diagnostics | Leaking device names, paths, keys or file contents |

## Trust boundaries

```
LAN / Wi-Fi
  │  mDNS (unauthenticated, spoofable)
  │  TCP 5901 + TLS 1.3 (rustls/ring)      ← viewer ↔ host
  │  OYN2 UDP (AES-256-GCM, per-session)   ← media, input, cursor, hints
  ▼
Viewer process (Windows WinUI + oyna-win-ffi, iOS, Android)
  │  process boundary: C ABI / JNI
  ▼
Host engine (crates/host + crates/host-macos)
  │  device store (macOS Keychain-wrapped identity, Windows DPAPI store)
  │  one-off consent prompt (AppPrompter)
  ▼
Login-window helper (same app binary, --login-window, launchd LoginWindow)
  │  XPC (code-signature checked)
  ▼
oyna-privileged (root, on demand) — four narrow calls only
```

## Attacker table (Phase 1)

| Attacker | Can | Must not | What stops it today | Status |
|---|---|---|---|---|
| Someone on the same LAN/Wi-Fi | See, drop, replay, inject and spoof packets; run mDNS impostors | Watch a session, inject input, learn keys, pair without the person, make a device silently connect to them | TLS 1.3 with device certificates (`crates/viewer`, `crates/core`); OYN2 AES-256-GCM with per-session keys from the TLS exporter and a replay window (`crates/oyna-transport/src/crypto.rs`); no plaintext path in any host or viewer (SEC1/SEC2); pairing requires the compare code + emblem (`crates/pairing`) | **Pass** |
| A one-off visitor the person allowed | Send input after the 10 s delay; request files (once SEC6 ships) | Escalate to a trusted device, read files, act after the hour cap, make the host open a file | Consent prompt per connection (`AppPrompter`); `ONE_OFF_CONTROL_DELAY` = 10 s; the session is capped by a 3,600 s timeout; files are currently never offered to one-off visitors (SEC6 adds the prompt); no trusted-device store write on the one-off path | **Pass** (files safe-by-absence until SEC6) |
| A trusted but compromised peer device | Everything its permissions allow | Gain more permissions, re-add a revoked device, crash or take over the host | Permissions are latched at admission (`ViewerAccess`), revocation removes the device from the store, and the host applies messages only through the permission checks being centralised in SEC3; no remote code path writes the trust store | **Pass after SEC3** |
| Malformed media from any peer | Arbitrary bytes in video, audio, cursor shapes, hints, tiles | Memory corruption in Rust parsers, GPU driver or shader; a GPU hang that takes the viewer down | Safe Rust parsers; explicit size/extent validation (cursor ≤ 256×256 and hotspot inside, tiles inside the frame, motion hint ≤ 64 regions, audio frame count 1–4); CPU checks before GPU upload; fuzz targets for every parser (SEC4) | **Pass after SEC4** |
| A local unprivileged process on the host | Call the XPC service, read user files | Use the privileged daemon beyond its four calls | `oyna-privileged` checks the caller's code signature against the app's designated requirement and validates fixed-layout arguments | **Pass** (rig-proven) |
| The update channel | Serve a tampered binary | Get it installed | TLS to the feed host; Velopack verifies its own package hashes. **No code signing yet** (no Developer ID / EV certificate) | **Open** |
| The login-window helper itself | Own the pre-auth session | Turn a helper bug into root compromise | It runs as a launchd LoginWindow agent with the app's own identity and no root helper involvement after install | **Open (see R1)** |
| Logs / diagnostics | Read local log files | Learn keys, codes, tokens, full received paths | `scripts/check-log-secrets.py` refuses a logging call that names a known secret field; it runs nightly (SEC8) | **Pass** |

## Residual risks (open at 2026-11-02)

**R1 — the login-window helper is not privilege-split (high, owner decision).**
Plan 13 rule 6 asks for `oyna-lw-media` (capture/encode/input only) and
`oyna-lw-net` (unprivileged `_oyna`, sockets, TLS, protocol) with a socketpair
between them. What ships is one app binary started by launchd with
`LimitLoadToSessionType=LoginWindow` and **no `UserName` key**
(`macos-host/Sources/OynaHostKit/LoginWindowInstaller.swift`), so the whole
listener, TLS stack, protocol parser, capture and input injection run in the
login-window (root) context. The blast radius of a parser bug there is root.
Mitigation until the split: the same safe-Rust parsers and the SEC4 fuzz
targets apply to this path, the daemon does not expose extra calls, and the
helper only runs while the login screen is up. This is a Phase 2 item unless
the owner wants it before the public release.

**R2 — unsigned artifacts (high, external).**
No Developer ID or Windows EV certificate is available, so the DMG and the
Velopack packages are unsigned. The `UNSIGNED-BUILD.txt` marker records it, the
feed URLs are placeholders, and the updater's signature refusal (SEC7) is
unverified. Do not publish until this is closed.

**R3 — no external audit yet (medium, plan 13 rule 11).**
The audit scope is in [`audit-scope.md`](audit-scope.md). Schedule it before
the first public release; it is not a Phase 1 gate.

**R4 — the one-off consent prompt is a human decision (low).**
A person can be social-engineered into allowing control. The 10 s delay, the
one-hour cap and the absence of trusted-device escalation bound the damage.
The prompt names the peer address, not a verified name.

**R5 — mDNS is unauthenticated (low).**
The record is neutral (`rid`, `role`, `state`, `ver`) and the SRV target still
uses the Mac's Local Host Name (`Abdullahs-Mac-mini.local`). Old builds that
have not updated advertise personal `name`/`uuid` fields. The setup warning
about a personal host name (plan 14 A) is not implemented.

**R6 — resume tokens live in memory only (low).**
A host restart ends a resume; there is no on-disk token. The 30 s budget caps
the retry window.

**R7 — audio is negotiated without a mute guarantee (low).**
The host can send system audio; the plan's Mac-output mute/restore (SC4) is not
implemented, so the Mac keeps playing audio locally while a viewer listens.
Privacy, not integrity.

## Review log

| Date | Reviewer | Finding |
|---|---|---|
| 2026-11-02 | engineering (agent) | SEC1/SEC2/SEC5/SEC8 verified; SEC3/SEC4/SEC6 in flight; R1 documented as the main pre-auth gap; R2 blocks publication |
