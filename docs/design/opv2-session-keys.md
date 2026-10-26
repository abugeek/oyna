# OPV2 per-session keys

Status: **implemented for the Windows host, the Android host and the desktop viewer**
(2026-10-26). Verified end to end with a paired Windows host and tile on one PC, and with
the desktop tile against the Android host on a real phone. The macOS host and the Android
and iOS viewers still use the pairing-token key and must be ported (see the work list). The transport crate has the derivation and session-keyed
constructors (`crates/orchard-transport/src/crypto.rs`, `sender.rs`, `receiver.rs`,
`uplink.rs`).

## Problem

Today the OPV2 media key is `HKDF(pairing token)` and nothing else (see
[relay-and-linux.md](relay-and-linux.md), "OPV2 packet encryption"). Consequences:

- Every session of a host uses the same key; the nonce guard is only the random
  counter start added on 2026-10-26.
- Anyone who learns the pairing token can decrypt any *recorded* session.
- All viewers of a host share one key.

## Design

The host picks a fresh random 16-byte nonce per session and mixes it into the key.
The nonce travels in the hello ack, inside the pinned TLS 1.3 channel that already
carries the OPV1 control traffic, so someone who later steals the pairing token still
cannot recompute old keys: they would also need the recorded TLS session, which uses
ephemeral keys. One host-chosen nonce is enough for per-session keys and forward
secrecy; a client contribution would only matter against a malicious host, and the host
is the authenticated party here.

```
key_down = HKDF-SHA256(salt = "orchardpane-opv2-v2", ikm = token,
                       info = "opv2-udp-media-aes256gcm"  || host_nonce)
key_up   = same with info "opv2-udp-uplink-aes256gcm"
```

### Wire change (backward compatible, no extra round trip)

1. **hello flags byte**: bit 2 (`0x04`, `HELLO_SESSION_KEYS`) means "this client can use
   per-session keys". It sits in the reserved bits, which older hosts ignore. A client
   sets it only for a paired UDP session.
2. **helloAck**: a host that sees the bit, with a pairing token and UDP, generates the
   nonce and sets byte 24 bit 1 (`SESSION_KEYS`, next to bit 0 = uplink NACKs). It appends
   the 16 nonce bytes after byte 24, making the ack payload 41 bytes. Older clients read
   at most 24 bytes and ignore the rest.
3. Both sides derive the keys from the token and the nonce. The sealer's counter still
   starts at a random value.
4. A host never sets the bit unless the client asked, so an old client with a new host
   keeps the token-only key, and a new client with an old host sees no bit and does the
   same. A client that sees the bit but no nonce treats the ack as malformed instead of
   guessing, so a truncated ack cannot silently leave the two sides on different keys.
5. Hosts may later refuse the token-only key (`--require-session-keys`) once every client
   is updated.

### Per viewer

With nonces, each viewer already gets its own key even on the same token. Per-viewer
*tokens* (so a relay or the host can tell viewers apart and revoke one) is a separate,
larger change to pairing and is not covered here.

## Work list

| Stack | Change |
| --- | --- |
| `orchard-transport` | Done: derivation, `ThreadedSender::new_authenticated_session`, `Receiver::with_session_keys`, `UplinkSealer`/`UplinkOpener::from_session`, constants. C entry points: `opv2_sender_new_authenticated_session`, `opv2_receiver_new_authenticated_session`, `opv2_new_session_nonce`; JNI sender takes an optional nonce. Still missing: the Android viewer's receiver JNI (`android_jni.rs`) and the Swift wrappers. |
| Windows host (`crates/windows-host`) | Done: reads the hello flag, generates the nonce, builds the session-keyed sender, appends the nonce to the ack. |
| macOS host (Swift, `macos-host`) | Read the hello flag, generate the nonce, pass it to the sender through a new C API in `COPV2`, append it to the ack. |
| Android host (`ScreenHostService.kt`) | Done: reads the hello flag, generates the nonce with `SecureRandom`, passes it to `Opv2Sender` (JNI `nativeNew` takes an optional nonce), appends it to the ack. Verified on a Honor phone against the desktop tile. |
| Desktop viewer (`stream_client.rs`) | Done: sets the hello flag for paired UDP, parses the nonce, builds the session-keyed receiver. |
| Android viewer, iOS viewer | Same through their FFI/JNI receiver constructors. iOS cannot be verified without a device build. |

Tests so far: unit tests in the transport crate (derivation; a session cipher and uplink
fail to open each other's traffic or the token-only key's), the hello flag and ack layout
in the Windows host, the nonce parsing and the malformed-ack case in the desktop client,
and a paired end-to-end run on one PC (paired view-only host, tile connected as `tls+udp`,
host log "OPV2 media sealed with a per-session key", decoded 1280x720 picture). Still to
run: an old client against the new host and the reverse on real builds, and a captured-token
check (record a session, confirm the token alone no longer decrypts it).

## Why not the TLS exporter

RFC 8446 exporters give a per-connection secret with no extra messages. rustls and
Android's Conscrypt expose them, but Apple's Network.framework (macOS host, iOS
viewer) does not. The nonce exchange works on every stack.
