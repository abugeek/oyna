# WS-04 — Stream & Transport Hardening and Hot-Path Performance

**Branch:** `quality/ws04-stream-transport` · **Wave:** 1

## Goal

Make the OrchardStream tile codec, the FEC/multicast path and the OPV2 transport
impossible to crash from the network, and remove avoidable per-frame allocations.
Prove each speed-up with a benchmark.

## Owns

`crates/orchard-stream/**`, `crates/orchard-transport/src/**` (**not** `include/`, which is
WS-07), `crates/stream-policy/**`, `fuzz/Cargo.toml`, and new
`fuzz/fuzz_targets/*` other than `rfb_*` and `pairing_*`.

## Findings

RUST-04, RUST-05 (engine part), RUST-09, PERF-1, PERF-5.

## Steps

### 1. Tile codec bounds (RUST-04)
In `tile_codec.rs` `decode_tile`:
- Compute the expected size from what the caller knows: `tile_w * tile_h * 4`, or a
  `max_tile_bytes` passed to the decoder. **Reject** a wire `uncompressed_len` larger
  than that **before** calling `zstd::bulk::decompress`. Its `capacity` argument
  allocates up front.
- LZ4: stop using `decompress_size_prepended`, which trusts the embedded size. Use
  `lz4_flex::block::decompress_into` into a buffer of the validated size, and check that
  the produced length equals the expected length.
- If XOR delta is on, require `prev_rgba.len() == decompressed.len()`. Otherwise return
  an error. Never index past either slice.
- Replace the stringly `TileCodecError::InvalidHeader(String)` with structured variants
  (`TooLarge { len, max }`, `LengthMismatch { .. }`).

### 2. FEC and multicast (RUST-09)
- `FecChunkHeader`: `total_group_data_bytes` is a `u32` serialized as `u16`. Either
  enforce `<= u16::MAX` at construction and serialization (return an error), or widen
  the field. Widening is a wire change: version it (header flag or version byte), and
  tag the PR `[protocol]`. Prefer enforcing the bound unless real groups exceed 64 KiB.
  Check `k * chunk_size` for the sizes the sender actually uses.
- `FecDecoder::ingest_packet`: reject `k == 0`, `chunk_index >= k + parity`,
  `chunk_len > MAX_CHUNK`, and inconsistent `k` within one group.
- Call `decoder.prune(...)` from `MulticastReceiver::recv_packet` (or on a timer). Bound
  the number of open groups, and evict the oldest first.

### 3. Allocation-free tile diff (RUST-05 / PERF-1)
In `engine.rs` `StreamEngine::process_frame`:
- Compare tiles **row by row on borrowed slices**:

  ```rust
  fn tile_changed(curr: &[u8], prev: &[u8], stride: usize, x: usize, y: usize,
                  w: usize, h: usize) -> bool {
      let row_bytes = w * 4;
      (0..h).any(|r| {
          let off = (y + r) * stride + x * 4;
          curr[off..off + row_bytes] != prev[off..off + row_bytes]
      })
  }
  ```

  Bounds-check the frame dimensions once at the top of `process_frame`, so the inner
  indexing is provably in range. Leave a comment saying so.
- Extract into a reusable `scratch: Vec<u8>` field only when a tile is dirty.
- Replace the full-frame `curr_bgra.to_vec()` "previous frame" copy with a swap of two
  owned buffers (`std::mem::swap(&mut self.prev, &mut self.curr)` after copying into
  `curr`), or copy only the dirty tiles into `prev`.
- Consider `u64`/SIMD compares only after the bench shows the row compare is hot.
  `[u8] == [u8]` already lowers to `memcmp`.

### 4. FEC encoder reuse (PERF-5)
In `orchard-transport/src/fragment.rs` and `fec.rs`: build the Reed–Solomon encoder
once per `(k, m)` and cache it. Keep shard buffers in the `Fragmenter` and reuse them
across groups. Watch for aliasing bugs, and add a test that encodes two different
frames back-to-back and checks that both decode.

### 5. Benchmarks (a prerequisite for claiming any perf win)
Add `criterion` as a dev-dependency (check the current version) with:
- `crates/orchard-stream/benches/engine.rs`: `process_frame` at 1920×1080 and 3840×2160,
  with 0 %, 5 % and 100 % dirty tiles.
- `crates/orchard-stream/benches/tile_codec.rs`: encode and decode of a 64×64 tile, zstd
  and lz4.
- `crates/orchard-transport/benches/fragment.rs`: fragment + FEC for a 50 KB P-frame and
  a 500 KB IDR.

Run each **before** your changes (commit the bench first), then after. Put a table in
the PR. To count allocations, use a counting global allocator in a bench-only helper,
or `dhat`.

### 6. Fuzz targets
- `tile_codec_decode.rs`: arbitrary payload + an arbitrary previous tile of the right size.
- `fec_multicast_ingest.rs`: a sequence of arbitrary packets into `FecDecoder`, with prune.
- Extend the existing `packet`, `receiver` and `crypto` targets if the new validation
  changes their APIs.

Run all of them with `-rss_limit_mb=512`.

## Tests

- `decode_tile_rejects_oversized_len`, `decode_tile_rejects_lz4_size_lie`,
  `decode_tile_xor_len_mismatch_errors`.
- `fec_rejects_k_zero`, `fec_rejects_chunk_index_out_of_range`,
  `fec_header_rejects_group_over_u16`, `multicast_receiver_prunes_old_groups`.
- `process_frame_unchanged_frame_reports_no_dirty_tiles` and
  `process_frame_single_pixel_change_marks_one_tile`. These pin the behavior before you
  optimize.

## Verify

```bash
cargo test -p orchardpane-orchard-stream -p orchardpane-transport -p orchardpane-policy
```

```bash
cargo bench -p orchardpane-orchard-stream
```

```bash
cargo +nightly fuzz run tile_codec_decode -- -max_total_time=120 -rss_limit_mb=512
```

Then run the standard gates.

## Done when

Every test passes. The fuzz targets run clean for 120 s each. The benchmarks show zero
allocations per unchanged frame, and the PR includes the before/after table. A
multi-viewer smoke test (`scripts/multi-viewer-smoke.py`) still passes.
