# OYN1 wire protocol

Status: canonical for the OYN1 TCP control/stream connection (WS-12a).
Scope: framing, header fields, every packet payload, bounds, and malformed-input
behaviour. OYN2 UDP media has its own specification in
[`crates/oyna-transport/README.md`](../../crates/oyna-transport/README.md)
and is out of scope here except where an OYN1 packet negotiates it.

The Rust implementation is
[`crates/oyna-transport/src/opv1.rs`](../../crates/oyna-transport/src/opv1.rs).
The checked-in corpus is
[`tests/conformance/oyn1-vectors.json`](../../tests/conformance/oyn1-vectors.json).
The macOS host's older prose description remains in
[`macos-host/PROTOCOL.md`](../../macos-host/PROTOCOL.md); it links here for the
byte-exact rules. Where the two disagree, this document wins.

## 1. Conventions

- All integers are **unsigned big-endian** unless a field explicitly says
  signed.
- `u16`, `u32`, and `u64` are exactly 2, 4, and 8 bytes. There are no varints.
- Floating-point fields are IEEE-754 binary32, big-endian bit pattern.
- "reserved" bytes/flags MUST be written as zero by a sender and MUST be
  ignored by a receiver. A non-zero reserved field is not an error.
- A receiver MUST NOT close a connection because of an unknown packet type,
  unknown flags, an unknown control command, an unknown mouse action, or a
  payload that is longer than the minimum it understands.
- A length that cannot be honoured is a framing error (section 3). A payload
  whose *contents* are invalid is a payload error: drop that packet, keep the
  connection.
- Byte offsets below are relative to the start of the payload unless the
  section says "header".

## 2. Framing

### 2.1 Header (16 bytes)

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 0 | 4 | magic | ASCII `OYN1` (`4F 50 56 31`) |
| 4 | 1 | type | packet type, section 2.2 |
| 5 | 1 | flags | type-specific; ignored unless a section defines a bit |
| 6 | 2 | reserved | send `0`, receive ignore |
| 8 | 4 | sequence | per-sender `u32`, wraps; receivers ignore it |
| 12 | 4 | payload length | bytes after this 16-byte header |

A frame is exactly `16 + payload length` bytes. There is no padding and no
checksum at this layer.

The maximum payload is **16 MiB** (`MAX_OYN1_PAYLOAD = 16 * 1024 * 1024 =
16_777_216` bytes). The declared length is a `u32` on the wire, but a length
above `MAX_OYN1_PAYLOAD` is rejected before any allocation. A stream reader
reads exactly the declared payload; if the peer closes earlier, the frame is
truncated.

`sequence` is advisory. Rust senders write `0`; the Swift framer preserves the
sender's value. Receivers MUST NOT use it for ordering, replay detection, or
de-duplication. Non-zero values and wraparound are valid.

### 2.2 Packet types

| Value | Name | Direction | Payload |
| --- | --- | --- | --- |
| 1 | `hello` | client → host | section 3.1 |
| 2 | `helloAck` | host → client | section 3.2 |
| 3 | `video` | host → client | section 3.3 |
| 4 | `mouse` | client → host | section 3.4 |
| 5 | `key` | client → host | section 3.5 |
| 6 | `control` | client → host | section 3.6 |
| 7 | `ping` | either | section 3.7 |
| 8 | `pong` | either | section 3.7 |
| 9 | `nack` | client → host | section 3.8 |
| 10 | `feedback` | client → host | section 3.9 |
| 11 | `timing` | host → client | section 3.10 |
| 12 | `capabilities` | host → client | section 3.11 |
| 13 | `audio` | host → client | section 3.12 |
| 14 | `clipboard` | either | section 3.13 |
| 15 | `notice` | host → client | section 3.14 |
| 16 | `gamepad` | client → host | section 3.15 |
| 17 | `trust` | either | one signed trust record |
| 18 | `approvalRequest` | host → device | one approval request |
| 19 | `approval` | device → host | one signed approval |
| 20 | `fileOffer` | viewer → host | section 3.16 |
| 21 | `fileReply` | host → viewer | section 3.16 |
| 22 | `fileData` | viewer → host | section 3.16 |
| 23 | `fileCredit` | host → viewer | section 3.16 |
| 24 | `fileCancel` | either | section 3.16 |
| 25 | `fileDone` | host → viewer | section 3.16 |
| 29 | `advKey` | host → trusted device | 32-byte advertising key (plan 14) |
| 31 | `streamOpen` | viewer → host | section 3.17 |
| 32 | `streamAck` | host → viewer | section 3.17 |
| 33 | `streamClose` | either | section 3.17 |
| 38 | `padAttach` | viewer → host | section 3.18 |
| 39 | `padDetach` | viewer → host | section 3.18 |
| 40 | `padAssign` | host → viewer | section 3.18 |
| 41 | `rumble` | host → viewer | section 3.18 |
| 45 | `dropHello` | either, on a Drop connection | section 3.19 |
| 46 | `dropNear` | Drop sender → receiver | section 3.19 |
| 47 | `dropMotion` | Drop sender → receiver | section 3.19 |
| 48 | `dropPreview` | Drop sender → receiver | section 3.19 |
| 49 | `dropShow` | Drop sender → receiver | section 3.19 |
| 50 | `dropShowReply` | Drop receiver → sender | section 3.19 |
| 51 | `listen` | either | audio-only request and acknowledgement |
| 52 | `battery` | peer | battery status |
| 53 | `deviceAction` | either | personal device action |
| 54 | `sharedItem` | either | read shared item |
| 55 | `clipboardPicture` | either | section 3.13 |
| other | unknown | — | section 2.3 |

Types 17–19 carry signed trust records and approvals (plan 03); 20–25 are the
file transfer of plan 06 section C. A host advertises 20–25 only by adding a
`files` object to its capabilities document (section 3.11); a viewer that does
not see that object MUST NOT send any of them. A host that receives one anyway
ignores it, like any other unknown type.

