//! `StreamEngine::process_frame` throughput and per-frame allocation count.
//!
//! The global allocator is instrumented so the report can prove that an
//! unchanged frame no longer allocates per tile. This is bench-only code.

#![expect(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    reason = "bench fixtures use fixed 128x128 dimensions and small literal casts"
)]

use std::alloc::System;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use oyna_stream::{StreamEngine, StreamingQualityMode};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const TILE: usize = 64;

fn make_frames(width: usize, height: usize, dirty_percent: usize) -> (Vec<u8>, Vec<u8>) {
    let stride = width * 4;
    let mut prev = vec![0_u8; stride * height];
    for (index, byte) in prev.iter_mut().enumerate() {
        *byte = (index.wrapping_mul(31) & 0xff) as u8;
    }
    let mut curr = prev.clone();

    let tiles_x = width.div_ceil(TILE);
    let tiles_y = height.div_ceil(TILE);
    let total_tiles = tiles_x * tiles_y;
    let wanted = if dirty_percent >= 100 {
        total_tiles
    } else if dirty_percent == 0 {
        0
    } else {
        (total_tiles * dirty_percent / 100).max(1)
    };

    for tile in 0..wanted {
        let tx = tile % tiles_x;
        let ty = tile / tiles_x;
        let offset = ty * TILE * stride + tx * TILE * 4;
        curr[offset] = curr[offset].wrapping_add(1);
    }

    (curr, prev)
}

fn report_allocations(label: &str, iterations: usize, mut frame: impl FnMut()) -> u64 {
    frame();
    let region = Region::new(GLOBAL);
    for _ in 0..iterations {
        frame();
    }
    let change = region.change();
    let per_frame = change.allocations as u64 / iterations as u64;
    println!(
        "{label}: {per_frame} allocations/frame ({} allocations over {iterations} frames)",
        change.allocations
    );
    per_frame
}

fn bench_engine(criterion: &mut Criterion) {
    for (width, height) in [(1920_usize, 1080_usize), (3840, 2160)] {
        let mut group = criterion.benchmark_group(format!("process_frame_{width}x{height}"));
        for dirty_percent in [0_usize, 5, 100] {
            let (curr, prev) = make_frames(width, height, dirty_percent);

            let mut alloc_engine = StreamEngine::new(
                width as u32,
                height as u32,
                StreamingQualityMode::BalancedAdaptive,
            );
            report_allocations(
                &format!("{width}x{height} {dirty_percent}% dirty"),
                64,
                || {
                    if let Ok(output) = alloc_engine.process_frame(&curr, &prev) {
                        std::hint::black_box(output);
                    }
                },
            );

            let mut engine = StreamEngine::new(
                width as u32,
                height as u32,
                StreamingQualityMode::BalancedAdaptive,
            );
            if let Ok(output) = engine.process_frame(&curr, &prev) {
                std::hint::black_box(output);
            }

            group.throughput(Throughput::Bytes(curr.len() as u64));
            group.bench_function(format!("{dirty_percent}_percent_dirty"), |bencher| {
                bencher.iter(|| {
                    if let Ok(output) = engine
                        .process_frame(std::hint::black_box(&curr), std::hint::black_box(&prev))
                    {
                        std::hint::black_box(output);
                    }
                });
            });
        }
        group.finish();
    }
}

criterion_group!(benches, bench_engine);
criterion_main!(benches);
