//! ZRLE encoder throughput for the two tile shapes that dominate real screens:
//! a photo-like tile with many colours and a text-like tile with very few.

#![expect(
    clippy::cast_possible_truncation,
    reason = "the 64x64 fixture keeps every channel value below 256"
)]

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use orchardpane_rfb_protocol::encode_zrle_rect;

const SIZE: u16 = 64;

fn photo_like_tile() -> Vec<u8> {
    let mut rgba = Vec::with_capacity(usize::from(SIZE) * usize::from(SIZE) * 4);
    for y in 0..usize::from(SIZE) {
        for x in 0..usize::from(SIZE) {
            rgba.push((x * 4) as u8);
            rgba.push((y * 4) as u8);
            rgba.push(((x ^ y) * 3) as u8);
            rgba.push(255);
        }
    }
    rgba
}

fn text_like_tile() -> Vec<u8> {
    let mut rgba = Vec::with_capacity(usize::from(SIZE) * usize::from(SIZE) * 4);
    for y in 0..usize::from(SIZE) {
        for x in 0..usize::from(SIZE) {
            // White page with 8-pixel-wide black "glyph" strokes.
            let ink = (x / 8) % 2 == 0 && y % 8 < 6;
            let value = if ink { 0 } else { 255 };
            rgba.extend_from_slice(&[value, value, value, 255]);
        }
    }
    rgba
}

fn zrle_bench(c: &mut Criterion) {
    let photo = photo_like_tile();
    let text = text_like_tile();

    let mut group = c.benchmark_group("zrle_64x64");
    group.warm_up_time(Duration::from_millis(500));
    group.measurement_time(Duration::from_secs(2));
    group.sample_size(50);

    group.bench_function("photo_like", |b| {
        b.iter(|| encode_zrle_rect(black_box(&photo), SIZE, 0, 0, SIZE, SIZE));
    });
    group.bench_function("text_like", |b| {
        b.iter(|| encode_zrle_rect(black_box(&text), SIZE, 0, 0, SIZE, SIZE));
    });
    group.finish();
}

criterion_group!(benches, zrle_bench);
criterion_main!(benches);
