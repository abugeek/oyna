# OPV2 per-session keys

Status: key derivation is implemented and tested in
`crates/orchard-transport/src/crypto.rs` (`derive_session_media_key`,
`MediaCipher::from_session`, ...). **Nothing uses it on the wire yet.** This note
describes the handshake change that would.

## Problem

Today the OPV2 media key is `HKDF(pairing token)` and nothing else (see
[relay-and-linux.md](relay-and-linux.md), "OPV2 packet encryption"). Consequences:

- Every session of a host uses the same key; the nonce guard is only the random
  counter start added on 2026-10-26.
- Anyone who learns the pairing token can decrypt any *recorded* session.
- All viewers of a host share one key.

## Design

Mix a fresh random value from each side into the key. The values travel inside the
pinned TLS 1.3 channel that already carries the OPV1 control traffic, so someone
who later steals the pairing token still cannot recompute old keys: they would also
need the recorded TLS session, which uses ephemeral keys.

```
key_down = HKDF-SHA256(salt = "orchardpane-opv2-v2", ikm = token,
                       info = "opv2-udp-media-aes256gcm"  || client_nonce || host_nonce)
key_up   = same with info "opv2-udp-uplink-aes256gcm"
```

`client_nonce` and `host_nonce` are 16 random bytes each.

### Wire change, backward compatible

A longer `hello` is not safe: hosts reject payload sizes they do not know. Use a
new packet type instead, which older peers ignore ("unknown packet types are
ignored"):

1. `helloAck` byte 24 (transport flags) gets **bit 1 = session keys supported**
   (bit 0 is already UDP uplink NACKs; confirm bit 1 is free in each host).
2. A client that sees the bit sends `keyx` (new type, payload `client_nonce`) right
   after the ack. The host answers `keyx` with `host_nonce`.
3. Both derive the session keys. The host does not start sending UDP media until
   it has the client's `keyx`, or until 2 s pass without one.
4. If no `keyx` arrives (an older client), the host falls back to the v1 key.
   A client that sees no bit uses the v1 key. Both downgrades happen only
   inside the authenticated TLS channel, so a network attacker cannot force them.
5. Hosts may later refuse v1 (`--require-session-keys`) once all clients updated.

### Per viewer

With nonces, each viewer already gets its own key even on the same token. Per-viewer
*tokens* (so a relay or the host can tell viewers apart and revoke one) is a separate,
larger change to pairing and is not covered here.

## Work list

| Stack | Change |
| --- | --- |
| `orchard-transport` | Done: derivation + tests. Next: `Sender`/`Receiver`/`UplinkSealer` constructors that take the nonces, FFI/JNI entry points for them. |
| Windows host (`crates/windows-host`) | Parse `keyx`, generate `host_nonce` with `ring`, delay UDP start, pass nonces to `SenderConfig`. |
| macOS host (Swift, `macos-host`) | Same, through the new C API in `COPV2`. |
| Android host (`ScreenHostService.kt`) | Same, through JNI. |
| Desktop viewer (`stream_client.rs`) | Send `keyx`, build the receiver with the nonces. |
| Android viewer, iOS viewer | Same through their FFI/JNI receiver constructors. iOS cannot be verified without a device build. |

Test plan: unit tests in the transport crate (derivation, mismatch fails), the
existing paired smoke tests per host (`scripts/multi-viewer-smoke.py`), a v1 client
against a new host and the reverse, and a captured-token check: record a session,
then confirm the token alone no longer decrypts it.

## Why not the TLS exporter

RFC 8446 exporters give a per-connection secret with no extra messages. rustls and
Android's Conscrypt expose them, but Apple's Network.framework (macOS host, iOS
viewer) does not. The nonce exchange works on every stack.
