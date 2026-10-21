# orchardpane-transport

Shared OPV2 transport core for the macOS Swift host and the Windows Tauri
client. The crate owns framing, per-frame Reed-Solomon FEC, fragmentation,
reassembly, pacing, NACK policy, retransmission, and bitrate adaptation. It does
not own capture, encode, decode, or rendering.

**Runtime status:** this crate is not wired into OrchardStream yet. OPV1 over TCP
remains the shipping path until the RF gate passes. The core is built and tested
independently so the UDP migration does not disturb the current stream.

## Wire format

All integers are big-endian. A media datagram is `40 + payload_len` bytes and
must stay below the path MTU; the default budget is 1200 bytes including the
header.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | Magic `OPV2` |
| 4 | 1 | Packet type: video, parity, hello, helloAck, NACK, feedback, LTR ack, ping, pong |
| 5 | 1 | Flags: keyframe, last fragment, retransmit, FEC parity |
| 6 | 2 | Header length; currently 40 |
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

## Modules

| Module | Responsibility |
| --- | --- |
| `packet` | OPV2 header encode/parse and validation |
| `fec` | Reed-Solomon encode and reconstruct wrapper |
| `fragment` | Per-frame fragmentation and parity generation |
| `reassembler` | Bounded FEC-first frame assembly and completeness |
| `nack` | Reorder/tail grace, deficit-only NACK requests, retry bounds |
| `retransmit` | Bounded cache and retransmit-flagged NACK responses |
| `pacer` | 2.5x-3x microburst token bucket with burst cap |
| `abr` | Receiver-report bitrate and parity controller |

## Test

```powershell
cargo test -p orchardpane-transport
cargo clippy -p orchardpane-transport --all-targets -- -D warnings
```

The test suite covers intact and lossy frames, FEC-recovered tail loss,
insufficient parity with a late retransmission, duplicate/foreign packets,
NACK grace and deficit selection, retransmit cache eviction, and ABR thresholds.