Type 29 `advKey` carries a host's 32-byte advertising key (plan 14 section A)
to a device that already trusts it, after the signed trust records. Its payload
is exactly the key; the TLS session is what seals it. A host advertises it by
adding `{"version": 1}` under `advKey` to its capabilities document, and only
for a mutually authenticated device session. A one-off, pinned-code or plain
session never receives it, and a viewer that does not see the capability must
not wait for it.

Types 31–33 open and close extra display streams on one session (plan 16). A
host advertises them by adding a `multiDisplay` object to its capabilities:
`{"version": 1, "max": 3}`. Without that object a viewer MUST NOT send them.
Stream 0 is the session itself and never appears in these packets; a stream id
outside 1..=3 is a malformed packet.

Types 38–41 are the Phase 3 pad lifecycle and rumble (section 3.18). A host
advertises them by adding a `gamepad` object to its capabilities document
(section 3.11); a viewer that does not see that object MUST NOT send 38 or 39
and MUST ignore 40 and 41.

Types 45–50 exist only on a Drop connection (TLS server names `oyna-drop` and
`oyna-drop-nearby`). There, only 20–25 and 45–50 are allowed and any other type
closes the connection. In a session they are unknown types.

### 2.3 Unknown types and forward compatibility

The framing layer exposes an unknown type as `PacketType::Unknown(u8)` and
delivers its payload unchanged. An application that does not implement the type
ignores it. A *strict type parser* (`PacketType::try_from`) returns
`unknown_type`; that error exists for callers that need an exhaustive enum, not
for the framing hot path. The macOS host currently closes the connection on an
unknown type; that behaviour is wrong and is listed as D-03.

### 2.4 Trailing bytes and concatenated packets

A stream reader reads exactly `16 + payload length` bytes and leaves every byte
after that frame for the next read. A buffer-style decoder (`decode_packet`)
returns `consumed` so the caller can advance; `decode_packet_exact` instead
rejects a buffer longer than the frame with `payload_length_mismatch`. A
receiver MUST NOT treat trailing bytes as part of the current payload, and MUST
NOT require a frame to be the last bytes in a read.

## 3. Packet payloads

### 3.1 `hello` (type 1)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 2 | protocol version, must be `1` |
| 2 | 1 | desired codec: `1` H.264 Annex-B, `2` HEVC Annex-B, `3` AV1 low-overhead OBU temporal unit |
| 3 | 1 | flags: bit 0 = match display refresh, bit 1 = request OYN2 UDP, bit 2 = supports per-session media keys; other bits reserved |
| 4 | 2 | desired width in pixels, `0` = native |
| 6 | 2 | desired height in pixels, `0` = native |
| 8 | 2 | maximum fps, `0` = host default |
| 10 | 4 | bitrate ceiling in kbps, `0` = host default |
| 14 | 1 | *optional* constant-quality target; `0` or absent = host default, otherwise `1..=100` (host clamps to its encoder range; `50..=95` is the interoperable range) |
| 15 | 2 | *only when flag bit 1 is set* client UDP port |
| 17 | 4 | *only when flag bit 1 is set* client media session id |
| 15 or 21 | 1 | *optional* codec mask: offset 15 without the OYN2 fields, 21 with them. Bit 0 H.264, bit 1 HEVC, bit 2 AV1; unknown bits ignored |

Valid lengths: `14` (oldest), `15` (quality), `16` (quality + mask), `21`
(UDP fields without mask), or `22` (UDP fields + mask). Flag bit 1 with fewer
than 21 bytes is malformed and the host rejects the hello.

Bit 2 must only be set on a paired session; a host that does not implement
per-session keys ignores it. The host answers with a non-zero UDP session id
only when it accepts the UDP request; the client falls back to TCP video
otherwise.

The codec mask is the set of codecs the client can hardware-decode. A host that
understands the mask picks the best codec in `mask ∩ host encoders` in AV1,
HEVC, H.264 order and never picks outside the mask. A hello without a mask is
legacy: the host honours the desired-codec byte exactly. A client that sends a
mask with an unknown desired byte still allows the host to select from the mask.

### 3.2 `helloAck` (type 2)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | status: `0` ok, `1` busy, `2` unsupported codec, `3` bad request |
| 1 | 1 | codec actually started |
| 2 | 2 | stream width in pixels |
| 4 | 2 | stream height in pixels |
| 6 | 2 | negotiated fps |
| 8 | 4 | display id (`CGDirectDisplayID` on macOS, monitor id elsewhere) |
| 12 | 4 | display width in points (float32) |
| 16 | 4 | display height in points (float32) |
| 20 | 1 | transport: `0` OYN1 TCP video, `1` OYN2 UDP video |
| 21 | 1 | input space: `0` video pixels, `1` desktop points |
| 22 | 2 | sender UDP source port, `0` for TCP video |
| 24 | 1 | uplink flags: bit 0 sealed NACK datagrams, bit 1 per-session media key |
| 25 | 16 | *only when bit 1 is set* per-session key nonce |

A successful ack is at least **21 bytes** (status through input space), normally
25 bytes, and 41 bytes with the nonce. Older senders emitted 21 or 24 bytes.
Receivers must reject an ack shorter than 21 bytes (the fields through input
space are required for correct input mapping) and must ignore bytes they do not
know. A client that sees transport `1` but fewer than 24 bytes treats the UDP
source port and uplink flags as `0`, which disables sealed uplink NACKs. Bit 1
without the 16-byte nonce is malformed; the client must not guess a key.

The point size plus input-space byte tell the client which coordinate space
absolute mouse packets use. macOS reports input space `0`; Windows reports `1`.

### 3.3 `video` (type 3)

