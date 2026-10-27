#![no_main]

use libfuzzer_sys::fuzz_target;
use orchardpane_rfb_protocol::decoder::FrameDecoder;
use tokio::io::AsyncReadExt;

fuzz_target!(|data: &[u8]| {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    runtime.block_on(async {
        let mut decoder = FrameDecoder::new(64, 48);
        let mut cursor = std::io::Cursor::new(data);

        // FramebufferUpdate header: msg_type, padding, rect count.
        let Ok(_msg_type) = cursor.read_u8().await else {
            return;
        };
        let Ok(_padding) = cursor.read_u8().await else {
            return;
        };
        let Ok(rect_count) = cursor.read_u16().await else {
            return;
        };

        // Cap the loop so a small input that claims 65_535 rectangles does not
        // spend the whole budget on failing header reads.
        for _ in 0..rect_count.min(64) {
            let Ok(x) = cursor.read_u16().await else {
                return;
            };
            let Ok(y) = cursor.read_u16().await else {
                return;
            };
            let Ok(width) = cursor.read_u16().await else {
                return;
            };
            let Ok(height) = cursor.read_u16().await else {
                return;
            };
            let Ok(encoding) = cursor.read_i32().await else {
                return;
            };
            if decoder
                .decode_rect(&mut cursor, x, y, width, height, encoding)
                .await
                .is_err()
            {
                return;
            }
        }
    });
});
