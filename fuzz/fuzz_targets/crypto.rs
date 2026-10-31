#![no_main]

use libfuzzer_sys::fuzz_target;
use oyna_transport::{MediaCipher, ReplayWindow};
use std::sync::OnceLock;

static CIPHER: OnceLock<MediaCipher> = OnceLock::new();

fuzz_target!(|data: &[u8]| {
    let cipher = CIPHER.get_or_init(|| {
        MediaCipher::from_token(&[0x42; 32]).expect("fixed token is a valid AES-256-GCM key")
    });
    // Authenticated open must reject malformed/tampered datagrams without
    // panicking. Feed every successful counter through the replay window too.
    if let Ok((counter, _plaintext)) = cipher.open(7, data) {
        let mut replay = ReplayWindow::default();
        let _ = replay.accept(counter);
    }
});
