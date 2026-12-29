# OynaStream Video v1

The macOS host and the Oyna client speak a compact binary protocol over
a single TCP connection. All integers are **big-endian**.

The client connects to the host's TCP port (default `5901`) and normally
sends a `hello`. The host answers with `helloAck` and then pushes `video`
packets. The same connection carries mouse and keyboard packets back to the
host.

The host also publishes `_oyna._tcp` over Bonjour. Its TXT record has
`name`, `codec` (comma-separated, best first, e.g. `av1,hevc,h264` on a Windows host
with an AV1-capable NVIDIA GPU, `hevc,h264` on a Mac), `ver=1` and `path=oynastream`. Clients may use
that to discover the address and port; the protocol itself is unchanged.

## Header (16 bytes)

| Offset | Size | Field | Notes |
| --- | --- | --- | --- |
| 0 | 4 | magic | ASCII `OYN1` |
| 4 | 1 | type | see below |
| 5 | 1 | flags | type-specific |
| 6 | 2 | reserved | 0 |
| 8 | 4 | seq | per-sender, wraps |
| 12 | 4 | payload length | bytes after the header |

Packet types:

| Value | Name | Direction |
| --- | --- | --- |
| 1 | hello | client → host |
| 2 | helloAck | host → client |
| 3 | video | host → client |
| 4 | mouse | client → host |
| 5 | key | client → host |
| 6 | control | client → host |
| 7 | ping | either |
| 8 | pong | either |
| 9 | nack | client → host |
| 10 | feedback | client → host |
| 11 | timing | host → client |
| 13 | audio | host → client |
| 51 | listen | request and acknowledgement |
| 52 | battery | personal Drop receiver → requester |
| 53 | device action | personal Drop, both directions |
| 54 | read shared item | personal Drop, both directions |
| 55 | clipboard picture | either side after capability negotiation |

A TCP frame is exactly `16 + payload length` bytes.

## Listen here (type 51)

On a separate authenticated device TLS connection to the same port, the
listener verifies the selected host key and sends type 51 as its first
packet in place of hello. The payload is one byte, `0x01` (version 1).
Only a personal pairing with both VIEW and CONTROL grants qualifies.
The host acknowledges with type 51 and the same byte. Rejection or an
unsupported version closes the connection. Never retry in plaintext.

After acknowledgement the host sends only type 13 packets with the
existing audio header and stereo Opus at 48 kHz, 960 samples per channel
per packet. The listener caps each payload at 8192 bytes. There is no
video negotiation, input path or microphone return. Close the connection
to stop. Additional client data ends the stream.

## Personal battery reading (type 52)

Use the advertised `_oyna-drop._tcp` port and the trusted Drop TLS name.
Pin the expected key. A request uses the exclusive bit `0x08` in the
`dropHello` shows field. Both devices require personal trust. The receiver
echoes the bit in its authenticated hello, sends one type 52 packet, then
closes. A missing echo means unsupported. There is no fallback to a nearby
or screen connection. No percentage goes in Bonjour.

The payload is exactly two bytes. The first is state (0 unknown, 1 no
battery, 2 discharging, 3 charging, 4 full, 5 plugged in without charging).
The second is percent from 0 to 100 or 255 for unavailable. States 0 and 1
require 255. Samples aged 120 seconds or more become unknown on the source.
Viewers measure elapsed time from local receipt.

## Personal device action (type 53)

Use a fresh personal Drop TLS connection pinned to the selected key. Both
hellos must select only bit 0x10. The receiver sends eight random challenge
bytes. The requester echoes them followed by one action byte. The reply
echoes the challenge followed by 0 (declined) or 1 (accepted). Reject any
other lengths or codes. Disconnects are ambiguous. Never retry automatically.

Actions 1 through 11 require control permission. In order they are lock,
mute, unmute, volume 25/50/75 percent, play, pause, sleep, restart and
shutdown. Action 12 requests a camera photo and requires file permission.
The receiver allows one pending prompt, verifies current authorization on
a single local claim within 45 seconds, and can decline any action. The
photo itself travels in a separately approved Drop transfer.

## Read shared item (type 54)

