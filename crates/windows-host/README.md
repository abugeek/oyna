# oyna-windows-host

Windows OynaStream game host: DXGI Desktop Duplication → NVENC H.264/HEVC
→ OYN2 UDP, with OYN1 TCP fallback and TCP input/control. Pairing is opt-in
pinned TLS 1.3 + `OPA1`; paired OYN2 media is additionally sealed with
AES-256-GCM. The default remains trusted-LAN Compatibility mode.

## Build

```powershell
cargo build -p oyna-windows-host --release --bin oyna-win-host
```

The binary is `target\release\oyna-win-host.exe`. An NVIDIA GPU with the
NVENC driver component is required. The host loads `nvEncodeAPI64.dll` at
runtime; the CUDA SDK is not required to build.

## Run

```powershell
.\target\release\oyna-win-host.exe --port 5901 --fps 120 --bitrate 80000
```

Arguments:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--port` | `5901` | OYN1 TCP listener |
| `--fps` | `120` | capture/encode ceiling |
| `--bitrate` | `80000` | NVENC ceiling in kbps |
| `--monitor` | `1` | one-based DXGI monitor index |
| `--bind` | `0.0.0.0` | listener address |
| `--pairing-key-file` | unset | enable pinned TLS 1.3 + `OPA1`; create the identity beside this file if absent |
| `--log-input` | off | log injected input for diagnostics |

In the Oyna viewer, set the host to the Windows machine's IP (or
`127.0.0.1` for a local loopback test), port 5901, and choose a transport.
**UDP OYN2** works in both modes: legacy datagrams are plaintext, while paired
datagrams are authenticated/encrypted. Paste the host's pairing code when the
host was started with `--pairing-key-file`.

## Pairing (opt-in)

```powershell
$key = "$env:TEMP\oyna-pairing.key"
.\target\release\oyna-win-host.exe --port 5901 --pairing-key-file $key
Get-Content $key
```

On first run the host creates `$key.identity\host.cert.der` and
`private-key.der`, writes the Base64 pairing code to `$key`, and logs the code
and certificate fingerprint. Transfer the code through a trusted channel and
paste it into the viewer's **Pairing** field, or pass it to Android as the
`pairing` / `pairingCode` intent extra.

The code decodes to 64 bytes: a SHA-256 fingerprint of the host certificate
followed by a 256-bit client token. Clients pin the certificate and send
`OPA1` plus the token before any OYN1 bytes. TLS 1.3 is the only accepted
protocol, and authentication must finish within 10 seconds.

Paired sessions carry input, audio, and clipboard inside TLS. OYN2 media is
available in paired mode too: each datagram is encrypted with AES-256-GCM using
a key derived from the pairing token with HKDF-SHA256. The 12-byte nonce is the
session id plus a sender counter, the header and counter are authenticated as
associated data, and the receiver rejects replays outside a 128-packet window.
Plaintext OYN2 is rejected by a paired client. The Windows viewer and Android
client keep the pairing code in memory only; the identity files are private to
the host and should stay out of source control.

Removing the key file while keeping `.identity` rotates the token for the same
certificate and requires re-pairing. Replacing `.identity` changes the
certificate pin and also requires re-pairing. Without `--pairing-key-file` the
host stays in legacy Compatibility mode with no authentication.

## What it does

- DXGI Desktop Duplication at the monitor refresh. The capture texture is
  BGRA8 and is consumed by NVENC through a persistent registered D3D11 texture.
- H.264 and HEVC are supported. HEVC is preferred because the Windows
  WebView2 H.264 hardware decoder added roughly 100 ms of output latency in
  testing; HEVC showed 19-21 ms client lag at 1440p120.
- OYN2 UDP media with per-frame Reed-Solomon FEC, NACK retransmission,
  microburst pacing, and a bounded sender queue.
- TCP carries input, keyframe requests, NACKs, receiver reports, ping/pong, and
  timing samples. Pointer-locked game input uses mouse action 4: signed pixel
  deltas with the full button state and wheel data; the viewer enables it with
  **Relative mouse (games)**.
- WASAPI loopback system audio: default render endpoint, 48 kHz stereo signed
  16-bit PCM in 20 ms OYN1 type-13 packets with host PTS. Clients opt in with
  control 21. Clients that send value 2 get 96 kbps Opus instead (pure-Rust
  `opus-rs` encoder, no C toolchain): OYN2 audio datagrams on the UDP sender
  when it is active, otherwise type 13 with encoding 2. `--no-opus` offers PCM
  only.
- UTF-8 clipboard: client→host type 14 and host→client on control 23, with a
  65,536-byte limit and validation.
- The host advertises `_oyna._tcp` with its name, codecs, fps, and
  `security` / `paired` / `features` / `transport` TXT records. If the AP
  filters multicast, the viewer's scan also probes TCP port 5901 across the
  local /24, so a Windows host can still be found without typing an IP.
- The viewer requests a keyframe after decoder configuration; the host supports
  forced IDR through control command 1.
- The Tauri viewer excludes its own window from capture on Windows so a local
  loopback stream does not mirror the viewer into itself.

## Current limitations

- The host encodes the full selected monitor; it does not scale to the viewer's
  requested size or switch the Windows display mode yet.
- NVENC rate-control reconfiguration is not wired into receiver-report ABR; the
  encoder bitrate is fixed for the session. OYN2 pacing and FEC remain live.
- Pairing is opt-in. Without `--pairing-key-file` the host is trusted-LAN only
  and has no authentication.
- Paired OYN2 datagrams use AES-256-GCM and a replay window; legacy OYN2 is
  plaintext. DXGI Desktop Duplication remains the default. Set
  `OYNA_WGC_CAPTURE=1` to opt into Windows Graphics Capture for compatibility
  testing: every session starts a fresh `--wgc-worker` child process, so a
  WinRT teardown fault is contained and the next client can use WGC again. The
  compatibility worker keeps its initial encoder until the next session.
- The parent and WGC worker use a shared QPC-based microsecond clock, so worker
  video timestamps stay on the same session timeline as audio. The worker
  channel is a framed loopback TCP stream between the parent and its child; it
  is not exposed to the LAN. The child's stdout is discarded because the NVENC
  wrapper prints on drop. Run `scripts/smoke-wgc-restart.ps1` to verify two
  consecutive WGC sessions on a Windows machine.
- Audio is captured as 48 kHz stereo from the default render endpoint and sent
  as PCM or, when negotiated, Opus.
  The Windows viewer schedules it on the video PTS clock; other clients still
  use simpler queues. Clipboard support is text-only.
- Relative mouse is intentionally disabled for loopback clients; injected
  movement would be read back by a local viewer as new input. Use a second
  device to test game input.
- HDR capture is not implemented; DXGI is asked for BGRA8 (SDR).
