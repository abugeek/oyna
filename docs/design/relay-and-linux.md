# Relay/rendezvous and Linux support (design only)

Status: proposal, nothing built. Goal: connect to a host outside the LAN without
port forwarding, and run hosts/viewers on Linux.

## 1. Outside the LAN

### Constraints from the current stack
- OYN2 is UDP video with a TLS 1.3 control channel, pinned by a pairing key.
  The pinned certificate already authenticates the host, so a relay does not
  need to be trusted with content.
- Discovery is mDNS; the pairing code is entered by hand.

### Proposed shape: rendezvous + hole punching, relay as fallback
1. **Rendezvous server** (small, stateless-ish, TLS): hosts register
   `host_id` (hash of the pairing public key) over a long-lived connection and
   report their observed public UDP endpoint (STUN-style). Viewers look up a
   `host_id` and receive the host's candidate endpoints; the server tells the
   host about the viewer at the same time.
2. **UDP hole punching**: both sides send OYN2 probe packets to each other's
   candidates simultaneously. Works for most home NATs; fails for symmetric
   NAT and some CGNAT.
3. **Relay fallback (TURN-like)**: if punching fails within ~3 s, both sides
   connect outbound to a relay that forwards opaque UDP/TLS bytes keyed by a
   session token. Content stays end-to-end protected by the existing pinned
   TLS and (to add) OYN2 packet encryption keyed from the TLS exporter, so the
   relay sees only ciphertext. Relay bandwidth is the real cost: cap bitrate
   (ABR already exists) and require sign-in.
4. **Identity**: host_id is derived from the pairing key already stored by
   hosts (Windows, macOS Swift, Android Keystore). The pairing code remains the
   first-time trust step; afterwards the viewer pins the key and ignores the
   code. The rendezvous never learns the code.

### Work items
- Wire: add a `candidates` exchange and a `relay_token` field to the OYN2
  handshake; keep OYN1/LAN paths unchanged (feature-gated by capability bit).
- OYN2 packet encryption (audited 2026-10-26, `crates/oyna-transport/src/crypto.rs`):
  paired sessions already seal every UDP datagram with AES-256-GCM. The header and
  counter are authenticated but not encrypted, so a relay would see packet types,
  sizes, timing and PTS, never the picture or audio. Findings:
  - **Fixed:** the key comes from the long-lived pairing token and the nonce is a
    viewer-chosen 32-bit session id plus a counter that restarted at zero. The
    desktop client's session id has about 30 bits of entropy, so two sessions under
    one token could eventually reuse nonces (fatal for GCM). Senders and the uplink
    sealer now start the counter at a random 63-bit value; the counter is already on
    the wire and the replay window accepts any first value, so no protocol change.
  - **Open:** no forward secrecy. Anyone who learns the pairing token can decrypt
    recorded traffic. A per-session key (a random salt returned in the handshake ACK,
    or the TLS exporter on stacks that expose it) should replace the token-only key
    before a relay carries traffic. That needs a handshake change in every host and
    client, so it is design work, not a patch.
  - **Open:** the same token is shared by all viewers of a host, so a relay cannot
    tell viewers apart cryptographically. Per-viewer tokens would fix this.
- Crate `oyna-rendezvous` (server) and client module in `oyna-transport`.
- Abuse limits: per-account rate limits, relay bandwidth quotas, host consent
  still enforced host-side (`--require-consent`).
- Hosting: one small VM is enough for rendezvous; relay scales with traffic.

### Open questions for the owner
- Run a public service, or ship a self-hostable server only?
- Account model (none/anonymous tokens vs sign-in) — affects abuse handling.

## 2. Linux

### Host
- Capture: Wayland via PipeWire + xdg-desktop-portal ScreenCast (the user
  grants each session; no unattended capture except where compositors allow
  restore tokens); X11 via XSHM/XComposite as a fallback.
- Encode: VAAPI (Intel/AMD) and NVENC through ffmpeg or direct libs; software
  x264 fallback with a low-latency preset.
- Input: `uinput` (needs a udev rule) or the portal RemoteDesktop interface on
  Wayland (consent prompt, preferred).
- Audio: PipeWire monitor source -> Opus (reuse the encoder path).
- Structure: a new crate `linux-host` next to `windows-host`, reusing the
  multi-viewer hub, consent and view-only logic. Pull that shared logic out of
  `windows-host` into a platform-neutral crate first.

### Viewer
- The Tauri app already builds on Linux (webkit2gtk). Risk: WebKitGTK's
  WebCodecs support is incomplete, so H.264 tiles may need a native decode
  path (GStreamer/VAAPI) like `native-video` on macOS and Windows.
- Packaging: AppImage and .deb through `tauri build`; the host ships as a
  sidecar as on Windows/macOS.

### Suggested order
1. Extract shared host logic. 2. Linux viewer smoke test (WebCodecs probe).
3. X11 host with software x264 (simplest end to end). 4. Wayland portal
   capture + VAAPI. 5. Relay work above is independent and can run in parallel.