One request per pinned personal Drop TLS connection. Both hellos select
only 0x20. Require the Drop switch on both peers. The request is exactly
the ASCII word `index`, the word `frame` or a 32-digit hexadecimal file ID.
Each response packet contains at most 32768 bytes. An empty type 54 packet
terminates a successful response, including a zero-byte file. Do not save a
partial response. Reject any other packet type or oversized result.

The index is UTF-8 JSON up to 32768 bytes. It carries `files` (at most
32 records of `id`, validated basename `name` and byte count `size`),
`window` (boolean), `event` (empty or 32 hex digits) and `idle` (boolean).
File snapshots are at most 8 MiB each, 16 MiB aggregate, and require FILES
and CONTROL. A window frame requires VIEW and is exactly 640 × 360 × 4
bytes, BGRA in row order with letterboxing. Frames expire in three seconds.
Watch rules require VIEW and Notifications. Only the latest event identifier
and rule kind are sent. No watch sample, local window ID or path is sent.
Local grants expire after 15 minutes or earlier on stop.

## Live marks (session control)

Command 33 begins a stroke and 34 adds a point. The upper 16 bits of the
argument carry normalized x and the lower 16 carry normalized y, each
0–65535. Command 35 clears marks. Silence lets them fade. Only eligible
authenticated controllers can reach an enabled overlay on the main stream.
Never pass these commands to a pointer input sink.

## hello (type 1, payload 14, 15, 16, 21, or 22)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 2 | protocol version (`1`) |
| 2 | 1 | desired codec: `1` = H.264 Annex-B, `2` = HEVC Annex-B, `3` = AV1 (low-overhead OBU temporal units) |
| 3 | 1 | flags: bit 0 = match the display refresh rate; bit 1 = request OYN2 UDP media; bit 2 = the client supports per-session media keys (paired UDP only; see the helloAck extension); other bits reserved |
| 4 | 2 | desired width in pixels (`0` = native display) |
| 6 | 2 | desired height in pixels (`0` = native display) |
| 8 | 2 | maximum fps |
| 10 | 4 | bitrate ceiling in kbps (host clamps it to its `--bitrate` ceiling; CQ applies a 1.15x burst headroom) |
| 14 | 1 | *optional* constant-quality target, `0` or absent = host default, otherwise `50`-`95` |
| 15 | 2 | *OYN2 only* client UDP port |
| 17 | 4 | *OYN2 only* client media session id |
| 15 or 21 | 1 | *optional* codec mask, the final byte: offset 15 without OYN2 fields, 21 with them. Bit 0 = H.264, bit 1 = HEVC, bit 2 = AV1; unknown bits are ignored |

When flag bit 1 is set the two OYN2 fields are mandatory; a malformed hello is
rejected. An older host ignores the trailing fields and answers without the
transport extension, so the client falls back to TCP video on the same
connection.

The quality byte controls the CQ target (`quality / 100`). A host running
macOS 27 uses it directly; older hosts fall back to VBR and treat the bitrate
as an average target instead. The byte is backward-compatible: a 14-byte hello
from an older client uses the host's `--quality` default, and an older host
ignores the trailing byte.

When flags bit 0 is set, the host selects a display mode with the current pixel
size and the closest refresh rate at or above the requested fps, then applies
it with the persistent Core Graphics configuration API before starting capture.
If the panel cannot reach that rate, the host keeps the closest supported mode
and clamps the negotiated fps in `helloAck`; the client should display the
acknowledged rate, not just its request. The host operator can disable the
switch with `--no-match-refresh`. The mode remains in effect after disconnect.

The host preserves the display aspect ratio, clamps the request to the
display's current pixel size (and to any `--max-width`/`--max-height` cap),
rounds both dimensions down to even numbers, and reports the result in
`helloAck`. It never upscales: a 1080p desktop stays 1080p even if the client
asks for 1440p.

