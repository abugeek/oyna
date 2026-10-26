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

## Follow-up after the NVENC IDR fix (same day)

The host bug behind the P-frames flagged as keyframes was fixed (see
windows-host-idr.md): the host now sends genuine IDR_W_RADL (NAL 19) keyframes of normal
size, with VPS/SPS/PPS. HEVC tiles were retried and still failed. Findings:

- The `hvcC` description built by `buildHevcDescription` was checked byte by byte against
  the ISO 14496-15 layout (version, profile/tier, compatibility and constraint flags,
  level, `lengthSizeMinusOne = 3`, three parameter-set arrays). It is valid.
- A standalone `VideoDecoder`, given one captured clean IDR plus that description (with
  parameter sets stripped or kept in-band, `hvc1` or `hev1`, hardware preferred or not),
  throws the same "marked as type `key` but wasn't a key frame".
- Annex-B (no description) is refused outright: "If you're using HEVC formatted H.265
  you must fill out the description field". Software HEVC is unsupported.

So this WebView2's HEVC keyframe check does not accept NVENC's stream even when the
stream and description are correct; the likely culprit is something in the SPS (for
example VUI or extension syntax) that Chromium's parser does not handle, but that was not
confirmed. Tiles stay H.264-only; the tile code was reverted again. Next step if HEVC in
tiles matters: dump the SPS and compare against a stream Chromium does accept (for
example the macOS host's), or keep using the native decoder for HEVC (full-screen view).