Payload prefix (12 bytes) followed by one access unit:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | presentation timestamp in microseconds, starting at `0` |
| 8 | 1 | flags: bit 0 = keyframe; other bits reserved |
| 9 | 3 | reserved |
| 12 | n | encoded access unit |

The header `flags` bit 0 mirrors payload byte 8, but **payload byte 8 is
authoritative**; senders set both, receivers read the payload byte. The access
unit is Annex-B for H.264/HEVC (start-code separated; keyframes carry in-band
parameter sets) and one AV1 temporal unit in low-overhead OBU format for AV1
(keyframes carry the sequence header). Timestamps are monotonically increasing;
a client that drops frames must not rewind them.

### 3.4 `mouse` (type 4)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 2 | x in input-space pixels, or signed dx (two's complement) for action 4 |
| 2 | 2 | y in input-space pixels, or signed dy for action 4 |
| 4 | 1 | buttons: bit 0 left, bit 1 right, bit 2 middle; complete held state |
| 5 | 1 | action: `0` move, `1` down, `2` up, `3` scroll, `4` relative move |
| 6 | 2 | reserved |
| 8 | 2 | scroll x, signed `i16` |
| 10 | 2 | scroll y, signed `i16` |

Payload length is exactly 12; readers accept a longer payload and ignore the
tail. `buttons` is the complete state after the event, so a duplicate or a
dropped packet cannot leave a button stuck. Action `4` (`relative move`) is the
pointer-locked game path: x/y are signed deltas and scroll fields are signed
wheel deltas. Action `3` (`scroll`) carries wheel deltas with the same sign
convention as a positive Windows wheel: positive y is wheel up.

An unknown action is ignored (no injection, connection stays open). It is not a
framing error and must not close the connection.

### 3.5 `key` (type 5)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | `1` key down, `0` key up; any non-zero value is down |
| 1 | 1 | reserved |
| 2 | 4 | X11 keysym |

Payload length is exactly 6; longer payloads are accepted and the tail ignored.
Modifier keys are sent as their own key events (Shift `0xFFE1`, Control
`0xFFE3`, Command/Meta `0xFFE7`, Option `0xFFE9`) before the key they modify.

### 3.6 `control` (type 6)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | command |
| 1 | 4 | *optional* big-endian `u32` value; absent means `0` |

| Command | Value | Meaning |
| --- | --- | --- |
| 1 | absent | request a keyframe |
| 2 | kbps | set the bitrate ceiling (host clamps to its operator ceiling) |
| 3 | fps | set the capture fps (host clamps to its configured maximum) |
| 20 | absent | request a `capabilities` packet |
| 21 | `0`/`1`/`2` | audio off / PCM / Opus |
| 22 | display id | switch display and send a fresh `helloAck` |
| 23 | flags | read the host clipboard into a type 14 or 55 packet (section 3.13) |
| 28 | `mode \| source << 8` | set the session mode (Phase 3 plan 02) |
| 30 | `0` | send one still picture of the screen (pre-connected session only) |
| 31 | flags | automatic clipboard sync: `0` off, bit `0x01` on (section 3.13) |

Command 30 `THUMBNAIL` asks a pre-connected session (hello flag `PRECONNECT`,
not yet activated with command 27) for one still picture. The host sends one
ordinary keyframe on the video path, in the codec and size the hello
negotiated, and stays paused; nothing else streams. A host answers at most one
request per two seconds, only for a paired device that may view the screen
(never a one-off visitor), and ignores the command after activation. A host
that does not know it ignores it, so a viewer gives up after a few seconds.
Viewers ask for a small size in the hello (for example 480x270) and close the
connection once the picture is decoded.

Command 28 `SET_MODE` packs two bytes into the value: the low byte is the mode
(`0` desk, `1` game) and the next byte is the source (`0` manual, `1` controller
connected, `2` host full screen, `3` auto). Either side may send it; the host
confirms with the same command and the same source, so both ends switch on the
same frame boundary. A manual source pins the mode for the session; automatic
sources then move nothing until the pin is cleared. Entering game mode is
immediate; leaving it happens only when both automatic sources have been gone
for ten seconds.

Source `3` `auto` is the ten-second rule's own decision, and the viewer's "Auto"
button: it names no source, so it sets none, and it clears a pin on both ends.
Without it, leaving game mode automatically would have to be sent as `manual`,
which would pin the mode and stop the next pad from entering game mode again.

An unknown mode or source byte is ignored, never guessed at. A viewer must not
send it before the host advertised the `game` capability.

An unknown command is ignored (no state change, connection stays open). A
command whose value is missing is treated as value `0`; commands 1, 20, and 23
ignore the value entirely. A client must not send a feature command before the
host advertised the capability.

### 3.7 `ping` and `pong` (types 7 and 8)

`ping` payload is 8 bytes: `client_send_us`, a monotonic microsecond timestamp.
A reader that receives an empty or short ping uses `0` for the missing value and
still answers. An empty ping is therefore valid at the framing and application
layer.

`pong` payload is 24 bytes:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | echoed `client_send_us` |
| 8 | 8 | host receive monotonic microseconds |
| 16 | 8 | host send monotonic microseconds |

A client that requires 24 bytes ignores a shorter pong rather than closing the
connection. The host does not initiate TCP pings; OYN2 heartbeat datagrams are a
separate mechanism.

### 3.8 `nack` (type 9)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | frame id |
| 4 | 2 | FEC group id |
| 6 | 1 | index count `n`, `1..=255` |
| 7 | n | data-shard indices |

The payload is exactly `7 + n` bytes. `n = 0` is invalid. A receiver rejects a
payload with a different length, including trailing bytes; accepting trailing
bytes would leave the stream boundary ambiguous for the next packet. A NACK is
advisory and only names packets the sender may already have cached.

### 3.9 `feedback` (type 10, 28 bytes)

