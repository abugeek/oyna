//! Sampled-latency hot paths: the unsampled frame gate and the histogram.

use criterion::{Criterion, criterion_group, criterion_main};
use orchardpane_transport::latency::{
    AtomicLatencyWindow, Histogram, LatencyWindow, Sampler, Stage,
};
use std::hint::black_box;

fn bench_sampling(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("latency_sampling");
    // An interval larger than the iteration count keeps every call on the
    // unsampled path, which is what a running stream pays 59 frames in 60.
    let sampler = Sampler::new(u32::MAX);
    group.bench_function("unsampled_gate", |bencher| {
        bencher.iter(|| black_box(sampler.should_sample()));
    });
    group.finish();
}

fn bench_recording(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("latency_recording");
    let mut histogram = Histogram::new();
    group.bench_function("histogram_record_5ms", |bencher| {
        bencher.iter(|| black_box(&mut histogram).record(black_box(5_000)));
    });
    let atomic_window = AtomicLatencyWindow::new();
    group.bench_function("atomic_window_record_one_stage", |bencher| {
        bencher.iter(|| {
            black_box(&atomic_window).record(Stage::Encode, black_box(4_000));
        });
    });
    let mut window = LatencyWindow::new();
    group.bench_function("window_record_one_stage", |bencher| {
        bencher.iter(|| black_box(&mut window).record(Stage::Encode, black_box(4_000)));
    });
    group.bench_function("window_snapshot_seven_stages", |bencher| {
        bencher.iter(|| black_box(window.take_snapshot(1_000)));
    });
    group.finish();
}

criterion_group!(benches, bench_sampling, bench_recording);
criterion_main!(benches);
