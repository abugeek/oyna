# Tile HEVC through WebCodecs: not viable yet (2026-10-26)

Question: can stream tiles decode HEVC with WebCodecs, as they do H.264?

Setup: the Windows host (`target/release/orchardpane-win-host.exe`, `--view-only`,
port 5951) on this PC, a tile in the Tauri app (WebView2) connecting to it over
OPV2 UDP. The WebView reports a hardware HEVC decoder
(`VideoDecoder.isConfigSupported("hvc1.1.6.L120.B0", prefer-hardware)`), and the host
negotiated HEVC at 1280x720@60 when asked.

What the tile received, recorded from the chunks handed to `VideoDecoder`:

- The first chunk after connect is a 242-byte IDR (NAL type 19) with VPS/SPS/PPS.
- Every later frame is flagged as a keyframe but is a 26-29 KB CRA slice (NAL type 21),
  or on an idle screen a 5-6 KB TRAIL_R slice (type 1) that is also flagged as a keyframe.

Result:

- Trusting the host's keyframe flag fails: WebView2 throws "An EncodedVideoChunk was
  marked as type `key` but wasn't a key frame" for every chunk that is really a P-frame.
- Deriving the key flag from the bitstream (IRAP types 16-23, then 16-20 only) still
  fails on the first IDR, and no frame was ever drawn.

The full-screen viewer avoids this on Windows by using the native decoder
(`native-video-windows`), which does not apply the same checks, so HEVC works there.

Conclusion: tiles stay H.264-only. Making HEVC work in tiles needs the Windows host to
emit a conventional HEVC GOP (real IDR at the start of each GOP, correct frame types
flagged) and probably an in-band parameter-set check; that is host-side work. The
tile code for this was reverted rather than shipped half-working.

Not tested: the macOS host's HEVC stream, and AV1.
