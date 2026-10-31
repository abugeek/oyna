# Opus audio on iOS, Tauri and the Windows host (2026-10-24)

Branch `claude/opus-remaining-peers`. Audio source: a quiet test tone (Windows:
440/660 Hz loopback; Mac: `afplay -v 0.15` of a test signal). "Dropped" is the
client's late/overflow/lost count; "repaired" is frames recovered by NACK.

## Real devices

| Client | Host | Route | Frames | Played | Dropped | Repaired | Lost |
| --- | --- | --- | --- | --- | --- | --- | --- |
| iPhone 15 Pro Max (AVAudioConverter) | macOS nightly, paired | Opus, TLS 1.3 + AES-GCM UDP | 2752 | 2743 | 0 | 0 | 0 |
| iPhone 15 Pro Max | macOS nightly, paired | Opus, TLS 1.3 TCP (40 s) | 2208 | 2077 | 91 | - | - |
| iPhone 15 Pro Max | macOS nightly, paired | Opus, TLS 1.3 TCP (80 s) | 4214 | 4206 | 0 | - | - |
| iPhone 15 Pro Max | Windows host (opus-rs), unpaired | Opus, OYN2 UDP | 2357 | 2303 | 23 | 29 | 0 |
| Tauri / WebView2 (WebCodecs) | Windows host, loopback | Opus, OYN2 UDP | 2369 | 2369 | 0 | 0 | 0 |
| Tauri / WebView2 | Windows host, loopback | Opus, TCP type 13 enc 2 | 2473 | 2473 | 0 | - | - |
| Tauri / WebView2 | Windows host, 10% injected UDP loss | Opus, OYN2 UDP | 2341 | 2341 | 0 | 239 | 0 |
| Tauri / WebView2 | Windows host `--no-opus` | PCM | 2951 | 2951 | 0 | - | - |
| Honor TFY-LX1 (c2.android.opus.decoder) | Windows host | Opus, TCP (app fell back from UDP on video loss) | ~2000 | 2000 | 0 | - | 0 |

Notes:
- The 91 drops in the first iPhone TCP run did not recur in the 80 s rerun.
- iPhone vs the Windows host: video was poor (fps 0 by the end, 89 dropped
  video frames, one reconnect); audio was unaffected. Not investigated here.
- The Honor phone left UDP after 3 s by its own rule ("UDP video loss:
  completed 80% of 90 frames"), so Windows-host Opus over UDP to Android was
  not measured.
- No paired session against the Windows host was run; Opus there uses the
  same `ThreadedSender::send_audio` path as the macOS host.

## Encoder interoperability

`opus-rs` 0.1.39 packets (48 kHz stereo, 20 ms, CELT fullband, TOC 0xFC)
decoded by macOS AVAudioConverter give 960 samples per packet. Waveform SNR
on a 1 kHz/3 kHz tone + sweep: opus-rs 24.1 dB at 129 kbps, AudioToolbox's own
encoder 22.9 dB at ~123 kbps (its 96 kbps target). At 96 kbps opus-rs gives
13.0 dB, identical through two independent decoders. Encoding costs ~43 us per
frame (release build).

## Bug found

Chromium's WebCodecs `AudioDecoder` stamps outputs by sample count from the
first input and ignores later input timestamps. After a host PTS re-anchor
(capture gap), every later frame was "late": 2636 of 3000 dropped. The Tauri
viewer now takes each output's PTS from a FIFO of input PTS.
