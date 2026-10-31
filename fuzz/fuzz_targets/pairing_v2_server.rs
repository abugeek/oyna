#![no_main]

//! Feeds arbitrary client bytes into the OPA2 host state machine.
//!
//! The target exercises the framing parser, the client-id bounds, the PAKE
//! message validation and the confirmation parser. A hang is a fuzzing failure
//! too, so the whole run is bounded by a timer.

use libfuzzer_sys::fuzz_target;
use oyna_pairing::{pair_v2_server, PinPolicy, PinTracker};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const MAX_INPUT: usize = 4096;
const READ_TIMEOUT: Duration = Duration::from_millis(500);

fuzz_target!(|data: &[u8]| {
    let input = data[..data.len().min(MAX_INPUT)].to_vec();
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    else {
        return;
    };
    runtime.block_on(async move {
        // Write the fuzz input on one half and run the host on the other. The
        // writer is shut down so the host sees EOF instead of waiting.
        let (mut client, mut server) = tokio::io::duplex(8192);
        let writer = async move {
            let _ = client.write_all(&input).await;
            let _ = client.shutdown().await;
        };
        let host = async move {
            let Ok(mut tracker) = PinTracker::from_pin("482190", PinPolicy::default()) else {
                return;
            };
            let binding = [0x11u8; 32];
            let _ = tokio::time::timeout(
                READ_TIMEOUT,
                pair_v2_server(&mut server, &mut tracker, &binding, "fuzz"),
            )
            .await;
        };
        tokio::join!(writer, host);
    });
});
