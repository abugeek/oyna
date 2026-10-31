# 13 — Security hardening

Owner decisions (2026-10-31): remove every unauthenticated connection;
privilege-separate the root login-window helper; warn on risky file types from
visitors; sign Windows builds and updates during Phase 1; external security
audit before the first public release.
Dependencies: 09 (Rust hosts), 03 (viewer), 02 (helper), 06 (files),
10–12 (new packet types). Applies to every plan.

## Threat model (Phase 1)

| Attacker | Can | Must not be able to |
|---|---|---|
| Someone on the same LAN / Wi-Fi | See, drop, replay, inject and spoof packets; run mDNS impostors | Watch a session, inject input, learn keys, pair without the person, get a device to connect to them silently |
| A one-off visitor the person allowed | Send input after the 10 s delay, send files after a prompt | Escalate to a trusted device, read files, act after the hour cap, make the host open a file |
| A trusted but compromised peer device | Everything its permissions allow | Gain more permissions, re-add a revoked device, crash or take over the host process |
| Malformed media from any peer | Arbitrary bytes in video, tiles, cursor shapes, hints | Memory corruption in Rust parsers, GPU drivers or shaders; a GPU hang (TDR) that takes the viewer down |
| A local unprivileged process on the host | Call our XPC services, read user files | Use the privileged daemon to do anything beyond its two narrow calls |
| The update channel | Serve a tampered binary | Get it installed |

## Rules (binding)

1. **No plaintext, anywhere.** Every session is mutually authenticated device
   TLS, a one-off TLS session, or pinned long-code TLS (`OPA1`/`OPA2`, kept for
   the 12-month upgrade window). Viewers never fall back to plain OPV1; hosts
   never listen plain. Unsealed OPV2 datagrams are dropped.
2. **Every OPV2 type is sealed and replay-checked**, including the new ones
   (11–16). Input over UDP (plan 10) is accepted only on sealed sessions, from
   the session's peer address, inside the existing replay window
   (`crates/orchard-transport/src/crypto.rs`), and only when the device has the
   `control` permission (or a one-off session past its 10 s delay).
3. **Permissions are checked where the data is applied**, in `crates/host`:
   input → `control`; clipboard → `clipboard`; files → `files` (or one-off with
   a prompt); viewport/display changes → `control`; view-only sessions accept
   none of these.
4. **Validate before the GPU or driver sees anything.** Bitstream headers
   (`crates/bitstream`), cursor shapes (size ≤ 256×256, hotspot inside),
   tiles (bounds inside the frame, palette ≤ 16, run lengths sum to the tile),
   motion hints (regions inside the frame) and DXVA parameters are checked on
   the CPU in Rust before upload or submission; shaders also bounds-check
   their reads.
5. **Fuzz every parser** that sees network data: OPV1 packets, OPV2 packets
   and slices, files, viewport, input, cursor, motion hints, tiles,
   capabilities JSON, bitstream headers (`fuzz/fuzz_targets/*`). Fuzzing runs
   in the nightly rig job (plan 08), not on every push.
