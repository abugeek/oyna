# OrchardStream Video v1

The macOS host and the OrchardPane client speak a compact binary protocol over
a single TCP connection. All integers are **big-endian**.

The client connects to the host's TCP port (default `5901`) and immediately
sends a `hello`. The host answers with `helloAck` and then pushes `video`
packets. The same connection carries mouse and keyboard packets back to the
host.

## Header (16 bytes)

| Offset | Size | Field | Notes |
| --- | --- | --- | --- |
| 0 | 4 | magic | ASCII `OPV1` |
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

A TCP frame is exactly `16 + payload length` bytes.

## hello (type 1, payload 14)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 2 | protocol version (`1`) |
| 2 | 1 | codec: `1` = H.264 Annex-B |
| 3 | 1 | flags (`0`) |
| 4 | 2 | desired width in pixels (`0` = host maximum) |
| 6 | 2 | desired height in pixels (`0` = host maximum) |
| 8 | 2 | maximum fps |
| 10 | 4 | requested bitrate in kbps (host clamps it to its `--bitrate` ceiling) |

The host preserves the display aspect ratio, clamps to its own limits, rounds
both dimensions down to even numbers, and reports the result in `helloAck`.

## helloAck (type 2, payload 20)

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

The point size lets the client map framebuffer pixels to CGEvent coordinates
for remote input. On a 2× Retina display the point size is half the pixel
size.

## video (type 3)

Header `flags` bit 0 is `1` for a keyframe. The payload starts with a
12-byte prefix:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | presentation timestamp in microseconds, starting at 0 |
| 8 | 1 | flags: bit 0 = keyframe |
| 9 | 3 | reserved |

The rest of the payload is one H.264 **Annex-B** access unit: NAL units
separated by `00 00 00 01`. Every keyframe is preceded by in-band SPS and PPS,
so a decoder can start at any keyframe.

Timestamps are monotonically increasing. A client that drops frames must not
rewind the timestamp.

## mouse (type 4, payload 12)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 2 | x in framebuffer pixels |
| 2 | 2 | y in framebuffer pixels |
| 4 | 1 | buttons bitmask: 1 left, 2 right, 4 middle |
| 5 | 1 | action: 0 move, 1 down, 2 up, 3 scroll |
| 6 | 2 | reserved |
| 8 | 2 | scroll x, int16 |
| 10 | 2 | scroll y, int16 |

`buttons` is the **complete held-button state** after the event. For `down`
the host derives the newly pressed button by diffing; for `up` it derives the
released button the same way. This makes duplicate or dropped packets
self-correcting.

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
resolution change or a WebCodecs `reset()`).

## ping / pong (types 7 and 8)

The payload is opaque and echoed back. The client may use this for RTT
measurement; the host does not initiate pings.

## Connection lifecycle

1. Client connects.
2. Client sends `hello`.
3. Host sends `helloAck`.
4. Host starts capture and streams `video` packets.
5. Input/control packets flow in the other direction at any time.
6. Either side closes the socket. The host stops capture and returns to the
   accept loop.

The host serves **one client at a time**. A second connection receives a
`helloAck` with status `1` (busy) and is closed immediately.
