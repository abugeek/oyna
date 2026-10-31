# AV1 negotiation and encode structure

## Negotiation

The hello keeps its one-byte desired codec (`1` H.264, `2` HEVC, `3` AV1) and
gains an optional final byte, a mask of the codecs the client can
hardware-decode (bit 0 H.264, bit 1 HEVC, bit 2 AV1). Hosts intersect it with
the encoders they can hardware-encode and pick the best common codec in the
order AV1, HEVC, H.264. See `crates/oyna-transport/src/codec.rs`, which holds
the pure `select`, `hello_codecs` and `fallback_after_reject` functions and
their tests, and `macos-host/PROTOCOL.md` for the wire format.

- No mask means a pre-AV1 client: the host honours the desired byte exactly.
- A pinned codec is a mask with one bit and is never swapped for another.
- Auto stays on HEVC then H.264; AV1 is only offered when the user pins it,
  until its measured bitrate cost is addressed.
- Hosts that do not know AV1 ignore the trailing byte and reject `3` with
  status `2`; the client then drops the rejected codec and retries down to
  H.264.
- Capability comes from runtime queries only: NVENC's codec GUID list on the
  Windows host, `VideoDecoder.isConfigSupported` on the desktop client. There
  is no GPU name list.

## Client decode paths

| Client | AV1 decode | Configuration |
| --- | --- | --- |
| Windows desktop | Media Foundation `MFVideoFormat_AV1` (`FCC('AV01')`) | In-band sequence-header OBU in each keyframe; the Microsoft AV1 Video Extension supplies the decoder MFT. No `MF_MT_USER_DATA`/CSD is required. |
| Android | `c2.android.av1-dav1d.decoder` or a vendor decoder | In-band sequence-header OBU in each keyframe; no generated `AV1CodecConfigurationRecord`. |
| iOS | VideoToolbox | `av1C` record built from the keyframe's sequence-header OBU; sample data is the temporal unit with delimiter/padding OBUs removed. Requires A17 Pro or newer at runtime. Verified on iPad Air 11-inch (M3) and iPhone 15 Pro Max (A17 Pro), OS 27.0.1. |
| macOS desktop presenter | VideoToolbox + `AVSampleBufferDisplayLayer` | Same `av1C` construction as iOS, gated at runtime by `VTIsHardwareDecodeSupported('av01')` (M3 or newer). Verified on a Mac mini M4, macOS 27.0.1. |

AV1 stays manual-only on every client. The shared policy still decides only
H.264/HEVC; the reported ~3.5x bitrate gap against HEVC must be closed before
Auto can select AV1.

## Verification matrix

| Client | AV1 decoder | Transport | Result |
| --- | --- | --- | --- |
| Windows desktop presenter | Media Foundation AV1 extension on RTX 40 | TCP | 2560x1440@60, decoded/presented counters advanced, frame dump matched the desktop |
| Mac mini M4 | VideoToolbox | TCP via loopback proxy | 2560x1440@60, 366+ frames, 0 failures at both 80 Mbps and 20 Mbps ceilings; probe decoded a 1280x720 desktop frame |
| iPad Air 11-inch (M3) | VideoToolbox | TCP, then UDP/OYN2 | 1280x720@60 TCP: 240 decoded, 0 dropped; 2560x1440@60 UDP: 450 decoded, 0 dropped, 0 reconnects |
| iPhone 15 Pro Max (A17 Pro) | VideoToolbox | TCP | 1280x720@60: 12,780 decoded, 0 dropped, decode p50 2.6 ms / p95 3.5 ms. 2560x1440@60 at a 20 Mbps ceiling: 4,108 decoded over ~68 s, 0 dropped, 0 skipped, 0 reconnects, video 19.5 / total 19.5 Mbps, RTT 26.5 ms, decode p50 4.1 ms / p95 4.8 ms; screenshot matched the Windows desktop. |
| Pixel_10a emulator | `c2.android.av1-dav1d.decoder` (software) | TCP | 1280x720@30 verified; 1080p60 software decode stalls, so this is not a hardware result |

The Mac mini test used a loopback TCP proxy because a locked SSH GUI session
could not grant Local Network permission to the development bundle. The native
presenter was still the real VideoToolbox path; the opt-in probe decoded the
same samples a second time and wrote `/tmp/oyna-native-probe.bmp`.

An early 1280x720@60 UDP session lost one sender-side frame and AV1 concealed
the broken reference chain, leaving corrupt deltas without a decoder error.
The host now watches `SenderStats::dropped_frames` and forces an IDR on the
next frame after a drop (`crates/windows-host/src/host.rs`). A subsequent
2560x1440@60 UDP run had zero drops and was clean. A deliberate single-drop
recovery test is still needed before recommending AV1 over lossy UDP; use TCP
when AV1 must be reliable.

## Encode structure (no multi-encode needed today)

The brief assumed capture is shared across sessions and each distinct codec
gets one encode. The code does not work that way. `host.rs` admits a single
session: `handle_connection` takes the `busy` flag, and a second client gets a
busy ack from `reject_busy`. Each session starts its own capture
(`WindowsCapture::start`) and its own NVENC session (`initialize_encoder`) with
the session's one codec.

With one session there is exactly one encode, so the bound is one and no
structural change was made. Serving several clients would need a shared capture
that fans out to one NVENC session per distinct codec in use, with a cap
(the consumer NVENC session limit is the natural ceiling) and a rule that a
second client asking for a codec above the cap gets the codec already running if
it is in its mask, otherwise a busy ack. That is out of scope here and not
implemented.

## NVENC

The `nvenc` 0.1.0 crate already exposes `NV_ENC_CODEC_AV1_GUID`,
`NV_ENC_AV1_PROFILE_MAIN_GUID` and `Session::get_encode_codecs`, so no crate
extension or FFI was needed. Its AV1 config struct has private fields, so the
host keeps the preset's defaults and, as with HEVC parameter sets, caches the
sequence header OBU and reinserts it into keyframes that lack one
(`crates/windows-host/src/av1.rs`).

## Suggested NOTICE text

`NOTICE` exists only on `h264-default-and-notice`, so it is not edited here.
When that branch merges, add: "AV1 is encoded and decoded by the same platform
and GPU components (NVENC, MediaCodec, VideoToolbox, Windows AV1 Video
Extension, WebView2). Oyna includes no AV1 codec library."
