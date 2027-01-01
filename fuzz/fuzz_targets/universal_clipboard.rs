#![no_main]
use libfuzzer_sys::fuzz_target;
use oyna_protocol::universal_clipboard::{valid, Expected};

fuzz_target!(|data: &[u8]| {
    let Some((header, body)) = data.split_first_chunk::<16>() else {
        return;
    };
    for state in [
        Expected::Ready,
        Expected::Announce,
        Expected::AnnounceOrPull,
        Expected::Pull([1; 16]),
        Expected::Reply([1; 16], body.len().saturating_sub(16)),
    ] {
        let Some((n, t)) = state.layout(header) else {
            continue;
        };
        if body.len() == n + t && state.accepts(&body[..n]) && t > 0 {
            let _ = core::str::from_utf8(&body[n..]).is_ok_and(valid);
        }
    }
});
