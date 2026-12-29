# Architecture

Status: this is the 2026-10-31 architecture direction, with the native UI migration and distribution decision updated on 2026-12-27. Some older transport and platform plans below are historical proposals, not current release claims. See [native build and distribution](macos-client.md), [signing](apple-signing.md), and the [Mac host dependency audit](mac-host-dependency-audit.md) for verified current packaging boundaries.

## Shape

```
        Native UI: SwiftUI (macOS, iOS, iPadOS) · Jetpack Compose (Android)
                   · WinUI 3 (Windows) · later GTK4 (Linux)
                              │  UniFFI: control API (devices, pairing,
                              │  sessions, permissions, settings, events)
   ┌──────────────────────────┴──────────────────────────────────┐
   │ oyna core (Rust, one codebase for every platform)         │
   │  identity + trust · discovery · sessions · protocol ·         │
   │  congestion control · FEC / NACK · pacing · crypto            │
   └──────────────────────────┬──────────────────────────────────┘
                              │  thin C ABI, zero-copy: encoded frames,
                              │  audio packets, input events
   Native media: capture → hardware encode   |   hardware decode → GPU render
```

### Rules

- **Only Rust speaks the protocol.** Swift, Kotlin and C# never parse a packet.
  Today the macOS host (Swift), the Android client (Kotlin) and Rust each carry
  their own protocol code; that is where drift comes from, and it goes away.
- **UniFFI is for the UI only.** It copies and adds overhead, which is fine for
  "list my devices" and wrong for 120 frames a second. Video and audio cross a
  separate thin C interface that hands buffers over without copying.
- **Media stays native.** Capture, encode, decode and render use each platform's
  own APIs with no extra layers:
  - Windows: DXGI Desktop Duplication / Windows Graphics Capture; NVENC, AMF
    and oneVPL (QSV) called directly, Media Foundation only as a fallback;
    D3D11 video decode (D3D11VA) called directly and presented straight to a
    swap chain, Media Foundation decode only as a fallback.
  - macOS: ScreenCaptureKit, VideoToolbox, Metal.
  - iOS/iPadOS: VideoToolbox and Metal for viewing; ReplayKit broadcast
    extension for view-only sharing.
  - Android: MediaProjection for capture consent and the capture surface,
    AccessibilityService for control, and playback-audio capture stay in
    Kotlin because Android only offers them in Java. Encode, decode, audio
    playback (AAudio) and the protocol move to Rust through the NDK
    (`AMediaCodec` on the capture surface and on a `SurfaceView` window), so
    encoded frames never enter the Java heap and the Kotlin protocol code goes
    away (decided 2026-10-31; after Phase 1).
- **The streaming path has a budget.** Dedicated real-time threads, no
  allocation per frame, buffer pools reused.
- **Frames stay on the GPU.** Capture → hardware encoder and hardware decoder →
  screen with no CPU pixels and no GPU copies, hardware codecs called at the
  lowest public level, the bitstream written once per side, each frame shown
  the moment it is decoded. The binding rules, the per-platform and per-GPU
  matrix, the exception register and the counters are in
  [design/gpu-media-path.md](design/gpu-media-path.md).
- The old Tauri/React UI was removed in `7105e741`. The current application shells are native SwiftUI/AppKit, WinUI 3 and Kotlin/Compose. Keep one Oyna product and a shared portable core; do not reintroduce a universal desktop UI framework. The full native Mac direct edition and any limited Mac Store build are distribution variants in the same repository, not separate product architectures.

Bindings: UniFFI generates Swift and Kotlin; C# comes from the community
`uniffi-bindgen-cs`. Platform key storage (Keychain/Secure Enclave, Android
Keystore/StrongBox, Windows TPM via CNG/DPAPI) is reached through a foreign
trait the native side implements, so private keys never live in Rust memory
longer than an operation needs.

## Transport

Today: TLS 1.3 over TCP for control plus a custom UDP channel (OYN2) for media,
with FEC, NACK, pacing and adaptive bitrate.

Target: one **QUIC** connection (`quinn`) per session.

- Media and audio as QUIC datagrams (unreliable), keeping our own FEC, NACK,
  pacing and a **delay-based** congestion controller. QUIC's built-in congestion
  control is switched off for media; it is tuned for downloads.
- Control, clipboard and files on reliable streams, so a large file never blocks
  a control message.
- Connection migration keeps a session alive across Wi-Fi access points and is
  the basis for handoff between viewers.
- One port and one handshake, which makes firewall rules and the future relay
  simpler.
- A **TCP fallback** for networks that block UDP (common at schools and
  offices).

QUIC does not make video smoother by itself; smoothness on bad Wi-Fi comes from
our FEC, intra-refresh, reference invalidation and congestion control. The
switch happens only after the measured rig shows QUIC is at least as good as
OYN2 today.

## Video pipeline decisions

- Intra-refresh and reference-frame invalidation instead of full keyframes on
  loss; large I-frames are what freeze 2.4 GHz links.
- Encode only on change; a still screen costs almost nothing, then gets a
  high-quality refinement pass so text is sharp.
- Correct colour-space tagging (sRGB / Display P3) from day one; HDR (10-bit
  HEVC/AV1) negotiated in game mode.
- Only operating-system hardware encoders, AV1 and Opus. We never ship
  patent-encumbered encoder code.

## Discovery and reachability

- LAN first: mDNS plus a UDP broadcast fallback for networks that block mDNS,
  plus direct addresses and invite links.
- Later: an open-source rendezvous and relay server (self-hostable, plus a free
  public one). The relay only ever sees ciphertext.

## Security model

- **Device identity:** each device has a long-term key pair in hardware-backed
  storage. A device's id is the hash of its public key.
- **Pairing:** numeric comparison over the first connection: a key exchange
  with a commitment step, then a 6-digit code and an emblem derived from the
  handshake. Both screens show them and the person taps Yes, or types the code
  when one screen is out of sight. Offers expire after 2 minutes and rejected
  attempts are limited. The code is never turned into a reusable token.
- **Device group:** paired devices store each other's public keys. A trusted
  device can introduce a new one to the rest of the group with a signed record;
  revoking from any device removes it everywhere.
- **Sessions:** mutually authenticated TLS 1.3 (inside QUIC later) bound to the
  device keys, so every session has fresh keys (forward secrecy). Media keys are
  derived per session.
- **Permissions per device:** view, control, clipboard, files.
- **Strangers:** warning screen, view-only by default, 10-second wait for
  control, one-hour limit, banking apps hidden on Android.
- **Supply chain:** `cargo-deny`, signed releases, reproducible builds.

See [design/phase-0-core-and-trust.md](design/phase-0-core-and-trust.md) for the
first concrete step.

## Compatibility

Any two versions released within 12 months must work together. Devices
announce capabilities in the handshake and features adapt to the older side.
Automated tests pair each release against the oldest supported one. A user can
update their other devices remotely from one place.

## Quality gates

Every phase is measured on a real-device rig (Windows PC, Mac mini, Honor
phone, iPhone, iPad) with a throttled network that recreates bad 2.4 GHz Wi-Fi,
and compared head to head with Parsec, RustDesk and macOS Screen Sharing. The
targets are in [roadmap.md](roadmap.md).
