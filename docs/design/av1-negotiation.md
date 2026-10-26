# AV1 negotiation and encode structure

## Negotiation

The hello keeps its one-byte desired codec (`1` H.264, `2` HEVC, `3` AV1) and
gains an optional final byte, a mask of the codecs the client can
hardware-decode (bit 0 H.264, bit 1 HEVC, bit 2 AV1). Hosts intersect it with
the encoders they can hardware-encode and pick the best common codec in the
order AV1, HEVC, H.264. See `crates/orchard-transport/src/codec.rs`, which holds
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
| iOS | VideoToolbox | `av1C` record built from the keyframe's sequence-header OBU; sample data is the temporal unit with delimiter/padding OBUs removed. Requires A17 Pro or newer at runtime. Verified on iPad Air 11-inch (M3), iPadOS 27.0.1, at 720p60. |
| macOS desktop presenter | VideoToolbox + `AVSampleBufferDisplayLayer` | Same `av1C` construction as iOS, gated at runtime by `VTIsHardwareDecodeSupported('av01')` (M3 or newer). Compile-checked on macOS 27.0.1/Xcode 27.1; not yet run against an AV1 host. |

AV1 stays manual-only on every client. The shared policy still decides only
H.264/HEVC; the reported ~3.5x bitrate gap against HEVC must be closed before
Auto can select AV1. Windows native AV1 was verified against the local NVENC
host; the Android emulator path was verified end to end; iOS AV1 was verified
on an iPad Air M3. The macOS desktop presenter path compiles but has not yet
been run against an AV1 host.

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
Extension, WebView2). OrchardPane includes no AV1 codec library."
