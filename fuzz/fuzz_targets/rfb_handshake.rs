#![no_main]

use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use orchardpane_rfb_protocol::server::{
    run_client_session_for_fuzz, HostAuthMode, HostConfig,
};
use orchardpane_rfb_protocol::{fuzz_client_handshake, Credentials};
use tokio::io::AsyncWriteExt;

fuzz_target!(|data: &[u8]| {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    runtime.block_on(async {
        fuzz_server_handshake(data).await;
        fuzz_viewer_handshake(data).await;
    });
});

/// The host side receives arbitrary bytes from a prospective guest.
async fn fuzz_server_handshake(data: &[u8]) {
    let config = HostConfig {
        bind_addr: "127.0.0.1".to_string(),
        port: 0,
        auth_mode: if data.first().is_some_and(|byte| byte & 0x01 != 0) {
            HostAuthMode::Pin("123456".to_string())
        } else {
            HostAuthMode::None
        },
        name: "rfb-handshake-fuzz".to_string(),
        width: 64,
        height: 48,
        default_view_only: false,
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
}

/// The viewer side reads a banner, security list and `ServerInit` from a fake
/// hostile host.
async fn fuzz_viewer_handshake(data: &[u8]) {
    let creds = Credentials {
        username: Some("fuzz".to_string()),
        password: "fuzz".to_string(),
    };
    let (viewer, peer) = tokio::io::duplex(64 * 1024);
    let (mut peer_read, mut peer_write) = tokio::io::split(peer);
    let input = data.to_vec();
    let writer = tokio::spawn(async move {
        let _ = peer_write.write_all(&input).await;
        let _ = peer_write.shutdown().await;
    });
    let drain = tokio::spawn(async move {
        let mut sink = tokio::io::sink();
        let _ = tokio::io::copy(&mut peer_read, &mut sink).await;
    });

    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        fuzz_client_handshake(viewer, &creds, Duration::from_secs(2)),
    )
    .await;

    writer.abort();
    drain.abort();
}