## helloAck (type 2, payload 25 or 41)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | status: 0 ok, 1 busy, 2 unsupported codec, 3 bad request |
| 1 | 1 | codec (echo) |
| 2 | 2 | stream width in pixels |
| 4 | 2 | stream height in pixels |
| 6 | 2 | negotiated fps |
| 8 | 4 | `CGDirectDisplayID` |
| 12 | 4 | display width in points (float32) |
| 16 | 4 | display height in points (float32) |
| 20 | 1 | transport: 0 = OYN1 TCP video, 1 = OYN2 UDP video |
| 21 | 1 | input space: 0 = video pixels, 1 = display points |
| 22 | 2 | sender UDP source port (0 when TCP video) |
| 24 | 1 | UDP uplink flags: bit 0 = host accepts sealed NACK datagrams; bit 1 = this session's media is sealed with a per-session key (only if the hello set flags bit 2) |
| 25 | 16 | *only when flags bit 1 is set* the host's random per-session key nonce |

The point size and input-space byte tell the client which coordinate space
absolute mouse packets use. macOS reports `input_space=0`, so input coordinates
are encoded video pixels even when the stream is smaller than the desktop.
Windows reports `input_space=1`, so input coordinates are desktop points. On a
2× Retina display the point size is half the pixel size. Older 21-byte ACKs are
treated as video-pixel input. Older 24-byte ACKs have no uplink flags; every
client parser ignores bytes past the ones it knows.

The codec byte is the codec the host actually started, which may differ from
the request during fallback. A host pinned with `--codec h264` answers an HEVC
request with status `2` and codec `1`; the client then reconnects with codec
`1`. An encoder failure is also reported as status `2`, while display/capture
failures use status `3`.

## Codec negotiation

The mask lists every codec the client can **hardware-decode**; a host
advertises the codecs it can **hardware-encode** (the Windows host asks NVENC at
startup; the Mac host offers H.264 and HEVC). H.264 is always available.

1. The client probes its decoders at runtime (WebCodecs
   `VideoDecoder.isConfigSupported` with `hardwareAcceleration:
   "prefer-hardware"`; MediaCodec and VideoToolbox availability checks on
   mobile). It sends the best offered codec in the desired-codec byte and the
   full set in the trailing mask. A user-pinned codec is a mask with one bit.
2. A host that understands the mask picks the best codec in
   `client mask ∩ host encoders`, in the order AV1, HEVC, H.264, and echoes it
   in `helloAck`. It never picks a codec outside the mask.
3. A hello without a mask comes from a client that predates AV1. The host
   honours the desired-codec byte exactly, so those clients behave unchanged.
4. If no common codec exists, or the host does not recognise the desired byte
   (an older host given `3`), it answers status `2` and closes. The client
   reconnects with the rejected codec removed from its set, stepping AV1, HEVC,
   H.264, and stops after H.264 is refused. Older hosts ignore the trailing
   mask byte.
5. The client builds its decoder from the codec echoed in the ack (`avc1.*`,
   `hev1.*` or `av01.*`).

The selection rule is one pure function, `oyna_transport::codec::select`,
with unit tests.

## video (type 3)

Header `flags` bit 0 is `1` for a keyframe. The payload starts with a
12-byte prefix:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | presentation timestamp in microseconds, starting at 0 |
| 8 | 1 | flags: bit 0 = keyframe |
| 9 | 3 | reserved |

The rest of the payload is one **Annex-B** access unit: NAL units separated by
`00 00 00 01`. For H.264 every keyframe is preceded by in-band SPS and PPS;
for HEVC it is preceded by VPS, SPS and PPS. A decoder can therefore start at
any keyframe without an `avcC`/`hvcC` description. The codec is the one
negotiated in `helloAck`.

For AV1 the rest of the payload is one **temporal unit** in the low-overhead
bitstream format (OBUs with size fields), starting with a temporal delimiter.
Every keyframe carries the sequence header OBU; the Windows host caches the
last one across reconnects and reinserts it when the encoder omits it. WebCodecs
needs no `av1C` description. The OYN2 UDP path is codec-agnostic: it carries
the temporal unit as an opaque, FEC-protected frame with a keyframe flag.

Timestamps are monotonically increasing. A client that drops frames must not
rewind the timestamp.

## OYN2 UDP media

