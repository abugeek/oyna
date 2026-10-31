//! Fragment plus Reed-Solomon FEC throughput for a P-frame and an IDR.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use oyna_transport::{FecConfig, Fragmenter, FrameRef, MAX_DATAGRAM_SIZE};

fn payload(size: usize) -> Vec<u8> {
    (0..size)
        .map(|index| u8::try_from(index.wrapping_mul(37) & 0xff).unwrap_or(0))
        .collect()
}

fn bench_fragment(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("fragment_fec");
    for (label, size, keyframe) in [
        ("p_frame_50k", 50 * 1024, false),
        ("idr_500k", 500 * 1024, true),
    ] {
        let data = payload(size);
        let config = match FecConfig::new(10, 2) {
            Ok(config) => config,
            Err(error) => {
                eprintln!("invalid FEC config: {error}");
                return;
            }
        };
        let mut fragmenter = match Fragmenter::new(1, MAX_DATAGRAM_SIZE, config) {
            Ok(fragmenter) => fragmenter,
            Err(error) => {
                eprintln!("fragmenter setup failed: {error}");
                return;
            }
        };

        group.throughput(Throughput::Bytes(size as u64));
        group.bench_function(label, |bencher| {
            bencher.iter(|| {
                if let Ok(packets) = fragmenter.fragment(FrameRef {
                    frame_id: 1,
                    pts_us: 0,
                    keyframe,
                    data: std::hint::black_box(&data),
                }) {
                    std::hint::black_box(packets);
                }
            });
        });
    }
    group.finish();
}

criterion_group!(benches, bench_fragment);
criterion_main!(benches);
