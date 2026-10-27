#![no_main]

use libfuzzer_sys::fuzz_target;
use orchardpane_orchard_stream::tile_codec::MAX_TILE_BYTES;
use orchardpane_orchard_stream::ZstdDeltaTileDecoder;

fuzz_target!(|data: &[u8]| {
    let decoder = ZstdDeltaTileDecoder::new();
    let split = data.len() / 2;
    let (payload, seed) = data.split_at(split);

    // Arbitrary previous tile of the negotiated size. The decoder must never
    // read past it or allocate based on a wire length.
    let mut prev = vec![0_u8; MAX_TILE_BYTES];
    if !seed.is_empty() {
        for (index, slot) in prev.iter_mut().enumerate() {
            *slot = seed[index % seed.len()];
        }
    }

    let _ = decoder.decode_tile(payload, &prev);
    let _ = decoder.decode_tile(payload, &[]);
    let _ = decoder.decode_tile_with_max(payload, &prev, MAX_TILE_BYTES);
    // An XOR delta against a short previous tile must be rejected, not indexed.
    let _ = decoder.decode_tile(payload, &prev[..8]);
});