Six `u32` values followed by two `u16` values:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | received packets |
| 4 | 4 | lost packets |
| 8 | 4 | NACK requests |
| 12 | 4 | FEC-recovered packets |
| 16 | 4 | RTT in milliseconds |
| 20 | 4 | arrival-gap p95 in milliseconds |
| 24 | 2 | decode queue depth |
| 26 | 2 | playout queue depth |

The payload is 28 bytes; a receiver accepts a longer payload and ignores the
tail so a future extension can append fields. A shorter payload is ignored.

### 3.10 `timing` (type 11, 24, 40, or 80 bytes)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | frame PTS (same relative timeline as `video`) |
| 4 | 8 | host monotonic capture time in microseconds |
| 12 | 8 | host monotonic send time in microseconds |
| 20 | 4 | host capture-to-send estimate in microseconds (legacy) |
| 24 | 4 | host capture stage in microseconds |
| 28 | 4 | host encode stage in microseconds |
| 32 | 4 | host send (packetise + queue) stage in microseconds |
| 36 | 4 | reserved, must be zero |
| 40 | 12 | host capture window: p50, p95, p99 microseconds |
| 52 | 12 | host encode window: p50, p95, p99 microseconds |
| 64 | 12 | host send window: p50, p95, p99 microseconds |
| 76 | 4 | frames in the host window |

Sent about every 500 ms while streaming. A timing packet never gates video.

Version note (WS-13a): the first 24 bytes are unchanged. A sender may stop at
24, at 40 (per-frame stage tail), or at 80 (stage tail plus the last completed
one-second host window). Receivers MUST accept any length of at least 24 and
ignore bytes they do not know. The stage names and window semantics are defined
in [`latency-budget.md`](latency-budget.md); the Swift and Kotlin clients
(WS-13b) must parse the same offsets. This is a compatible extension, not a new
protocol version: `hello` still advertises version `1`.

### 3.11 `capabilities` (type 12)

UTF-8 JSON, at most **32 KiB** (32,768 bytes). Sent only in response to control
command 20, after a successful ack. Unknown JSON fields are ignored. Version 1
contains `version:1`, `audio:Bool`, `clipboard:Bool`,
`displays:[{id:UInt32,name:String,width:Int,height:Int}]`, optional
`frameRateControl:Bool`, optional `heartbeat:Bool`, and optional
`audioCodecs:[String]` (`"pcm"`, `"opus"`; absent means PCM only). Clients bound
the display list to 32 entries. A receiver that sees more than 32 KiB drops the
packet and keeps the connection.

Optional objects added by later plans are all additive: a host that knows none
of them sends exactly the version 1 document above.

| Object | Shape | Meaning |
| --- | --- | --- |
| `udpInput` | `{"version": 2}` | input over OYN2 UDP; version 2 adds the relative and gamepad kinds |
| `cursor` | `{"version": 1, "maxSide": 256}` | host cursor shapes |
| `gamepad` | `{"version": 1, "maxPads": 4, "kinds": ["xbox360"]}` | virtual pads (Phase 3 plan 03) |
| `game` | `{"version": 1}` | Desk/Game session mode (Phase 3 plan 02) |
| `clipboardSync` | `{"version": 1}` | this paired device may turn on automatic clipboard sync (control 31) |
| `clipboardPictures` | `{"version": 1}` | the clipboard carries pictures too (type 55) |
| `viewOnly` | `true` | this viewer may watch but not control; sent only then. A hint for the viewer's screen: the host refuses the input either way |

An optional `files` object enables the file transfer of section 3.16:

```json
"files": {"version": 1, "maxFileBytes": 4294967296,
          "maxTransferBytes": 17179869184, "maxFiles": 256,
          "chunk": 16384, "window": 1048576}
```

Every field is required inside the object; `version` is `1`. A host sends it
only to a viewer it will actually accept files from — a mutually authenticated
device whose trust record grants the `files` permission, and (once the host has
that prompt) a one-off visitor already allowed control. It is never sent on an
unauthenticated connection, and never when the session is watch-only. A viewer
that does not see the object must not send types 20–25.

### 3.12 `audio` (type 13)

Common 16-byte header:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | PTS in microseconds |
| 8 | 4 | sample rate: `24000`, `44100`, or `48000` |
| 12 | 1 | channels: `1` or `2` |
| 13 | 1 | encoding: `1` signed 16-bit little-endian PCM, `2` Opus |
| 14 | 2 | encoding 1: reserved zero; encoding 2: samples per Opus frame |
| 16 | n | body |

Encoding 1: interleaved little-endian `i16` PCM, whole frames only, at most
200 ms (`sample_rate * channels * 2 / 5` bytes). The body MUST contain at least
one frame; a zero-length body is not a valid audio packet. A receiver drops an
empty or malformed body and keeps the connection.

Encoding 2: bytes 14–15 carry the samples per frame (`960` = 20 ms at 48 kHz);
the body is one or more `u16` big-endian length-prefixed Opus packets, each
`1..=1275` bytes, consecutive from the PTS.

PCM is the only encoding that is little-endian; every other integer in OYN1 is
big-endian.

### 3.13 `clipboard` and `clipboardPicture` (types 14 and 55)

UTF-8 text, at most **65,536 bytes**, truncated only at a Unicode scalar
boundary. Invalid UTF-8 is dropped. A sender that has more text truncates; a
receiver that has less capability ignores the packet. Clipboard content is
never split across packets.

Header flag `0x01` marks a packet the host sent by itself because its clipboard
changed while sync is on (control 31), here and on type 55.

**Pictures (type 55).** The payload is one whole PNG or JPEG file and nothing
else; its first bytes say which. At most **4,194,304 bytes**, 16,384 pixels a
side and 40,000,000 pixels. A sender makes a bigger picture again as a JPEG, or
leaves it out. A receiver reads the size from the picture's own header before it
decodes anything, and drops a payload that is no such picture; the connection
stays open.

