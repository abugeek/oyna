//! 64x64 tile encode/decode throughput for zstd and lz4.

#![expect(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    reason = "the bench fixture is a fixed 64x64 tile and uses small literal casts"
)]

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use oyna_stream::{TileCompression, ZstdDeltaTileDecoder, ZstdDeltaTileEncoder};

const TILE_BYTES: usize = 64 * 64 * 4;

fn bench_tile_codec(criterion: &mut Criterion) {
    let encoder = ZstdDeltaTileEncoder::new(1);
    let decoder = ZstdDeltaTileDecoder::new();
    let prev: Vec<u8> = (0..TILE_BYTES).map(|index| (index % 251) as u8).collect();
    let mut curr = prev.clone();
    for index in (0..TILE_BYTES).step_by(97) {
        curr[index] = curr[index].wrapping_add(1);
    }

    for (label, codec) in [
        ("zstd", TileCompression::Zstd),
        ("lz4", TileCompression::Lz4),
    ] {
        let tile_payload = match encoder.encode_tile(&curr, &prev, codec) {
            Ok(payload) => payload,
            Err(error) => {
                eprintln!("tile encode failed for {label}: {error}");
                return;
            }
        };

        let mut group = criterion.benchmark_group(format!("tile_codec_{label}"));
        group.throughput(Throughput::Bytes(TILE_BYTES as u64));
        group.bench_function("encode", |bencher| {
            bencher.iter(|| {
                if let Ok(output) = encoder.encode_tile(
                    std::hint::black_box(&curr),
                    std::hint::black_box(&prev),
                    codec,
                ) {
                    std::hint::black_box(output);
                }
            });
        });
        group.bench_function("decode", |bencher| {
            bencher.iter(|| {
                if let Ok(output) = decoder.decode_tile(
                    std::hint::black_box(&tile_payload),
                    std::hint::black_box(&prev),
                ) {
                    std::hint::black_box(output);
                }
            });
        });
        group.finish();
    }
}

criterion_group!(benches, bench_tile_codec);
criterion_main!(benches);