When `helloAck` transport is `1`, video and parity leave the TCP connection and
travel as OYN2 datagrams to the client UDP port advertised in `hello`. The
wire format is documented in
[`crates/oyna-transport/README.md`](../crates/oyna-transport/README.md):
a 44-byte header with a per-frame FNV checksum, per-frame Reed-Solomon groups (default 10 data + 2 parity; HEVC and AV1 UDP use 4 parity),
and a 1200-byte datagram budget. The TCP connection remains the control plane
for input, keyframe requests, NACKs, and receiver reports.

The host binds an ephemeral UDP socket per session and sends to the source IP of
the TCP connection plus the advertised port. The client filters by its random
32-bit session id and reconstructs frames with FEC first, then NACK. Frames are
re-ordered by frame id before WebCodecs sees them.

## nack (type 9)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | frame id |
| 4 | 2 | FEC group id |
| 6 | 1 | index count |
| 7 | n | data-shard indices |

The host retransmits cached datagrams with the OYN2 `RETRANSMIT` flag. A NACK is
only advisory: the receiver's retry budget and the sender's cache bounds decide
whether a packet can be recovered.

### UDP uplink NACKs

A TCP NACK queued behind a stalled segment waits for TCP's retransmission
timer; on a 2.4 GHz phone whose radio leaves for Bluetooth every ~0.6 s that
head-of-line delay hit every repair. When `helloAck` byte 24 has bit 0 set and
the session is paired, the client instead sends each NACK as an OYN2 datagram
from its media UDP socket to the sender UDP source port:

- OYN2 header type `5` (nack), the client's session id, `frame_id` and
  `fec_group_id` of the request, payload = the type-9 layout above.
- Sealed exactly like media (`AUTHENTICATED` flag, 8-byte counter, AES-256-GCM,
  header + counter as AAD) but with a separate key: HKDF-SHA256 over the
  pairing token with salt `oyna-opv2-v1` and info
  `opv2-udp-uplink-aes256gcm`. The client counter starts at a random
  63-bit value per session (the receiver accepts any first counter), and the
  host's media counter does the same; neither shares the other's nonce space.
- The host drops datagrams that are plaintext, fail authentication, name
  another session, replay a counter (128-entry window), or exceed 512 NACKs per
  second. Answers come only from the bounded retransmit cache, so a NACK cannot
  make the host send anything it has not already sent.
- The client sends each sealed datagram twice, 5-10 ms apart; the host drops
  the later copy as a replay. Unpaired sessions, older hosts, and a client
  whose UDP NACKs see no retransmission for 48 requests over 3 s keep using
  type-9 TCP NACKs. Receiver reports stay on TCP.

## feedback (type 10, payload 28)

Six big-endian `u32` values followed by two `u16` values:

`received_packets`, `lost_packets`, `nack_requests`, `fec_recovered_packets`,
`rtt_ms`, `arrival_gap_p95_ms`, `decode_queue`, `playout_queue`.

The host's conservative ABR controller uses this report to lower the encoder
bitrate and raise FEC parity on sustained loss. After two sustained-stress
reports it also drops one resolution rung (100% -> 75% -> 50% of the negotiated
size, so 720p becomes 540p and then 360p). Bitrate climbs 5% after clean reports
and a 250 ms interval; resolution climbs one rung only after ten clean reports
and ten seconds. Both hosts emit a fresh IDR after an ABR change. The macOS host
restarts capture/encode at the new size while keeping its TCP control socket and
connected UDP media socket.

## mouse (type 4, payload 12)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 2 | x in framebuffer pixels, or signed dx for action 4 |
| 2 | 2 | y in framebuffer pixels, or signed dy for action 4 |
| 4 | 1 | buttons bitmask: 1 left, 2 right, 4 middle |
| 5 | 1 | action: 0 move, 1 down, 2 up, 3 scroll, 4 relative move (Windows host) |
| 6 | 2 | reserved |
| 8 | 2 | scroll x, int16 |
| 10 | 2 | scroll y, int16 |

`buttons` is the **complete held-button state** after the event. For `down`
the host derives the newly pressed button by diffing; for `up` it derives the
released button the same way. This makes duplicate or dropped packets
self-correcting.

Action 4 is the pointer-locked game path implemented by both hosts. `x` and `y`
are signed int16 deltas (encoded in the two big-endian u16 fields), `buttons` is
the complete state, and the scroll fields carry signed wheel deltas. Windows
injects a coalesced relative move; macOS scales the deltas from video pixels to
display points and applies button transitions atomically with the move.