Neither side sends type 55 to a peer that has not said it takes pictures:

- a host says so with the `clipboardPictures` capability;
- a viewer says so with bit `0x02` in the value of control 23 or 31. An older
  host reads a control 31 value of `0x03` as on, and ignores the value of 23.

Text comes first: a clipboard that holds both is sent as text. Bit `0x04` in the
value of control 23 means the viewer looks by itself rather than because the
person asked. The host then sends a picture only when the viewer does not have
it, and nothing at all when there is none; without the bit a host with neither
text nor picture answers with an empty type 14 packet. The permissions are those
of clipboard text. A side remembers the last picture the two exchanged and what
its system's change counter read then, so a picture never bounces back.

### 3.14 `notice` (type 15)

UTF-8 human-readable status text. The interoperable maximum is **2,048 bytes**.
A sender truncates at a scalar boundary; a receiver may display less and must
ignore a longer notice without closing the connection. A notice is advisory and
never changes protocol state.

### 3.15 `gamepad` (type 16, 13 bytes)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | controller id |
| 1 | 2 | button bitmask |
| 3 | 1 | left trigger, `0..=255` |
| 4 | 1 | right trigger, `0..=255` |
| 5 | 2 | left stick x, signed `i16` |
| 7 | 2 | left stick y, signed `i16` |
| 9 | 2 | right stick x, signed `i16` |
| 11 | 2 | right stick y, signed `i16` |

Payload length is exactly 13; longer payloads are accepted and the tail ignored.
A host that does not implement gamepads ignores the type, exactly like any other
unknown type. It must not close the connection.

### 3.16 `fileOffer`, `fileReply`, `fileData`, `fileCredit`, `fileCancel`, `fileDone` (types 20–25)

Plan 06 section C. All integers are big-endian; every payload is behind the
standard 16-byte header.

| Type | Name | Direction | Payload |
| --- | --- | --- | --- |
| 20 | `fileOffer` | viewer → host | `transfer_id u32, file_count u16, total_bytes u64`, then `file_count` × (`size u64, name_len u16, name[name_len]`) |
| 21 | `fileReply` | host → viewer | `transfer_id u32, status u8, credit u32` (exactly 9 bytes) |
| 22 | `fileData` | viewer → host | `transfer_id u32, file_index u16, offset u64, bytes[1..=chunk]` |
| 23 | `fileCredit` | host → viewer | `transfer_id u32, credit u32` (exactly 8 bytes) |
| 24 | `fileCancel` | either | `transfer_id u32, reason u8` (exactly 5 bytes) |
| 25 | `fileDone` | host → viewer | `transfer_id u32, status u8, saved_count u16` (exactly 7 bytes) |

`fileReply.status`: `0` accepted, `1` declined, `2` no permission, `3` too
large, `4` no space, `5` bad name, `6` busy. `fileCancel.reason`: `0` user,
`1` error, `2` disconnect. `fileDone.status`: `0` ok, `1` partial, `2` failed.

Rules:

- One transfer at a time per session; a second `fileOffer` is answered `6`.
- `name` is a plain basename in NFC: no `/`, `\\`, `:`, NUL or other control
  character, no leading `.`, not `.` or `..`, at most 255 UTF-8 bytes. Names
  that collide case-insensitively within one offer are refused (`5`).
- `total_bytes` must be the sum of the per-file sizes and must not exceed
  `maxTransferBytes`; one file must not exceed `maxFileBytes`; the offer must
  not exceed `maxFiles`.
- A host refuses a transfer that would leave its destination volume below 2 GiB.
- `fileData` arrives in order: `file_index` is the next index, `offset` equals
  the bytes already received for it, the body is at most `chunk` bytes and not
  empty, and `offset + len` never passes the declared size or the outstanding
  credit. Any violation is `fileCancel(1)` and the partial file is deleted.
- A file is complete when `offset + len == size`; an empty file completes at
  the offer.
- The host grants `credit` in the reply and again in `fileCredit` after bytes
  are written; the viewer must never have more than `window` bytes in flight.
- Version 1 has **no checksum**: the control connection is TLS, so every byte
  is authenticated and ordered end to end. The declared sizes are the
  consistency check.

## 4. Limits summary

| Item | Limit |
| --- | --- |
| Header | 16 bytes |
| Maximum payload | 16 MiB (16,777,216) |
| `hello` | 14–22 bytes (21 minimum with UDP flag) |
| `helloAck` | 21, 24, 25, or 41 bytes |
| `video` | 12 + access unit |
| `mouse` | 12 |
| `key` | 6 |
| `control` | 1 or 5 |
| `ping` | 8 (empty tolerated) |
| `pong` | 24 |
| `nack` | 7 + `1..=255` |
| `feedback` | 28 |
| `timing` | 24, 40, or 80 |
| `capabilities` | 32 KiB |
| `clipboard` | 65,536 bytes |
| `clipboardPicture` | 4,194,304 bytes, 40,000,000 pixels |
| `notice` | 2,048 bytes |
| `gamepad` | 13 |
| `padAttach` | 3 + `0..=64` |
| `padDetach` | 1 |
| `padAssign` | 3 |
| `rumble` | 7 |
| `fileOffer` | 14 + `file_count` × (10 + name) |
| `fileReply` | 9 |
| `fileData` | 14 + `1..=chunk` |
| `fileCredit` | 8 |
| `fileCancel` | 5 |
| `fileDone` | 7 |
| file transfer names | 255 UTF-8 bytes |
| file transfer chunk | 16,384 bytes |
| file transfer credit window | 1 MiB |

## 5. Error codes

The Rust API returns `Opv1Error`. Conformance vectors and the Swift/Kotlin ports
use the same stable strings.

