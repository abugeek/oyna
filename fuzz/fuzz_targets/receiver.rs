#![no_main]

use libfuzzer_sys::fuzz_target;
use oyna_transport::{NackPolicy, Receiver};
use std::time::{Duration, Instant};

fuzz_target!(|data: &[u8]| {
    let mut receiver = Receiver::with_limits(7, 4, 64 * 1024);
    let now = Instant::now();
    let _ = receiver.ingest_datagram(data, now);
    let policy = NackPolicy::new(
        Duration::from_millis(1),
        Duration::from_millis(1),
        Duration::from_millis(2),
        2,
    )
    .expect("valid policy");
    let _ = receiver.nack_candidates(now + Duration::from_millis(20), policy);
    let _ = receiver.report(now + Duration::from_millis(20));
});
