# orchardpane-windows-host

Windows OrchardStream game host: DXGI Desktop Duplication → NVENC H.264/HEVC
→ OPV2 UDP, with OPV1 TCP fallback and TCP input/control.

## Build

```powershell
cargo build -p orchardpane-windows-host --release --bin orchardpane-win-host
```

The binary is `target\release\orchardpane-win-host.exe`. An NVIDIA GPU with the
NVENC driver component is required. The host loads `nvEncodeAPI64.dll` at
runtime; the CUDA SDK is not required to build.

## Run

```powershell
.\target\release\orchardpane-win-host.exe --port 5901 --fps 120 --bitrate 80000
```

Arguments:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--port` | `5901` | OPV1 TCP listener |
| `--fps` | `120` | capture/encode ceiling |
| `--bitrate` | `80000` | NVENC ceiling in kbps |
| `--monitor` | `1` | one-based DXGI monitor index |
| `--bind` | `0.0.0.0` | listener address |

In the OrchardPane viewer, set the host to the Windows machine's IP (or
`127.0.0.1` for a local loopback test), port 5901, **Transport: UDP OPV2**, and
**Latency: Low**.

## What it does

- DXGI Desktop Duplication at the monitor refresh. The capture texture is
  BGRA8 and is consumed by NVENC through a persistent registered D3D11 texture.
- H.264 and HEVC are supported. HEVC is preferred because the Windows
  WebView2 H.264 hardware decoder added roughly 100 ms of output latency in
  testing; HEVC showed 19-21 ms client lag at 1440p120.
- OPV2 UDP media with per-frame Reed-Solomon FEC, NACK retransmission,
  microburst pacing, and a bounded sender queue.
- TCP carries input, keyframe requests, NACKs, receiver reports, ping/pong, and
  timing samples. Pointer-locked game input uses mouse action 4: signed pixel
  deltas with the full button state and wheel data; the viewer enables it with
  **Relative mouse (games)**.
- The host advertises `_orchardpane._tcp` with its name, codecs, and fps. If the
  AP filters multicast, the viewer's scan also probes TCP port 5901 across the
  local /24, so a Windows host can still be found without typing an IP.
- The viewer requests a keyframe after decoder configuration; the host supports
  forced IDR through control command 1.
- The Tauri viewer excludes its own window from capture on Windows so a local
  loopback stream does not mirror the viewer into itself.

## Current limitations

- The host encodes the full selected monitor; it does not scale to the viewer's
  requested size or switch the Windows display mode yet.
- NVENC rate-control reconfiguration is not wired into receiver-report ABR; the
  encoder bitrate is fixed for the session. OPV2 pacing and FEC remain live.
- The host is trusted-LAN only and has no authentication.
- Relative mouse is intentionally disabled for loopback clients; injected
  movement would be read back by a local viewer as new input. Use a second
  device to test game input.
- HDR capture is not implemented; DXGI is asked for BGRA8 (SDR).
- No audio.