| Code | Meaning | Framing result |
| --- | --- | --- |
| `bad_magic` | first four bytes are not `OYN1` | reject frame / close stream |
| `truncated` | fewer bytes than the header, or fewer than the declared payload | reject frame / close stream |
| `length_exceeds_max` | declared payload is above 16 MiB | reject before allocating / close stream |
| `unknown_type` | strict `PacketType` parser saw an unassigned type | strict API only; lenient framing forwards it |
| `payload_length_mismatch` | exact decoder saw bytes after the declared frame, or an encoder header/length pair disagreed | exact API only |
| `buffer_too_small` | caller-provided encode buffer cannot hold the frame | encode error |

A stream reader that sees `bad_magic`, `truncated`, or `length_exceeds_max`
closes the connection: the byte position is unrecoverable. Payload-level
problems (bad UTF-8, empty audio, unknown command/action, oversized notice) are
logged or ignored and the connection continues.

## 6. Conformance vectors

`tests/conformance/oyn1-vectors.json` is a JSON array. Every entry has `name`,
`description`, `version` (`1`), and lower-case `hex`. A valid entry has
`decoded`:

```json
{
  "type": "hello",
  "type_id": 1,
  "flags": 0,
  "reserved": 0,
  "sequence": 0,
  "payload_len": 15,
  "payload_hex": "0001...",
  "consumed": 31
}
```

Integer header fields that could exceed 2^53 (none today, but future `u64`
fields) are decimal strings, never JSON numbers. An invalid entry has `error`
with one of the codes in section 5. A runner decodes `hex` with its framing
layer, compares `type`, `type_id`, `flags`, `reserved`, `sequence`,
`payload_len`, `payload_hex`, and `consumed`, and for error entries asserts the
code. Trailing bytes are legal: `consumed` may be smaller than `hex.len() / 2`.

Regenerate with:

```sh
cargo run -p oyna-transport --example gen_oyn1_vectors
```

`cargo test -p oyna-transport --test oyn1_vectors` fails when the
checked-in file drifts from the generator.

## 7. Disagreements between implementations

These were found while writing this specification. Rust line numbers refer to
`quality/base` before WS-12a; the Rust framing code is now the shared module.
Swift and Kotlin rows are fixed in WS-12 steps 4 and 5.

