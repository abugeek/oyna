# oyna-transport

Shared OYN2 transport core for the macOS Swift host and the Windows Tauri
client. The crate owns framing, per-frame Reed-Solomon FEC, fragmentation,
reassembly, pacing, NACK policy, retransmission, and bitrate adaptation. It does
not own capture, encode, decode, or rendering.

**Runtime status:** OYN2 is now an opt-in runtime transport. The viewer exposes
`Transport: TCP (compatible)` and `UDP OYN2 (beta)`; TCP remains the automatic
fallback when the host does not accept UDP. The macOS host links this crate as a
static library through the `COYN2` SwiftPM target and calls the narrow C ABI in
`src/ffi.rs`. Receiver reports stay on the existing reliable TCP control
connection. NACKs use it too unless the session is paired and the host sets the
UDP uplink flag in `helloAck`; then they travel as sealed datagrams to the
sender socket (see `uplink` below).

## Wire format

All integers are big-endian. A media datagram is `44 + payload_len` bytes and
must stay below the path MTU; the default budget is 1200 bytes including the
header. Authenticated datagrams add 24 bytes (counter plus GCM tag) and shrink
the fragment budget accordingly.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | Magic `OYN2` |
| 4 | 1 | Packet type: video, parity, hello, helloAck, NACK, feedback, LTR ack, ping, pong, audio (10) |
| 5 | 1 | Flags: keyframe, last fragment, retransmit, FEC parity |
| 6 | 2 | Header length; currently 44 |
| 8 | 4 | Session id |
| 12 | 4 | Packet sequence |
| 16 | 4 | Frame id |
| 20 | 4 | Relative PTS in microseconds |
| 24 | 4 | Exact encoded frame size in bytes |
| 28 | 2 | Fragment index |
| 30 | 2 | Fragment count |
| 32 | 2 | FEC group id |
| 34 | 1 | FEC index, `0..K+M-1` |
| 35 | 1 | FEC data count `K` |
| 36 | 1 | FEC parity count `M` |
| 37 | 1 | Reserved |
| 38 | 2 | Payload length |
| 40 | 4 | FNV-1a frame checksum |

Every media packet, including parity, carries `frame_size`, its fragment
bounds, and its group's `K`/`M`. A receiver can reconstruct and trim a partial
tail group without waiting for a missing tail fragment. The frame size field
replaces the send timestamp from the Revision 3 sketch: one-way send timestamps
are not comparable across unsynchronized clocks, while exact frame size is
required to remove zero padding after FEC recovery.

## FEC

`Fragmenter` splits one access unit into groups of at most `K` data shards,
computes `M` Reed-Solomon parity shards per group, and emits both. Groups never
span frames. The final group records its own smaller `K` and the same `M`, so it
remains self-describing.

`FrameAssembler` stores shards by frame and group, reconstructs as soon as any
`K` shards are present, and concatenates shards in fragment order. It trims the
result to `frame_size`. Recovered middle shards are zero-padded by the codec;
the final truncation removes only the tail padding.

## Authenticated media

When a pairing token is configured, `MediaCipher` derives an AES-256-GCM key
with HKDF-SHA256. Each datagram gets flag bit `0x10`, an 8-byte sender counter,
and a 16-byte tag. The nonce is the session id plus the counter; the OYN2 header
and counter are AEAD associated data. `Receiver` authenticates before feeding
the assembler and enforces a 128-packet replay window. `ThreadedSender` reserves
24 bytes of the datagram budget for this overhead and re-encrypts NACK
retransmissions with fresh counters. Unpaired senders/receivers keep the
plaintext format.

Client-to-host NACK datagrams (`uplink`) use the same framing with a second
HKDF label (`opv2-udp-uplink-aes256gcm`), so the client's counters never reuse
a host nonce. An authenticated `ThreadedSender` reads its connected socket on an
`opv2-uplink` thread; `UplinkOpener` authenticates, applies its own replay
window and a 512-per-second cap, and queues the NACK like a TCP one. Clients
send each datagram twice; the replay window turns the second copy into a no-op.
There is no plaintext uplink.

## Opus audio

`audio` carries negotiated Opus audio on the same socket and key as video:
packet type 10, one datagram per 20 ms frame (optionally repeating up to three
previous frames), no FEC. `AudioSendState` numbers frames and keeps a 64-frame
repair cache; `ThreadedSender::send_audio` sends ahead of the video pacer.
`Receiver` parses audio datagrams into an inbox, and `AudioJitter` restores
sequence order, NACKs gaps with `fec_group_id = 0xFFFE` (sequence offsets as
indices), and declares a frame lost after 320 ms. The payload layout and the
negotiation are in [`macos-host/PROTOCOL.md`](../../macos-host/PROTOCOL.md).

C ABI: `opv2_sender_send_audio`, `opv2_sender_set_audio_redundancy`,
`opv2_sender_get_audio_stats`; receiver `opv2_receiver_pop_audio` and
`opv2_receiver_audio_stats` (Android JNI `nativePopAudio`/`nativeAudioStats`).

## Modules

