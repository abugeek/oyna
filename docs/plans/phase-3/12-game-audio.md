# 12 — Low-latency game audio

Decision G11 (low-latency stereo, ≤ 40 ms host render → viewer output). Spike
G-S8. Dependencies: 02 (game mode switches the audio settings).

## Goal

In game mode, sound arrives fast enough that a gunshot and its muzzle flash
feel simultaneous, without crackles on Wi-Fi.

**User-visible outcome:** no noticeable delay between picture and sound in
games; desk mode audio unchanged.

**Non-goals:** surround (G11), microphone passthrough.

## Current state (verified)

- Windows host: WASAPI loopback, 48 kHz stereo, Opus 96 kbps in **20 ms**
  frames (`crates/host/src/opus.rs:28`, pure-Rust `opus-rs`), OYN2 audio
  datagrams; Phase 2 tuned redundancy thresholds (0.5/2/5 %).
- Viewers: jitter targets in `JitterTarget.kt` / `PlaybackClock` (Android),
  `PlaybackClock.swift` (iOS), `AudioPlayer.cs` (WinUI).

## Design

- **Frames:** game mode switches to 10 ms Opus frames (`OPUS_APPLICATION_RESTRICTED_LOWDELAY`),
  5 ms if G-S8 shows the encoder supports it at acceptable CPU. The frame
  duration is already a field on the wire (`frame_duration_us`), so viewers
  learn it per packet; switching happens on a frame boundary.
- **Capture:** WASAPI loopback event-driven with the shared-mode minimum period
  (`IAudioClient3::InitializeSharedAudioStream` at the engine minimum, often
  3–10 ms) instead of the default 10 ms buffer.
- **Jitter target in game mode:** start at 2 frame durations + measured jitter
  p95, floor 15 ms, ceiling 40 ms; desk mode keeps its target. Late frames are
  concealed (Opus PLC) rather than waiting.
- **Output:** lowest-latency output path per viewer: AAudio
  `PERFORMANCE_MODE_LOW_LATENCY` (Android; Oboe-style), `AVAudioSession`
  `setPreferredIOBufferDuration(0.005)` (iOS), `AVAudioEngine` with small IO
  buffer (Mac), WASAPI shared low-latency (WinUI). Bluetooth headphones add
  their own 100–200 ms: detected and shown as a hint ("Bluetooth audio adds
  delay"), never "fixed" by delaying video.
- **A/V sync in game mode** favours video: audio is never allowed to delay
  video presentation; audio plays as soon as its jitter target allows.
- **Redundancy:** at 10 ms frames the Phase 2 redundancy (previous frame
  attached) costs 2× packets; keep thresholds, measure the bitrate.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | G-S8 result; frame-size switch on the host, `IAudioClient3` capture | encoder unit tests at 10/5 ms; frame-boundary switch test | — |
| M2 | Viewer jitter target per mode (all four) | unit tests with recorded arrival traces | — |
| M3 | Low-latency output per viewer; Bluetooth hint | — | host render → viewer output measured with a click track + mic on each viewer (latency runbook) ≤ 40 ms |
| M4 | Loss behaviour at 3 %/10 % (host loss injection) | — | late-frame % at least as good as Phase 2 numbers |