| ID | Topic | One implementation | Another implementation | Canonical resolution | Vector |
| --- | --- | --- | --- | --- | --- |
| D-01 | Header length field is `u64` | `docs/adr/0005-protocol-single-source-of-truth.md:9` claims magic + type + flags + reserved + **`u64` payload length** | Every implementation uses `seq:u32` at 8 and `payload length:u32` at 12: `macos-host/PROTOCOL.md:24-25`, `crates/windows-host/src/protocol.rs:210-220`, `macos-host/.../Protocol.swift:207-208`, `android-client/.../StreamClient.kt:1619-1622` | Header is `magic[4] + type:u8 + flags:u8 + reserved:u16 + sequence:u32 + payload_len:u32`. ADR corrected. | none (documentation-only) |
| D-02 | Non-zero header reserved bytes | `apple-client-core/Sources/OynaStreamCore/OYN1Framer.swift:16-21` rejects when bytes 6–7 are non-zero | All others ignore them: `crates/windows-host/src/protocol.rs:369-374` checks only magic, `macos-host/.../Protocol.swift:184-197` never reads 6–7, `android-client/.../StreamClient.kt:1627-1640`, `android-client/.../ScreenHostService.kt:1019-1025` | Senders write `0`; receivers ignore. Non-zero reserved is valid. | `header_reserved_nonzero` |
| D-03 | Unknown packet type | `macos-host/.../Protocol.swift:188` returns nil for an unassigned type and `Server.swift:693-696` closes the connection | `crates/windows-host/src/host.rs:1127-1375` falls through `_ => {}`; `src-tauri/src/stream_client.rs:1377-1383` ignores unrelated kinds; `android-client/.../ScreenHostService.kt:499-512` uses `else -> Unit` | Framing tolerates unknown types; applications ignore them. Only the strict `PacketType` parser returns `unknown_type`. | `unknown_type_17` |
| D-04 | Maximum payload | 16 MiB in `crates/windows-host/src/protocol.rs:376`, `src-tauri/src/stream_client.rs:723`, `OYN1Framer.swift:5,19`, `android-client/.../StreamClient.kt:1559,1634` | 8 MiB in `macos-host/.../Server.swift:697`; 1 MiB in `android-client/.../ScreenHostService.kt:1054,1023`; `macos-host/.../Protocol.swift` has no bound | 16 MiB everywhere, checked before allocation. | `length_exceeds_max`, `exact_max_truncated` |
| D-05 | `hello` payload cap | `macos-host/.../Server.swift:419` rejects a hello over 4096 bytes | Framing allows up to 16 MiB: `crates/windows-host/src/protocol.rs:376`; Android host accepts up to 1 MiB | The hello payload is at most 22 bytes on the wire today. A 4096-byte cap is a payload policy, not a framing rule; hosts may keep it. | `hello_payload_4097` |
| D-06 | Hello codec mask | Rust reads the mask at offset 15/21 and selects from it: `crates/windows-host/src/codec.rs:173-177`, `crates/windows-host/src/host.rs:825-831` | Swift host ignores the mask (`macos-host/.../Protocol.swift:239-273` parses no mask; `Server.swift:429-441` uses the desired byte); Android host also ignores it (`ScreenHostService.kt:925-941`) | The mask is normative; a host that supports it selects the best offered codec. A legacy host may ignore it. | `hello_codec_mask_tcp`, `hello_codec_mask_udp` |
| D-07 | `helloAck` minimum length | Rust viewer requires 20 bytes: `src-tauri/src/stream_client.rs:634` | Swift client requires 21: `macos-client/.../main.swift:174`; Kotlin viewer requires 9: `android-client/.../StreamClient.kt:946` | 21 bytes minimum (through input space), 25 normal, 41 with nonce. Legacy 21/24 are accepted. | `hello_ack_9`, `hello_ack_21`, `hello_ack_24`, `hello_ack_25`, `hello_ack_41` |
| D-08 | Unknown mouse action | `macos-host/.../Protocol.swift:404-405` fails the whole event because `MouseAction(rawValue:)` is nil | Rust accepts any action: `crates/windows-host/src/protocol.rs:398-410`; Android passes the raw byte to injection: `ScreenHostService.kt:623-630` | Ignore an unknown action; do not close the connection and do not inject. | `mouse_unknown_action` |
| D-09 | Unknown control command | `macos-host/.../Protocol.swift:439-443` fails the event because `ControlCommand(rawValue:)` is nil | Rust ignores unknown commands: `crates/windows-host/src/host.rs:1205-1254`; Android `ScreenHostService.kt:607-621` switches without a default arm | Ignore unknown commands; the connection continues. | `control_unknown_command` |
| D-10 | NACK trailing bytes | Rust and Android require `len == 7 + n`: `crates/windows-host/src/protocol.rs:507`, `ScreenHostService.kt:654` | Swift accepts extra bytes: `macos-host/.../Protocol.swift:454-468` only checks `remaining >= count` | Payload is exactly `7 + n`; reject trailing bytes. | `nack_trailing_byte` |
| D-11 | Gamepad type 16 | Rust defines, sends, and parses type 16: `crates/windows-host/src/protocol.rs:27,431-472` | Swift `PacketType` stops at 15 (`macos-host/.../Protocol.swift:23-38`), so the Mac host closes on a gamepad packet; Android has no type 16 handler | Type 16 is valid. Hosts without gamepad support ignore it; they never close for it. | `gamepad` |
| D-12 | Ping with no payload | Rust host uses `unwrap_or(0)`: `crates/windows-host/src/host.rs:1287`; Mac host uses `?? 0`: `Server.swift:722` | Android zero-pads to 8 bytes before replying: `ScreenHostService.kt:500-505` | An empty ping is valid; the missing timestamp is `0`. Send 8 bytes; accept 0–8. | `ping_empty`, `ping_full` |
| D-13 | Short pong | Rust viewer requires 24 bytes: `src-tauri/src/stream_client.rs:583` | Android ignores pong entirely (`StreamClient.kt:862`); Swift client ignores it (`main.swift:195-196`) | Pong is 24 bytes; a client that uses RTT ignores a shorter pong rather than closing. | `pong_short`, `pong_full` |
| D-14 | Empty PCM audio | Rust host can emit a 16-byte audio payload with no PCM: `crates/windows-host/src/protocol.rs:282-291` | Swift core rejects empty PCM: `apple-client-core/.../AudioPacket.swift:21-22`; Kotlin requires at least 17 bytes: `StreamClient.kt:1059,1074` | Encoding 1 requires at least one whole frame. Senders must not emit an empty body; receivers drop it and keep the connection. | `audio_empty_pcm` |
| D-15 | Notice length | Rust host does not bound `notice_packet`: `crates/windows-host/src/protocol.rs:327-329`; Rust viewer drops over 2048: `src-tauri/src/stream_client.rs:1380-1390` | Android truncates to 2048: `StreamClient.kt:885-888`; the Swift core has no notice parser | Interoperable maximum is 2048 bytes; senders truncate at a scalar boundary, receivers ignore anything longer. | `notice_2049` |
| D-16 | Sequence field | Rust senders write `0` and readers ignore it: `crates/windows-host/src/protocol.rs:216`, `src-tauri/src/stream_client.rs:501` | Swift preserves and exposes the sender's sequence: `OYN1Packet.swift:6`, `macos-host/.../Protocol.swift:207` | Advisory only: send `0`, preserve on re-encode, never use for ordering or replay. | `sequence_u32_max` |
| D-17 | Trailing bytes and packet boundaries | All stream readers read exactly the declared length (e.g. `crates/windows-host/src/protocol.rs:375-384`) | Swift's framer parses every complete packet in one append and retains the rest (`OYN1Framer.swift:10-32`); `PacketHeader.parse` itself would accept extra bytes | A stream reader consumes exactly one frame; a buffer decoder reports `consumed`; an exact decoder rejects trailing bytes. | `trailing_byte_after_packet`, `two_packets_one_buffer` |

## 8. Single-source status

| Layer | Owner after WS-12 | Notes |
| --- | --- | --- |
| OYN1 framing | `crates/oyna-transport/src/opv1.rs` | Rust hosts/viewers are thin async adapters over it |
| OYN2 UDP header | `crates/oyna-transport/src/packet.rs` + `ffi.rs` | Already single-sourced; Swift/Kotlin call the FFI |
| Annex-B / AV1 helpers | `apple-client-core` (Swift) and the Rust FFI | Not duplicated per host; out of scope for OYN1 framing |
| Golden vectors | `tests/conformance/oyn1-vectors.json` | Generated by `oyna-transport` |

Next steps (separate workstreams): move the Swift framing in
`OYN1Framer.swift`, `Protocol.swift`, and `main.swift` onto
`OynaStreamCore`; move the Kotlin framing in `StreamClient.kt` and
`ScreenHostService.kt` onto one `Opv1Protocol.kt`; run the JSON corpus in
`swift test` and `./gradlew test`.

### 3.17 `streamOpen`, `streamAck`, `streamClose` (types 31–33)

One session may carry up to three extra display streams (plan 16). Each has its
own capture pipeline, its own OYN2 session id and its own media keys, derived
from the TLS exporter with the label `"oyna opv2 stream"` followed by the
stream-id byte. Stream 0 uses the session's own label (`oyna-media-v1`), so no
two streams can share a nonce space.