| Module | Responsibility |
| --- | --- |
| `packet` | OYN2 header encode/parse and validation |
| `fec` | Reed-Solomon encode and reconstruct wrapper |
| `fragment` | Per-frame fragmentation and parity generation |
| `reassembler` | Bounded FEC-first frame assembly and completeness |
| `nack` | Reorder/tail grace, deficit-only NACK requests, retry bounds |
| `retransmit` | Bounded cache and retransmit-flagged NACK responses |
| `pacer` | 1.5x microburst token bucket with burst cap |
| `abr` | Receiver-report bitrate, parity, and resolution-rung controller |
| `audio` | Opus audio datagram framing, sender repair cache, receiver jitter/NACK buffer |
| `sender` | Bounded queue and background UDP sender, cache, pacer, and ABR |
| `receiver` | Datagram receive state, NACK cadence, and frame-id reorderer |
| `crypto` | HKDF-SHA256 media key, AES-256-GCM datagram seal/open, replay window |
| `control` | NACK and receiver-report payloads carried over the TCP channel |
| `uplink` | Sealed client-to-host NACK datagrams, replay window, rate limit |
| `ffi` | Narrow C ABI used by the macOS Swift host |

## Runtime path

The viewer advertises its UDP port and a random session id in an extended OYN1
`hello` (flag bit 1). The host replies in `helloAck` with a trailing transport
byte: `1` means OYN2 UDP was accepted, `0` means the client should keep reading
TCP video. The client binds its UDP socket before sending `hello`, so the host
can start sending as soon as the encoder produces a frame. If UDP setup fails,
the same TCP connection remains usable and the viewer stays on OYN1.

`ThreadedSender` owns a bounded frame queue, the UDP socket, the fragmenter,
retransmit cache, and pacer. The VideoToolbox callback only copies a frame into
the queue; when the queue is full the newest frame is dropped and counted. This
is deliberate: dropping a frame and recovering on the next keyframe is better
than letting encoder-to-network latency grow without bound.

`Receiver` counts media datagrams, not completed frames, so receiver reports and
ABR decisions use packet loss rather than frame loss. `FrameReorderer` restores
frame-id order for WebCodecs. If a gap outlives its 12 ms grace, it jumps to the
next complete keyframe, or waits for one and asks the client to request a fresh
keyframe.

### Idle liveness heartbeat

`ThreadedSender` wakes on a timer as well as on queued frames and emits a small
OYN2 `ping` every second (configurable through
`SenderConfig::heartbeat_interval`). The heartbeat is sealed with the same
AES-GCM key as media when pairing is enabled. It means "the UDP path is alive",
not "a frame was produced": a static desktop, a minimized window, or a paused
encoder still produces traffic. Clients should treat any authenticated datagram
as activity and renegotiate after roughly three seconds of silence. Without this,
a client that once received a datagram could remain on a dead UDP socket
forever while its TCP control connection stayed healthy.

The client-side policy is deliberately separate from frame arrival. A missing
video frame may be a keyframe request or an encoder pause; three seconds without
**any** datagram, including a ping, means the socket path itself is stale.

ABR has a 100/75/50% resolution ladder in addition to bitrate and parity. Two
sustained-stress reports drop one rung; ten clean reports and ten seconds climb
one rung. Bitrate recovers 5% per 250 ms once the path is clean again.

## C ABI

`include/opv2.h` is the source of truth for the Swift host. The handle-based ABI
creates a sender, queues encoded access units, forwards NACKs and receiver
reports, updates bitrate/parity, reads cumulative counters, and frees the
worker. All pointers are borrowed for the duration of a call; the host keeps the
handle alive until the client session ends. The static library is built with
`cargo build -p oyna-transport --release` and linked by
`macos-host/Package.swift`.

## Control payloads

NACK: `frame_id:u32`, `fec_group_id:u16`, `count:u8`, `indices:u8[count]`.
Receiver report: six big-endian `u32` values (`received`, `lost`, `nacks`,
`FEC recovered`, `RTT`, `arrival-gap p95`) followed by two `u16` queue depths.
Both are carried inside the existing OYN1 TCP packet framing with types `9` and
`10`.

## Instrumentation and loss testing

The viewer polls `get_oyna_stream_metrics` once per second. The host sends a
`timing` control packet roughly every 500 ms with the frame PTS, host monotonic
capture/send times, and the encode estimate. The client correlates that sample
with its native frame receipt and reports last and p95 values for RTT, encode,
transit, and capture age. The on-video P95 HUD adds the client
receipt-to-draw p95 to capture age for `pipe`; this is capture-to-canvas, not
glass-to-glass. External-camera measurement is in
`docs/verification/latency-and-fuzz.md`.

For development only, setting `OYNA_DEV_UDP_LOSS_PERCENT` to `1`-`100` in the
**host's** environment
drops that percentage of outgoing media (video and audio) datagrams just before
the socket. This exercises FEC, NACK, retransmission, audio redundancy and the reorderers
with independent random loss and no change to the client or the production default (unset/zero). A 5% run held
120 decoded / 120 shown with zero output drops on the test link, while the ABR
lowered the encoder target.

## Test

```powershell
cargo test -p oyna-transport
cargo clippy -p oyna-transport --all-targets -- -D warnings
```

The 52-test suite covers intact and lossy frames, FEC-recovered tail loss,
insufficient parity with a late retransmission, duplicate/foreign packets,
NACK grace and deficit selection, retransmit cache eviction, ABR thresholds,
control-message round trips, out-of-order frame completion, the threaded
sender's actual UDP datagram output, and the stable source port used for UDP
punch.

`fuzz/` contains cargo-fuzz targets for `PacketHeader::parse`, AES-256-GCM
`MediaCipher::open`, and `Receiver::ingest_datagram` plus the FEC/NACK report
path. See `fuzz/README.md`.
