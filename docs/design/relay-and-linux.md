# Relay/rendezvous and Linux support (design only)

Status: proposal, nothing built. Goal: connect to a host outside the LAN without
port forwarding, and run hosts/viewers on Linux.

## 1. Outside the LAN

### Core rule: no traffic through Oyna servers

Oyna is free (donations / sponsors) and does not run a hosted media relay or require accounts. All traffic stays end-to-end encrypted with device keys and per-session keys derived from the mutually authenticated TLS 1.3 exporter (`export_keying_material`), so any relay or forwarder sees only ciphertext.

### Constraints from the current stack
- Sessions use mutually authenticated TLS 1.3 over the control channel (`OYN1`) and AES-256-GCM UDP media (`OYN2`), with per-session keys from the TLS exporter on core-backed paths.
- Local discovery is mDNS with daily-rotating resolvable IDs (`rid` in `crates/core/src/advertising.rs`).

### Connection fallback order

When connecting outside the local network, devices try paths in this order:

1. **Same LAN:** Free, direct connection over local addresses.
2. **Direct over the internet:** IPv6 when both sides have it, router port mapping (`UPnP-IGD` / `NAT-PMP` / `PCP`), then UDP hole punching. Works for most home networks; often fails when both sides are behind symmetric or carrier-grade NAT.
3. **The person's own VPN:** If Tailscale, ZeroTier, Headscale, or plain WireGuard is running, Oyna stores and tries the device's VPN addresses (for example, Tailscale `100.x` addresses). Costs Oyna nothing and leverages the user's own VPN relays in hard NAT cases.
4. **One of My Devices as relay:** An always-on reachable own PC (port-mapped or on the VPN) forwards end-to-end encrypted bytes for the person's other devices.
5. **Self-hosted relay:** One Docker container on the person's own server forwarding opaque ciphertext.

### Finding each other: tiny self-hostable address-only rendezvous

Before trying steps 2–5, devices register their current candidate addresses (LAN, public, IPv6, VPN) and look up a peer's candidates via a tiny rendezvous service:

- **Address-only, no traffic:** The rendezvous carries only candidate addresses—never video, audio, input, clipboard, or files—so one small server or serverless function is enough. Oyna runs a free public instance; the same binary is self-hostable and its URL is a client setting.
- **Rotating per-pair lookup keys:** Lookup keys are **not** device IDs. Each pair of `Saved` or `My Devices` peers derives a rotating lookup key from a secret shared at pairing time (mirroring the daily `rid` pattern in `crates/core/src/advertising.rs`), so the rendezvous server cannot correlate who talks to whom over time.
- **Signed, short-lived, accountless:** Entries are signed by the device's Ed25519 identity key, expire after a few minutes, and are rate-limited per source IP with no user accounts.
- **Graceful offline fallback:** If the rendezvous is unreachable, devices still try their last known addresses and stored VPN addresses.

### Work items and `iroh` spike
- **Spike `iroh`:** Evaluate the Rust library `iroh`, which already implements UDP hole punching, relay fallback, self-hostable relays, and DHT discovery.
- Wire: add a `candidates` exchange and relay forwarding path for `OYN1`/`OYN2` while keeping LAN paths unchanged.
- OYN2 packet encryption (`crates/oyna-transport/src/crypto.rs`): paired sessions seal every UDP datagram with AES-256-GCM; senders and the uplink sealer start the counter at a random 63-bit value to avoid nonce reuse. Before traffic crosses untrusted relays, ensure all platforms (including macOS/mobile) use per-session TLS exporter keys rather than long-lived tokens, and keep per-viewer identity separation over mutually authenticated TLS 1.3.
- Rate limits and host consent (`ask_each_time` for `Saved` devices, Allow prompt for `Just This Once`) remain enforced host-side.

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
