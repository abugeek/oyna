# iOS completion checklist

User requested implementation of all six recommended areas.

- Reliability: bounded queues, connection/stream watchdogs, decoder keyframe
  recovery, reconnect with backoff, resume after foregrounding.
- Input: direct touch, trackpad/drag lock, right click, two-finger scrolling,
  pinch zoom/pan, keyboard controls, full screen and landscape.
- Pairing: TLS 1.3 certificate pin, client token before OYN1, Keychain credentials,
  loopback-only host backend, no automatic plaintext downgrade.
- Connections: saved profiles, remembered quality/settings, Bonjour discovery.
- Performance: observed fps/bitrate/RTT/decode time/drop counts, adaptive bitrate,
  low-power/thermal response, existing Rust OYN2 FEC/NACK receiver, memory bounds.
- Audio/polish: stereo playback/capture, explicit clipboard actions, host display
  switching, accessibility actions, device and fault tests.

All six areas are implemented. Simulator, paired credentials, audio, clipboard,
display/gesture, recovery/fault, Rust FEC, signed iPhone, and live Mac capture
verification are recorded in [VERIFICATION.md](VERIFICATION.md). Windows live
streaming was unavailable during verification; enhanced host extensions currently
ship in the macOS host. Manual release checks and further protocol extensions
remain explicitly listed in that report.
