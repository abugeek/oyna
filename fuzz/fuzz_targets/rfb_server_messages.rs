#![no_main]

use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use orchardpane_rfb_protocol::server::{
    run_client_session_for_fuzz, HostAuthMode, HostConfig,
};
use tokio::io::AsyncWriteExt;

fuzz_target!(|data: &[u8]| {
    // A current-thread runtime keeps the target deterministic and single-core.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    runtime.block_on(async {
        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 0,
            auth_mode: get_auth_mode(data),
            name: "rfb-fuzz".to_string(),
            width: 64,
            height: 48,
            default_view_only: data.first().is_some_and(|byte| byte & 0x02 != 0),
        };

        let (client, server) = tokio::io::duplex(64 * 1024);
        let mut session = tokio::spawn(run_client_session_for_fuzz(
            server,
            config,
            Duration::from_secs(2),
            None,
        ));
        let (mut read_half, mut write_half) = tokio::io::split(client);
        let input = data.to_vec();
        let writer = tokio::spawn(async move {
            let _ = write_half.write_all(&input).await;
            let _ = write_half.shutdown().await;
        });
        let drain = tokio::spawn(async move {
            let mut sink = tokio::io::sink();
            let _ = tokio::io::copy(&mut read_half, &mut sink).await;
        });

        if tokio::time::timeout(Duration::from_secs(5), &mut session)
            .await
            .is_err()
        {
            session.abort();
        }
        writer.abort();
        drain.abort();
    });
});

fn get_auth_mode(data: &[u8]) -> HostAuthMode {
    if data.first().is_some_and(|byte| byte & 0x01 != 0) {
        // Exercises the VNC challenge/response parser. Random input cannot
        // produce the DES response, so this mostly covers the failure path.
        HostAuthMode::Pin("123456".to_string())
    } else {
        HostAuthMode::None
    }
}
