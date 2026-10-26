# Relay/rendezvous and Linux support (design only)

Status: proposal, nothing built. Goal: connect to a host outside the LAN without
port forwarding, and run hosts/viewers on Linux.

## 1. Outside the LAN

### Constraints from the current stack
- OPV2 is UDP video with a TLS 1.3 control channel, pinned by a pairing key.
  The pinned certificate already authenticates the host, so a relay does not
  need to be trusted with content.
- Discovery is mDNS; the pairing code is entered by hand.

### Proposed shape: rendezvous + hole punching, relay as fallback
1. **Rendezvous server** (small, stateless-ish, TLS): hosts register
   `host_id` (hash of the pairing public key) over a long-lived connection and
   report their observed public UDP endpoint (STUN-style). Viewers look up a
   `host_id` and receive the host's candidate endpoints; the server tells the
   host about the viewer at the same time.
2. **UDP hole punching**: both sides send OPV2 probe packets to each other's
   candidates simultaneously. Works for most home NATs; fails for symmetric
   NAT and some CGNAT.
3. **Relay fallback (TURN-like)**: if punching fails within ~3 s, both sides
   connect outbound to a relay that forwards opaque UDP/TLS bytes keyed by a
   session token. Content stays end-to-end protected by the existing pinned
   TLS and (to add) OPV2 packet encryption keyed from the TLS exporter, so the
   relay sees only ciphertext. Relay bandwidth is the real cost: cap bitrate
   (ABR already exists) and require sign-in.
4. **Identity**: host_id is derived from the pairing key already stored by
   hosts (Windows, macOS Swift, Android Keystore). The pairing code remains the
   first-time trust step; afterwards the viewer pins the key and ignores the
   code. The rendezvous never learns the code.

### Work items
- Wire: add a `candidates` exchange and a `relay_token` field to the OPV2
  handshake; keep OPV1/LAN paths unchanged (feature-gated by capability bit).
- Verify OPV2 packet encryption exists end to end; if payloads are cleartext
  over UDP today, add AEAD (ChaCha20-Poly1305 with keys from the TLS exporter)
  before any relay is exposed. This is a prerequisite, not optional.
- Crate `orchard-rendezvous` (server) and client module in `orchard-transport`.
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
