//! Opt-in, paired loopback test using the same viewer and file-backed test
//! identity as LiveStartupTests. This endpoint is encoded video, not display.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_host_macos::keystore::{KeyStoreChoice, open_runtime};
use oyna_viewer::{AccessUnit, Auth, ConnectRequest, MediaTransport, SessionSink, ViewerRuntime};
use tokio::sync::mpsc;

struct Pictures(mpsc::Sender<Instant>);

impl SessionSink for Pictures {
    fn on_video(&self, frame: AccessUnit<'_>) {
        if frame.keyframe && !frame.data.is_empty() {
            let _ = self.0.try_send(Instant::now());
        }
    }
}

#[tokio::test]
#[ignore = "requires a paired loopback test host and disposable file-backed viewer"]
async fn paired_first_keyframe() {
    let env = |name| std::env::var(name).expect("set the rig environment");
    assert_eq!(env("OYNA_FILE_KEYSTORE"), "1");
    let dir = PathBuf::from(env("OYNA_RIG_DEVICE_DIR"));
    assert!(dir.join("identity.sealed").is_file());
    let port = env("OYNA_RIG_PORT").parse().unwrap();
    let (device, _) = open_runtime(&dir, "Startup test", KeyStoreChoice::File).unwrap();
    let viewer = ViewerRuntime::with_device(Arc::new(device)).with_isolated_preconnect_pool();
    let mut request = ConnectRequest::new("127.0.0.1", port);
    request.auth = Auth::Device;
    request.width = 1280;
    request.height = 720;
    request.fps = 30;
    request.media = if std::env::var("OYNA_RIG_UDP").as_deref() == Ok("1") {
        MediaTransport::Udp
    } else {
        MediaTransport::Tcp
    };

    // Only this test process simulates mains power. Interleave conditions
    // so a change in machine load doesn't affect just one of the series.
    let _guard = oyna_viewer::set_test_battery_override(false);
    for trial in 1..=20 {
        for warm_ms in [0, 500] {
            let mut standby = None;
            if warm_ms != 0 {
                standby = Some(tokio::spawn(viewer.pre_connect(&request)));
                tokio::time::sleep(Duration::from_millis(warm_ms)).await;
            }
            let (tx, mut rx) = mpsc::channel(1);
            let sink = Arc::new(Pictures(tx));
            let start = Instant::now();
            let session = viewer.connect(&request, sink).await.expect("open viewer");
            assert!(session.info().encrypted);
            assert_eq!(session.info().media, request.media);
            let received = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("first keyframe timed out")
                .expect("viewer closed");
            session.close();
            if let Some(standby) = standby {
                assert!(standby.await.unwrap().unwrap(), "standby cancelled");
            }
            println!(
                "oyna_rig_delivery trial={trial} warm_ms={warm_ms} media={:?} first_idr_us={}",
                request.media,
                received.duration_since(start).as_micros()
            );
        }
    }
}