Scroll values are in pixels. Positive `scroll y` means "wheel up" (content
moves down), i.e. the opposite sign of `WheelEvent.deltaY` in the browser.

## key (type 5, payload 6)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | `1` = key down, `0` = key up |
| 1 | 1 | reserved |
| 2 | 4 | X11 keysym |

The client sends X11 keysyms (the same values the RFB path already uses).
Modifier keys are sent as their own keysym events (`0xFFE1` Shift,
`0xFFE3` Control, `0xFFE7` Command, `0xFFE9` Option) before the key they
modify, exactly like a physical keyboard. The host tracks modifier state and
applies the matching `CGEventFlags` to every event.

Printable Latin-1 keysyms are injected with `CGEventKeyboardSetUnicodeString`
when no physical keycode mapping exists (IME, accents, emoji).

## control (type 6)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | command: 1 request keyframe, 2 set bitrate, 3 set fps |
| 1 | 4 | value (bitrate in kbps / fps); omitted for command 1 |

The client sends command 1 after a decoder reset (for example after a
resolution change or a WebCodecs `reset()`). Command 2 updates the hard bitrate
ceiling live; the host clamps it to its `--bitrate` ceiling, so a client cannot
raise it above the operator's limit. In constant-quality mode the encoder
normally spends less than that ceiling, so changing it changes the cap rather
than the target.

## ping / pong (types 7 and 8)

The client sends an 8-byte big-endian `client_send_us` monotonic timestamp.
The host answers with 24 bytes:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | `client_send_us` (echo) |
| 8 | 8 | host receive monotonic microseconds |
| 16 | 8 | host send monotonic microseconds |

The client uses the lowest-RTT sample to estimate the host/client monotonic
clock offset for the capture-age metric. The host does not initiate pings.

## timing (type 11, payload 24)

The host sends a timing sample about every 500 ms while streaming:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | frame PTS (the same relative PTS used in video/OYN2) |
| 4 | 8 | host monotonic capture time in microseconds |
| 12 | 8 | host monotonic send time in microseconds |
| 20 | 4 | host capture-to-send estimate in microseconds |

The client matches the PTS to its recent frame receipts and reports
`encode`, `transit`, and `capture_age` in the viewer. `pipe` adds the
client receipt-to-draw lag; it is capture-to-canvas, not glass-to-glass, and
excludes Windows compositor and panel scanout.

## Connection lifecycle

1. Client connects.
2. Client sends `hello` with its preferred codec, size, fps and bitrate.
3. Host sends `helloAck` with the actual codec, negotiated parameters, and the
   transport byte. On status `2` the client retries with the rejected codec removed (see
   Codec negotiation).
4. Host starts capture. With transport `0` it streams `video` packets on TCP;
   with transport `1` it streams OYN2 media on UDP and keeps TCP for control.
5. Input, control, NACK, and feedback packets flow on TCP at any time (NACKs
   move to UDP when negotiated; see "UDP uplink NACKs").
6. Either side closes the socket. The host stops capture and returns to the
   accept loop.

The host serves up to `--max-viewers` clients at once (default 4, each with its
own capture and encoder). A connection beyond that limit receives a `helloAck`
with status `1` (busy) and is closed immediately. A viewer the host user
refuses at the `--require-consent` prompt gets the same busy status.

## Discovery