| Type | Name | Direction | Payload |
| --- | --- | --- | --- |
| 31 | `streamOpen` | viewer → host | `stream_id u8`, `display_id u32`, `width u16`, `height u16`, `fps u16`, `bitrate_kbps u32`, `codec_mask u8`, `udp_port u16` (18 bytes) |
| 32 | `streamAck` | host → viewer | `stream_id u8`, `status u8` (0 ok, 1 busy, 2 no display, 3 bad request), `codec u8`, `width u16`, `height u16`, `opv2_session_id u32` (11 bytes) |
| 33 | `streamClose` | either | `stream_id u8`, `reason u8` (0 closed by the viewer, 1 display gone, 2 weak link, 3 error) (2 bytes) |

A host that has no free slot answers `streamAck(status=1)`. A display that
disappears later is closed with `streamClose(reason=1)`; the session itself
stays up.

### 3.18 `padAttach`, `padDetach`, `padAssign`, `rumble` (types 38–41)

Phase 3 plan 03. The pad lifecycle is reliable and rides this connection; the
rumble command normally rides OYN2 type 16 with the same 7-byte body and only
falls back to type 41 when the viewer's UDP path is blocked.

| Type | Name | Direction | Payload |
| --- | --- | --- | --- |
| 38 | `padAttach` | viewer → host | `pad u8, kind u8, name_len u8, name[name_len]` |
| 39 | `padDetach` | viewer → host | `pad u8` (exactly 1 byte) |
| 40 | `padAssign` | host → viewer | `pad u8, slot u8, reason u8` (exactly 3 bytes) |
| 41 | `rumble` | host → viewer | `pad u8, low u16, high u16, ttl_ms u16` (exactly 7 bytes) |

`pad` is the viewer's own index, 0–7; the host maps `(viewer, pad)` to a player
slot. `kind`: `0` Xbox, `1` PlayStation, `2` Switch, `3` generic, `4` on-screen
touch pad. `name` is UTF-8, at most 64 bytes, and may be empty.

`padAssign.slot` is the player number 0–3, or `255` when the host refused the
pad. `reason`: `0` assigned, `1` no free slot, `2` unsupported kind, `3` not
permitted. A slot at or above 4 that is not `255` is malformed.

`rumble` drives the pad's two motors, `0..=65535` each. The host repeats a
non-zero command every 100 ms with a fresh `ttl_ms` of 250; the viewer stops the
motors when the ttl passes without a refresh, so a lost "stop" ends within
250 ms. A viewer that cannot rumble ignores the type.

The same pad state also travels as UDP input kind 5 (`udpInput` version 2):
`pad u8, buttons u32, lt u16, rt u16, lx i16, ly i16, rx i16, ry i16`, 17 bytes.
`buttons` is XInput's `wButtons` in the low 16 bits, plus bit 16 Guide, 17 Share
and 18–21 paddles; any other bit is malformed. Triggers are 16-bit and scaled to
8-bit for an Xbox 360 pad; sticks use XInput's signed range with Y up.

### 3.19 `dropHello`, `dropNear`, `dropMotion`, `dropPreview`, `dropShow`, `dropShowReply` (types 45–50)

Task 29. Each side sends one `dropHello` first. The file messages of section
3.16 then run unchanged, with the Drop sender in the viewer's role.

| Type | Name | Payload |
| --- | --- | --- |
| 45 | `dropHello` | `version u8, shows u8, tag u8`, then `key[32]` (tag 1) or `name_len u8, name[name_len]` (tag 2). At most 128 bytes |
| 46 | `dropNear` | `0`, or `1, kind u8, count u16` with an optional `grid[768]` |
| 47 | `dropMotion` | `through u16, offset i16, speed i32` (exactly 8 bytes) |
| 48 | `dropPreview` | one JPEG, at most 65,536 bytes |
| 49 | `dropShow` | `port u16`, not 0 (exactly 2 bytes) |
| 50 | `dropShowReply` | `status u8`, a `fileReply` status |

`shows`: bit 0 draws motion, bit 1 draws a preview, bit 2 (receiver only) takes a
preview before its answer; other bits are ignored. Tag 1
is the advertising key of section 2.2 type 29 and is the only tag on `oyna-drop`.
Tag 2 is the device's name, 1–64 bytes of UTF-8 without control characters, and
is the only tag on `oyna-drop-nearby`. The wrong tag closes the connection.

`kind`: `0` files, `1` photos, `2` videos; anything else reads as files. `count`
is 1–256. `grid` is 16×16 RGB, row by row, and closes the connection on
`oyna-drop-nearby`.

`through` is how much of the photo has passed the edge, `0..=65535`; `offset` is
the sideways distance in 1/32767 of a phone's width (68 mm); `speed` is in thousandths
of a photo's height a second. These are only for drawing. A receiver passes on at
most 120 a second and drops the rest.

`dropPreview` is allowed once. Before `fileReply(accepted)` it is allowed only
when the receiver holds the sender as one of My Devices; otherwise it closes the
connection.

`dropShow` asks the receiver to open the sender's own screen, which the sender
already serves on `port`. It is allowed only on `oyna-drop`, once, before any
file offer, and nothing may follow it. The receiver always asks its person and
answers with `dropShowReply`; an unknown status is a no. After a yes the receiver
opens an ordinary session to the address this connection came from. That address
is never in the message.

A device that takes Drops may also broadcast one Bluetooth LE service UUID, so
that the sender can preselect the nearest one. Its 16 bytes, in the order the
UUID is written:

- `6f796e61-d70b-4ea2`: the fixed prefix;
- the first 8 bytes of `HMAC-SHA256(advertising key, "oyna drop beacon" || slot)`,
  where `slot` is the Unix time divided by 900, as a big-endian `u64`.

A listener accepts the slots just before and after its own. The beacon proves
nothing and nothing connects over Bluetooth.
