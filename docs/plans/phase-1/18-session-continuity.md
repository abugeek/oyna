# 18 — Session continuity: fast resume, take over, Mac audio

Owner decisions (2026-10-31): fast resume after network blips; a second own
device can take over a running session; the Mac's speakers are muted while
audio streams to the viewer.
Dependencies: 03-M3 (`crates/viewer`), 09-M5 (Rust Mac host), `crates/device`
and `crates/core` (TLS), 16-MD1 (streams), 13 (security rules).

## Goal

"Never broken" (vision principle 2): a short drop keeps the last frame, dims
it softly and resumes by itself, with the picture back ≤ 300 ms after the
network returns (roadmap target). Switching from the PC to the iPad is one
tap. A Mac in another room stays quiet.

**Non-goals:** live handoff without a reconnect (later, with QUIC migration);
several simultaneous controllers.

## Current state (verified)

- No automatic reconnect anywhere in the Tauri viewer (`stream_client.rs` has
  no reconnect/backoff logic); plan 03's earlier claim "same policy as Tauri
  today" was wrong and is corrected there.
- No TLS session resumption (no session tickets in `crates/device` or
  `crates/core`): every connect is a full mutual-TLS handshake.
- A second viewer gets `busy` (Swift host `Server.swift:358–367`,
  `ACK_STATUS_BUSY = 1` in `crates/windows-host/src/protocol.rs`).
- Hello flags in use: `0x01` match refresh, `0x02` UDP, `0x04` session keys
  (`Protocol.swift` `HelloRequest`). Ack statuses 0–3 in use.
- The Mac host captures audio with `capturesAudio` and
  `excludesCurrentProcessAudio` (`Capturer.swift`); the Mac's own output is untouched.

## Design

### A. Fast resume

1. **Detect quickly.** The viewer treats 500 ms without any packet (video,
   heartbeat, pong) as a drop, and also reacts at once to OS signals: network
   change (Windows Network List Manager / `NotifyNetworkConnectivityHintChange`;
   macOS `NWPathMonitor`) and resume from sleep (`PBT_APMRESUMEAUTOMATIC`).
2. **Show it calmly.** The last frame stays; after 300 ms it dims softly; the
   word "Reconnecting…" appears only after 2 s (vision: users should rarely read
   errors).
3. **Reconnect in one round trip.** TLS 1.3 **session resumption** with
   `psk_dhe_ke` only (forward secrecy kept; no 0-RTT, so no replay), tickets
   issued by the host after each device session, single use, valid 10 minutes,
   bound to the peer's identity key. On resumption the host **re-checks the
   trust store** (a revoked or downgraded device is refused) and derives fresh
   exporter keys, so media keys are new. Implemented in `crates/core`/
   `crates/device` (rustls ticketer + client session store) and exposed through
   `core-ffi` for the Apple/Android paths later.
4. **Continue the same session.** After the first hello ack the host sends
   OYN1 type **34 `RESUME_TOKEN`** (32 random bytes). After a drop the viewer
   opens the resumed TLS connection and sends OYN1 type **35 `RESUME`** with the
   token instead of a hello. The host accepts it only from the same identity
   key, within 60 s of the drop, once; it reattaches the retained session
   (display streams, permissions, one-off timer and control delay **keep
   running**, clipboard/transfer state), sends new OYN2 session ids derived
   from the new exporter, and an LTR refresh or key frame. Otherwise the viewer
   falls back to a full connect.
5. **Host side while waiting.** For up to 60 s after a drop the host keeps the
   session state; capture pauses after 2 s without a viewer, the encoder stays
   configured. File transfers in flight are cancelled (plan 06 has no resume);
   the viewer offers "Send again".
6. **Retry schedule.** 0, 100, 250, 500 ms, then every 1 s up to 60 s, then a
   quiet "Mac mini is not reachable" card with Retry and (if known) Wake (plan 17).

### B. Take over

- Capability `takeover`. A trusted device with `control` that connects while
  another session runs gets hello ack status **4 `IN_USE`** with the current
  holder's device name (trusted requesters only; one-off visitors get plain
  `busy`, and never see who is connected).
- The viewer asks "Mac mini is in use by WIN-PC. Take over?". On yes it
  reconnects with hello flag **`0x08` TAKEOVER**; the host sends the current
  viewer a `notice` "Taken over by iPad" and closes it with a close reason;
  that viewer keeps the dimmed last frame and offers "Take back".
- Owner devices can always take over a one-off visitor's session; a visitor can
  never take over anyone.
- The same applies to the login-window helper and to multi-display sessions
  (all streams move together).

### C. Mac speakers during a session

- When the viewer turns audio on, the host records the default output device's
  mute state (CoreAudio `kAudioDevicePropertyMute`; if the device has no mute
  control, its volume scalar) and mutes it; it restores the saved state when
  audio turns off, the session ends, or (after a crash) at next launch from a
  saved state file.
- Pill toggle "Also play on the Mac" keeps the speakers on for that session.
- Spike **A1** (stage 1): confirm ScreenCaptureKit audio capture is unaffected
  by muting the output device, on macOS 14 and 27.

## Wire additions

| Channel | Number | Name | Capability |
|---|---|---|---|
| OYN1 type | 34 | `RESUME_TOKEN` (host → viewer) | `resume` |
| OYN1 type | 35 | `RESUME` (viewer → host, first message after TLS) | `resume` |
| Hello ack status | 4 | `IN_USE` (trusted requesters only) | `takeover` |
| Hello flag | `0x08` | `TAKEOVER` | `takeover` |

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| A1 | Spike: SCK audio with the output device muted | n/a | Record |
| SC1 | TLS 1.3 resumption (tickets, `psk_dhe_ke` only, single use, 10 min, identity-bound, trust re-check) in `crates/core`/`crates/device` | Unit: resumed session refused for a revoked key; tickets single-use; exporter keys differ from the first session | n/a |
| SC2 | `RESUME_TOKEN`/`RESUME`, retained session state in `crates/host`, viewer drop detection, OS network/sleep signals, retry schedule, calm UI | Unit: token single-use, wrong identity refused, timers keep running; viewer state machine | Pull the Ethernet cable / switch Wi-Fi / sleep the laptop: picture back ≤ 300 ms after the network returns (roadmap target), no prompt for one-off sessions |
| SC3 | Take over: `IN_USE`, `TAKEOVER`, notices, Take back | Unit: visitor cannot take over, owner can take over a visitor | PC → take over from iPad/Honor → take back |
| SC4 | Mac output mute + restore + crash restore + pill toggle | Unit: save/restore incl. devices without mute | Mac speakers silent during a session, restored after; Bluetooth headphones case |

## File map

New: `crates/core/src/session/resumption.rs`; `crates/host/src/{resume.rs, takeover.rs}`;
`crates/viewer/src/{resume.rs, network_watch_windows.rs}`; `crates/host-macos/src/audio_output.rs`.

Modified: `crates/device/src/{host.rs, viewer.rs}`; `crates/protocol` (types 34/35,
ack status 4, hello flag `0x08`); `crates/host/src/session.rs`;
`windows-app/.../SessionWindow.xaml.cs` (dimming, take over prompts).

## Compatibility and rollback

Old peers ignore the capabilities and never see the new types; old viewers
still get `busy`. Resumption is plain TLS 1.3 and falls back to a full
handshake whenever a ticket is missing or refused.

## Risks

- Resumption must never skip authorization → trust re-check on every resume;
  tests for revoked and downgraded devices.
- Mute restore after a crash → state file restored at next launch and at login.