| Field | Value |
| --- | --- |
| Service type | `_oyna._tcp` |
| Instance name | the Mac's localized name (for example `Owner's Mac mini`) |
| Port | the host's TCP port (default `5901`) |
| TXT `name` | instance name, for clients that do not resolve the full name |
| TXT `codec` | encoders offered, best first (`h264,hevc` on a Mac; `av1,hevc,h264` on a Windows host with AV1) |
| TXT `ver` | `1` |
| TXT `path` | `oynastream` |

The service is advertised by the Swift host via `NetService` and browsed by
the Windows app's `discover_oyna_hosts` command. It is independent of
macOS Screen Sharing's `_rfb._tcp`; both can run at the same time.

## Paired transport (optional)

`--pairing-key-file PATH` replaces the public plaintext listener with Network.framework
TLS (minimum TLS 1.3). The existing OYN1 backend binds only to an ephemeral
loopback port. A backend connection is opened only after client authentication.
The key file is Base64 of exactly 64 bytes: SHA-256 of the DER leaf certificate
(32 bytes), followed by a cryptographically random client token (32 bytes).
The client pins the exact certificate; it does not use public PKI for this private
self-signed identity. Pairing codes must be obtained through a trusted channel.

After TLS reaches ready, before OYN1:

1. Client writes ASCII `OPA1` followed by the 32-byte token (36 bytes total).
2. Host compares the token in constant time and replies `OPA1` plus byte `1`.
3. Client sends the ordinary OYN1 hello. Invalid pin/token closes the connection;
   there is no plaintext fallback. Unauthenticated bridges expire after 10 seconds.

The host limits simultaneous TLS bridges to eight, stores its identity only in
its private directory (0700, files 0600), and imports the PKCS#12 identity into
memory without installing it in the user's keychain. Paired mode needs macOS 15+.
Paired input/clipboard/control stay on TLS/TCP. Paired OYN2 media (video,
parity, heartbeats, and Opus audio) is sealed with AES-256-GCM under a key
derived from the pairing token; a paired receiver rejects plaintext datagrams,
so there is no plaintext downgrade.
Bonjour TXT `security` is `pinned-tls13` or `legacy`. TXT `features` advertises
`audio,clipboard,displays`; actual support is negotiated below. Discovery metadata
is a hint, never a substitute for certificate/token verification.

## Capability and utility extensions

Older clients/hosts can ignore unknown packet types and control commands. A new
client requests capabilities only after a successful helloAck. It must not send
feature commands unless the capability is advertised.

| Type | Direction | Payload |
| --- | --- | --- |
| 12 capabilities | host → client | UTF-8 JSON, up to 32 KB |
| 13 audio | host → client | header below + interleaved PCM, or Opus when negotiated |
| 14 clipboard | either | up to 65,536 UTF-8 bytes, no split Unicode scalar |
| 15 notice | host → client | human-readable UTF-8 status |

Capabilities version 1 contains `version:1`, `audio:Bool`, `clipboard:Bool`,
`displays:[{id:UInt32,name:String,width:Int,height:Int}]`, optional
`frameRateControl:Bool`, optional `heartbeat:Bool`, and optional
`audioCodecs:[String]` (`"pcm"`, `"opus"`; absent means PCM only). Clients bound the display
list to 32 entries.

When `heartbeat:true`, the OYN2 sender emits an authenticated (when paired)
`Ping` datagram about once per second even with no encoded frames. A client
using UDP should treat any datagram as liveness and re-run the hello with a new
UDP port after roughly three seconds of silence. Three consecutive recoveries
may fall back to OYN1/TCP; a default-network change should reset that budget. Do not
infer liveness from video frames: a static screen legitimately produces none.

Control type 6 adds commands (one command byte plus optional big-endian u32):

| Command | Value | Behavior |
| --- | --- | --- |
| 20 | absent | request capability packet |
| 21 | 0, 1, or 2 | 0 disables host audio (initially off), 1 enables PCM, 2 enables Opus (see below) |
| 22 | display ID | release input, stop old media, select display and send a new helloAck |
| 23 | absent | explicitly fetch clipboard as packet type 14 |

Display reconfiguration reuses the reliable connection and negotiated quality.
A client accepts a second helloAck only after it requested a display change.
A fresh OYN2 receiver is needed when the sender restarts its frame numbering.
Mouse framebuffer coordinates map through the selected display's desktop origin,
including monitors with negative desktop coordinates. A failed switch emits a notice;
client watchdogs recover if no new video can be produced.

Control 3 now updates ScreenCaptureKit's minimum frame interval live on the
macOS host, clamped to its configured maximum. Low-power/thermal clients may
request 30 fps and restore their configured maximum later, without changing
the host's desktop refresh mode.

Audio type 13 header (16 bytes):

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | PTS in microseconds, big-endian |
| 8 | 4 | sample rate (24,000 / 44,100 / 48,000), big-endian |
| 12 | 1 | channels (1 or 2) |
| 13 | 1 | encoding (1 = signed 16-bit little-endian PCM, 2 = Opus) |
| 14 | 2 | reserved zero |
| 16 | remaining | encoding 1: interleaved PCM, whole frames, maximum 200 ms |

For encoding 2 the reserved `u16` at offset 14 carries the samples per Opus
frame (960 = 20 ms at 48 kHz), and the body is one or more `u16` big-endian
length-prefixed Opus packets (each 1-1275 bytes), consecutive from the PTS.

### Opus audio negotiation

1. The host lists `audioCodecs` in capabilities. The macOS host lists
   `["pcm","opus"]` when AudioToolbox can create an Opus encoder and the
   operator did not pass `--no-opus`. The Windows host does the same with a
   pure-Rust Opus encoder (`opus-rs`, no C toolchain) and `--no-opus`.
2. A client that can decode Opus and sees `"opus"` sends control 21 with value
   `2`. Every other client sends `1`. Older clients therefore always get PCM, and
   older hosts never see value 2 (if one did, any non-zero value means PCM there).
3. The host answers value 2 with Opus (48 kHz stereo, 20 ms frames, 96 kbps
   target, `--audio-bitrate` to change) and value 1 with PCM. It logs
   `client audio: opus over OYN2 UDP` (or `over TCP`).
4. Route: when the session's OYN2 UDP sender is active, Opus frames leave as
   OYN2 audio datagrams on the same socket and AES-GCM key as video; otherwise
   they are type 13 packets with encoding 2 on the reliable connection.

A client must still check the encoding byte of every type 13 packet.

Clients: Android decodes with MediaCodec, iOS with AVAudioConverter
(`kAudioFormatOpus`), and the Tauri viewer with WebCodecs `AudioDecoder`. Each
asks for Opus only after probing its decoder, so a device or webview without
one keeps sending `1`. The Tauri viewer requests capabilities (command 20)
after the helloAck and upgrades from `1` to `2` when they arrive. Decoded
output trails the PTS by the encoder's 6.5 ms lookahead; clients subtract it.

### OYN2 audio datagrams

OYN2 packet type `10` carries audio. It never enters the video assembler, the
video loss counters, or the ABR arrival-gap statistics. Header fields:
`frame_id` = audio sequence number of the newest frame (consecutive per frame,
restarting at 0 for each sender), `pts_us` = its low 32 PTS bits,
`frame_size` = payload length, `fragment_count` = 1, FEC fields zero,
`frame_checksum` = FNV-1a over the payload. Payload:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | encoding, `2` = Opus |
| 1 | 1 | channels (1 or 2) |
| 2 | 1 | frame count `n` (1-4), newest first |
| 3 | 1 | reserved, zero |
| 4 | 4 | sample rate |
| 8 | 4 | frame duration in microseconds (20,000) |
| 12 | 8 | PTS of the newest frame in microseconds, video timeline |
| 20 | ... | `n` x (`u16` length, Opus packet) |

Frame `i` has sequence `frame_id - i` and PTS `pts - i * duration`. With
`--audio-redundancy N` (default 0) each datagram repeats the previous `N`
frames, which repairs isolated losses without a round trip.

Burst loss is repaired by NACK. The receiver releases frames strictly in
sequence; a gap holds later frames, and after 25 ms (reordering/redundancy
grace) the client sends an ordinary type 9 NACK with `fec_group_id = 0xFFFE`,
`frame_id` = first missing sequence, and the indices = offsets of the missing
sequences from it. Retries follow the measured repair time (40-120 ms, at most
five). The host keeps the last 64 frames (1.28 s) and resends the named frames
with the OYN2 `RETRANSMIT` flag. A frame still missing after 320 ms is declared
lost and skipped (the player fills the PTS gap with silence); gaps longer than
64 frames are skipped at once. Senders without audio ignore group `0xFFFE`.

The macOS host captures 48 kHz stereo system audio, excluding its own process.
Audio starts only after command 21. Clipboard transfers are explicit text actions;
receiving text updates the host clipboard, rather than simulating a paste shortcut.
The mock host returns deterministic clipboard text and logs writes without touching
the real desktop clipboard.