6. **Root does the least.** The login-window helper (plan 02) is split:
   - `orchardpane-lw-media` (root, LoginWindow session): capture, encode,
     input injection only. No sockets, no parsing of peer data beyond the
     fixed-size input and control structs it receives.
   - `orchardpane-lw-net` (unprivileged `_orchardpane` user, sandboxed with a
     custom sandbox profile): listening socket, TLS, trust store, protocol,
     permission checks; it sends validated fixed-layout input events and
     control commands to the media process, and receives encoded frames in a
     shared-memory ring (no copy beyond the packetizer's single write).
   - Channel: a socketpair created by launchd's parent before dropping
     privileges, carrying fixed-size messages; the media process re-validates
     ranges.
   The privileged daemon has exactly four XPC calls (install/remove the
   login-window agent, AWDL quiet on/off, enable wake for network access),
   each taking fixed, validated arguments, and checks the caller's code
   signature against the app's designated requirement. Adding a call needs a
   security review.
7. **Files from visitors:** the prompt lists every name and size and marks
   risky types in the warning colour with "This file can run code" (executables
   and app bundles, scripts, installers and disk images, archives, Office files
   with macros, shortcuts/URL files). Everything is quarantined, never opened.
8. **Logs carry no secrets**: no keys, codes, tokens, file contents or full
   paths of received files; device ids only as short hashes.
9. **Signed builds and updates.** Mac: Developer ID + notarization (existing
   `docs/packaging.md`). Windows: a code-signing certificate obtained during
   Phase 1 (an EV certificate also covers the Phase 2 IddCx driver); the app,
   the host sidecar and every Velopack update package are signed, and the
   updater refuses unsigned or wrongly signed packages.
10. **Supply chain:** `cargo-deny` (advisories, licences, bans; `deny.toml`
    exists) runs in the nightly job; new dependencies (objc2 crates, Velopack,
    vendor SDK headers, uniffi-bindgen-cs) are reviewed for licence and
    maintenance before adding; vendor runtimes (AMF, oneVPL) are loaded by
    full path from the driver's install location, never from the working directory.
11. **External audit before the first public release**, scoped to: pairing and
    trust (Phase 0 code), session TLS and OPV2 crypto, the new packet types,
    file transfer, the privilege-separated helper and the privileged daemon.

## Current state (verified)

Plaintext paths that rule 1 removes:
- Tauri viewer: `connect_plain` fallback when no device session works
  (`src-tauri/src/stream_client.rs` ~lines 1012–1027).
- Android viewer: "no trusted-device session; trying the plain protocol"
  (`android-client/.../StreamClient.kt:784`).
- iOS viewer: plain transport path (`docs/ios-client/Sources/Connection/HostTransport.swift`),
  "legacy UDP remains explicitly unauthenticated" (`StreamEngine.swift:87`).
- Windows host: plain service when started without `pairing_key_file` or a
  device runtime (`crates/windows-host/src/host.rs`).
- Swift Mac host: the default legacy listener when neither `--device-dir` nor
  `--pairing-key-file` is given (`macos-host/README.md`, `main.swift`).

Already good: OPV2 sealing with AES-256-GCM, per-session keys from the TLS
exporter and a replay window (`crypto.rs`); mutual TLS and trust from Phase 0;
`deny.toml`; fuzz targets for `crypto`, `packet`, `receiver`.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| SEC1 | Remove plaintext in the viewers: Tauri `connect_plain` fallback (security fix, allowed under "bug fixes only"), Android, iOS; clear message "This host is running an old, insecure version. Update it." | Unit: connect refuses plain; error mapping | Old plain host → each viewer shows the message, never streams |
| SEC2 | Remove plaintext in the hosts: Windows host requires a device runtime or long-code identity (creates one by default); Swift host's legacy listener removed (security fix in the frozen host); Rust hosts never had it | Unit: host refuses plain hello | Each host with default flags only accepts TLS |
| SEC3 | Permission checks centralised in `crates/host` for every applied message (rule 3), including all new types | Table-driven tests: each message × each permission set × one-off states | One-off and view-only sessions on the rig |
| SEC4 | Fuzz targets for every new parser (rule 5) + CPU validation before GPU/driver (rule 4) | `cargo fuzz` locally for each target; nightly long runs | n/a |
| SEC5 | Privilege-separated login-window helper (rule 6) and caller checks on the daemon | Unit: message validation in the media process; sandbox profile denies file/network access to the media process | Login window session works with the split; `ps` shows the net process unprivileged |
| SEC6 | Visitor file prompt with risky-type warning (rule 7) | Unit: type classifier table | Prompt screenshots reviewed |
| SEC7 | Windows code signing for app, sidecar and Velopack packages; updater rejects unsigned updates (rule 9) | Update test with an unsigned package is refused | Install and update signed builds on a clean VM |
| SEC8 | Log audit (rule 8) and dependency review (rule 10) | Grep-based check in the nightly job for known secret field names in log macros | n/a |
| SEC9 | Threat-model review at phase close; audit scope document for the external audit (rule 11) | Doc review | n/a |

## File map

New: `docs/security/threat-model.md` (expanded from the table above at S9),
`docs/security/audit-scope.md`; `fuzz/fuzz_targets/{opv1, slices, files, viewport, input, cursor, motion, tiles, capabilities, bitstream_h264, bitstream_hevc, bitstream_av1}.rs`;
`crates/host/src/permissions.rs`; `macos-host/App/Sources/LoginWindow/{MediaProcess, NetProcess}`
(Rust binaries under `crates/host-macos/src/bin/` for both halves) and
`macos-host/App/Resources/LoginWindow/orchardpane-lw-net.sb` (sandbox profile).

Modified: `src-tauri/src/stream_client.rs` (S1 only); `android-client/.../StreamClient.kt`;
`docs/ios-client/Sources/Connection/{HostTransport, StreamEngine}.swift`;
`crates/windows-host/src/host.rs`; `macos-host/Sources/OrchardPaneHost/{main, Server}.swift`
(S2, until the Swift host is deleted); plan 02 helper design (split);
`docs/packaging.md` (Windows signing).

## Compatibility and rollback

Removing plaintext breaks only peers that cannot do TLS at all (builds older
than the pinned-TLS work of October 2026); OPA1/OPA2 long-code peers and all
Phase 0 device sessions keep working, so the 12-month promise (which starts
with the first release shipping Phase 0) is unaffected. No rollback switch for
plaintext by design.

## Open questions / decisions for the user

None; all decided on 2026-10-31.
