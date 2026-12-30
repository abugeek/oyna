//! A viewer against the real host engine, over the wire, with no display.
//!
//! `crates/host`'s engine, admission, session loop, framing, capabilities and
//! OYN2 sender are the production code; only the operating-system backends are
//! fake (see `support`). This is the check that a Mac host or the Windows host
//! would serve this viewer unchanged: assert the bytes a viewer actually
//! receives — a keyframe's Annex-B access unit, an Opus packet, a pong — and
//! that the viewer's control messages reach the host.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_transport::codec::Codec;
use oyna_viewer::{
    AudioEncoding, CloseReason, CodecRequest, ConnectRequest, MediaTransport, PointerEvent,
    ViewerRuntime,
};

/// Polls until `predicate` holds, for state the sink does not observe.
async fn eventually<F>(what: &str, mut predicate: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_plain_viewer_receives_video_and_can_control() {
    let host = support::start_host(support::HostOptions {
        clipboard: "from the host".to_owned(),
        ..support::HostOptions::default()
    })
    .await;
    let sink = Arc::new(support::RecordingSink::default());
    let runtime = ViewerRuntime::new();

    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.width = 640;
    request.height = 360;
    request.fps = 30;
    request.bitrate_kbps = 4_000;

    let handle = runtime
        .connect(
            &request,
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("the host accepts a plain viewer");

    // The acknowledgement, before any frame callback.
    assert_eq!(handle.info().codec, Codec::H264);
    assert_eq!((handle.info().width, handle.info().height), (640, 360));
    assert_eq!(handle.info().fps, 30);
    assert_eq!(handle.info().media, MediaTransport::Tcp);
    assert!(!handle.info().encrypted);
    assert_eq!(handle.info().transport_name(), "tcp");
    assert_eq!(
        sink.snapshot().info,
        Some(handle.info()),
        "on_info ran before connect returned"
    );

    // Video: a keyframe arrives whose bytes are the clip's, unchanged, and the
    // presentation times only grow.
    let collected = sink
        .wait_for("five video access units", |seen| seen.video.len() >= 5)
        .await;
    let keyframe = collected
        .video
        .iter()
        .find(|frame| frame.keyframe)
        .expect("a keyframe arrived");
    assert_eq!(
        keyframe.data,
        support::clip()[0].data,
        "the engine forwarded the clip's Annex-B bytes verbatim"
    );
    assert!(
        keyframe.data.starts_with(&[0, 0, 0, 1]),
        "Annex-B start code"
    );
    let pts: Vec<u64> = collected.video.iter().map(|frame| frame.pts_us).collect();
    assert!(
        pts.windows(2).all(|pair| pair[0] < pair[1]),
        "PTS must be monotonic: {pts:?}"
    );
    // The clip loops key, delta, delta. A session-start IDR may add one
    // keyframe, so assert the shape rather than an exact sequence.
    let pattern: Vec<bool> = collected
        .video
        .iter()
        .take(5)
        .map(|frame| frame.keyframe)
        .collect();
    assert!(
        pattern[0],
        "the first frame must be a keyframe: {pattern:?}"
    );
    assert!(
        pattern.iter().any(|keyframe| !keyframe),
        "the clip's delta frames must stay non-keyframes: {pattern:?}"
    );
    assert!(
        pattern.iter().filter(|keyframe| **keyframe).count() >= 2,
        "the clip's key frames must arrive: {pattern:?}"
    );

    // The capabilities document: capability-gated features are typed.
    let collected = sink
        .wait_for("the host capabilities", |seen| seen.features.is_some())
        .await;
    let features = collected.features.expect("capabilities");
    assert!(features.clipboard, "both hosts offer the text clipboard");
    assert!(features.heartbeat);
    assert!(!features.audio, "this host has no audio source");
    assert_eq!(
        features
            .displays
            .first()
            .map(|display| (display.width, display.height)),
        Some((1280, 720))
    );
    assert!(
        features.wake.is_none(),
        "a plain viewer never learns the host's MAC address"
    );

    // Ping/pong: the clock task's first ping completes immediately.
    eventually("a pong with round-trip timing", || {
        handle.metrics().pongs > 0
    })
    .await;

    // Input reaches the host's injector with the viewer's coordinates.
    handle.send_pointer(PointerEvent::moved(10, 20));
    handle.send_key(true, u32::from(b'a'));
    handle.send_key(false, u32::from(b'a'));
    eventually("pointer and key events at the host", || {
        let events = host.input_events();
        events.iter().any(|event| event == "pointer 0 10 20")
            && events.iter().any(|event| event == "key true 0x61")
            && events.iter().any(|event| event == "key false 0x61")
    })
    .await;

    // Control 1 and control 2 reach the encoder.
    handle.request_keyframe();
    eventually("a keyframe request at the encoder", || {
        host.state
            .keyframes
            .load(std::sync::atomic::Ordering::Relaxed)
            >= 1
    })
    .await;
    handle.set_bitrate(3_000);
    eventually("a new bitrate at the encoder", || {
        host.state
            .bitrate_bps
            .load(std::sync::atomic::Ordering::Relaxed)
            == 3_000_000
    })
    .await;

    // Clipboard both ways: a read returns the host's text, a write replaces it,
    // and something over the wire limit is refused before it is sent.
    handle.request_clipboard();
    let collected = sink
        .wait_for("the host clipboard", |seen| !seen.clipboard.is_empty())
        .await;
    assert_eq!(
        collected.clipboard.last().map(String::as_str),
        Some("from the host")
    );
    let oversized = "a".repeat(oyna_protocol::CLIPBOARD_LIMIT + 1);
    assert!(handle.send_clipboard(&oversized).is_err());
    assert!(handle.send_clipboard("from the viewer").is_ok());
    eventually("the host clipboard to change", || {
        host.clipboard_text() == "from the viewer"
    })
    .await;

    // A picture both ways: it lands on the host as it was sent, and a read
    // brings it back when there is no text.
    let picture = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x02\0\0\0\x03".to_vec();
    assert!(handle.clipboard_pictures_offered());
    assert!(handle.send_clipboard_picture(b"not a picture").is_err());
    assert!(handle.send_clipboard_picture(&picture).is_ok());
    eventually("the host clipboard to hold the picture", || {
        host.clipboard_picture().as_deref() == Some(picture.as_slice())
    })
    .await;
    handle.request_clipboard();
    let collected = sink
        .wait_for("the host's picture", |seen| {
            !seen.clipboard_pictures.is_empty()
        })
        .await;
    assert_eq!(collected.clipboard_pictures, vec![(picture, false)]);

    // Closing tells the shell once, cleanly.
    handle.close();
    let collected = sink
        .wait_for("the close callback", |seen| seen.closed.is_some())
        .await;
    assert_eq!(collected.closed, Some(CloseReason::Closed));
    assert!(handle.is_closed());

    host.stop().await;
}

#[tokio::test]
async fn audio_is_negotiated_with_control_21() {
    let host = support::start_host(support::HostOptions {
        audio: true,
        ..support::HostOptions::default()
    })
    .await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = ViewerRuntime::new()
        .connect(
            &ConnectRequest::new("127.0.0.1", host.port),
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("connect");

    // The host advertises Opus because its audio backend encodes it.
    sink.wait_for("capabilities offering Opus", |seen| {
        seen.features
            .as_ref()
            .is_some_and(oyna_viewer::HostFeatures::supports_opus)
    })
    .await;

    // Opus: one callback per length-prefixed frame, with the OYN1 header's
    // rate, channel count and samples-per-frame.
    handle.set_audio(true, true);
    let collected = sink
        .wait_for("an Opus packet", |seen| {
            seen.audio
                .iter()
                .filter(|packet| packet.encoding == AudioEncoding::Opus)
                .count()
                >= 2
        })
        .await;
    let opus: Vec<_> = collected
        .audio
        .iter()
        .filter(|packet| packet.encoding == AudioEncoding::Opus)
        .collect();
    assert_eq!(opus[0].sample_rate, 48_000);
    assert_eq!(opus[0].channels, 2);
    assert_eq!(opus[0].samples_per_frame, 960);
    assert_eq!(opus[0].data, support::OPUS_FRAMES[0]);
    assert_eq!(
        opus[1].data,
        support::OPUS_FRAMES[1],
        "the second length-prefixed frame follows"
    );

    // PCM: one callback with the whole body, which is 20 ms of 48 kHz stereo.
    handle.set_audio(true, false);
    let collected = sink
        .wait_for("a PCM packet", |seen| {
            seen.audio
                .iter()
                .any(|packet| packet.encoding == AudioEncoding::Pcm)
        })
        .await;
    let pcm = collected
        .audio
        .iter()
        .find(|packet| packet.encoding == AudioEncoding::Pcm)
        .expect("PCM");
    assert_eq!(pcm.sample_rate, 48_000);
    assert_eq!(pcm.channels, 2);
    assert_eq!(pcm.data.len(), 960 * 2 * 2, "960 frames, two channels, i16");

    // Muting stops the stream; nothing new arrives after the switch settles.
    handle.set_audio(false, false);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let before = sink.snapshot().audio.len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        sink.snapshot().audio.len(),
        before,
        "a muted host must stop sending audio"
    );

    handle.close();
    host.stop().await;
}

#[tokio::test]
async fn oyn2_video_uses_the_media_socket() {
    let host = support::start_host(support::HostOptions::default()).await;
    let sink = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.media = MediaTransport::Udp;
    request.width = 1280;
    request.height = 720;
    request.fps = 60;

    let handle = ViewerRuntime::new()
        .connect(
            &request,
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("connect with OYN2");

    assert_eq!(handle.info().media, MediaTransport::Udp);
    assert_eq!(handle.info().transport_name(), "udp");
    assert_ne!(
        handle.info().udp_source_port,
        0,
        "the host's sender port is in the acknowledgement"
    );

    let collected = sink
        .wait_for("five OYN2 access units", |seen| seen.video.len() >= 5)
        .await;
    let keyframe = collected
        .video
        .iter()
        .find(|frame| frame.keyframe)
        .expect("an OYN2 keyframe arrived");
    assert_eq!(keyframe.data, support::clip()[0].data);
    let pts: Vec<u64> = collected.video.iter().map(|frame| frame.pts_us).collect();
    assert!(
        pts.windows(2).all(|pair| pair[0] < pair[1]),
        "the reorderer emits PTS in order: {pts:?}"
    );

    // Timing samples are matched against frame receipts only on OYN2, so a
    // non-zero encode time proves the host's `timing` packet reached the
    // metrics after its frame.
    eventually("a matched timing sample", || {
        handle.metrics().encode_ms > 0.0
    })
    .await;

    handle.close();
    host.stop().await;
}

#[tokio::test]
async fn a_rejected_codec_falls_back_to_h264() {
    let host = support::start_host(support::HostOptions::default()).await;
    let sink = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    // The fake host encodes H.264 only, so this hello is answered
    // `unsupported` and the ladder must retry with H.264.
    request.codec = CodecRequest::Single(Codec::Hevc);

    let handle = ViewerRuntime::new()
        .connect(
            &request,
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("the fallback finds H.264");
    assert_eq!(handle.info().codec, Codec::H264);
    sink.wait_for("a frame after the codec fallback", |seen| {
        seen.video.iter().any(|frame| frame.keyframe)
    })
    .await;

    handle.close();
    host.stop().await;
}

#[tokio::test]
async fn preconnect_disabled_on_battery_power() {
    let host = support::start_host(support::HostOptions::default()).await;
    let request = ConnectRequest::new("127.0.0.1", host.port);
    let runtime = ViewerRuntime::new().with_isolated_preconnect_pool();

    // When running on battery power, pre-connect must decline speculation to save battery
    let _guard = oyna_viewer::set_test_battery_override(true);
    let preconnected = runtime
        .pre_connect(&request)
        .await
        .expect("pre_connect call");
    assert!(!preconnected, "pre-connect must be refused when on battery");

    host.stop().await;
}

#[tokio::test]
async fn preconnect_warms_encoder_and_activates_on_connect() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let host = support::start_host(support::HostOptions::default()).await;
    let sink = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.width = 640;
    request.height = 360;
    request.fps = 30;

    let runtime = ViewerRuntime::new().with_isolated_preconnect_pool();

    // 1. Speculative hover: starts pre-connect on mains power
    let preconnected = runtime
        .pre_connect(&request)
        .await
        .expect("pre_connect call");
    assert!(preconnected, "pre-connect must succeed on mains power");

    // 2. User clicks connect within 3s: reuses pre-connected session & activates it
    let handle = runtime
        .connect(
            &request,
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("connect succeeds using pre-connected session");

    // The keyframe flushed from the warm encoder reaches the sink promptly
    sink.wait_for("warmed keyframe after activation", |seen| {
        seen.video.iter().any(|frame| frame.keyframe)
    })
    .await;

    handle.close();
    host.stop().await;
}

#[tokio::test]
async fn preconnect_click_claims_the_only_socket_during_handshake() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let host = support::start_host(support::HostOptions::default()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let request = ConnectRequest::new("127.0.0.1", listener.local_addr().unwrap().port());
    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let warm = tokio::spawn(viewer.pre_connect(&request));
    let (mut downstream, _) = listener.accept().await.unwrap();
    drop(listener); // A cold redial cannot work.

    let sink = Arc::new(support::RecordingSink::default());
    let click = viewer.connect(&request, sink.clone());
    tokio::pin!(click);
    tokio::select! {
        biased;
        result = &mut click => panic!("connect finished before the ACK: {:?}", result.err()),
        () = tokio::task::yield_now() => {}
    }
    // A pointer exit after the click cannot cancel the foreground's socket.
    viewer.cancel_pre_connect();
    let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", host.port))
        .await
        .unwrap();
    let proxy =
        tokio::spawn(
            async move { tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await },
        );
    let handle = click.await.expect("adopt the pending standby");
    assert!(warm.await.unwrap().unwrap());
    sink.wait_for("first keyframe on the original socket", |seen| {
        seen.video.iter().any(|frame| frame.keyframe)
    })
    .await;
    handle.close();
    proxy.abort();
    host.stop().await;
}

#[tokio::test]
async fn preconnect_stalled_handshake_gives_way_to_a_cold_dial() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let request = ConnectRequest::new("127.0.0.1", listener.local_addr().unwrap().port());
    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let warm = tokio::spawn(viewer.pre_connect(&request));
    let (_stalled, _) = listener.accept().await.unwrap();
    let click = viewer.connect(&request, Arc::new(support::RecordingSink::default()));
    tokio::pin!(click);
    tokio::select! {
        _ = &mut click => panic!("no host has answered yet"),
        result = listener.accept() => { result.unwrap(); }
        () = tokio::time::sleep(Duration::from_secs(1)) => panic!("stuck behind standby"),
    }
    assert!(
        !tokio::time::timeout(Duration::from_secs(1), warm)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    );
}

#[tokio::test]
async fn preconnect_abandoned_click_closes_the_claimed_handshake() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let request = ConnectRequest::new("127.0.0.1", listener.local_addr().unwrap().port());
    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let warm = tokio::spawn(viewer.pre_connect(&request));
    let (_stalled, _) = listener.accept().await.unwrap();
    {
        let click = viewer.connect(&request, Arc::new(support::RecordingSink::default()));
        tokio::select! {
            biased;
            _ = click => panic!("no ACK yet"),
            () = tokio::task::yield_now() => {}
        }
    }
    assert!(
        !tokio::time::timeout(Duration::from_secs(1), warm)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    );
}

#[tokio::test]
async fn preconnect_pending_handshake_cannot_bypass_device_auth() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut request = ConnectRequest::new("127.0.0.1", listener.local_addr().unwrap().port());
    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let warm = tokio::spawn(viewer.pre_connect(&request));
    let (_stalled, _) = listener.accept().await.unwrap();
    request.auth = oyna_viewer::Auth::Device;
    assert!(matches!(
        viewer
            .connect(&request, Arc::new(support::RecordingSink::default()))
            .await,
        Err(oyna_viewer::ViewerError::NoIdentity { .. })
    ));
    assert!(!warm.await.unwrap().unwrap());
}

#[tokio::test]
async fn preconnect_cancels_cleanly_on_demand() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let host = support::start_host(support::HostOptions::default()).await;
    let request = ConnectRequest::new("127.0.0.1", host.port);
    let runtime = ViewerRuntime::new().with_isolated_preconnect_pool();

    let preconnected = runtime
        .pre_connect(&request)
        .await
        .expect("pre_connect call");
    assert!(preconnected);

    // Cancel pre-connection (e.g. mouse left device card)
    runtime.cancel_pre_connect();

    host.stop().await;
}

#[tokio::test]
async fn preconnect_can_be_cancelled_before_poll_and_during_handshake() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let request = ConnectRequest::new("127.0.0.1", listener.local_addr().unwrap().port());
    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let pending = viewer.pre_connect(&request);
    viewer.cancel_pre_connect();
    assert!(!pending.await.unwrap());

    let task = tokio::spawn(viewer.pre_connect(&request));
    let (_socket, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    viewer.cancel_pre_connect();
    let warmed = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!warmed);
}

#[tokio::test]
async fn preconnect_cannot_bypass_a_change_to_device_auth() {
    let _guard = oyna_viewer::set_test_battery_override(false);
    let host = support::start_host(support::HostOptions::default()).await;
    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    assert!(viewer.pre_connect(&request).await.unwrap());
    request.auth = oyna_viewer::Auth::Device;
    let sink = Arc::new(support::RecordingSink::default());
    assert!(matches!(
        viewer.connect(&request, sink).await,
        Err(oyna_viewer::ViewerError::NoIdentity { .. })
    ));
    host.stop().await;
}

#[tokio::test]
async fn pause_and_resume_stream_toggles_video_transmission() {
    let host = support::start_host(support::HostOptions::default()).await;
    let sink = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.width = 640;
    request.height = 360;
    request.fps = 30;

    let runtime = ViewerRuntime::new();
    let handle = runtime
        .connect(
            &request,
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("connect succeeds");

    assert!(!handle.is_paused(), "session begins unpaused");

    // Wait for at least 3 frames to arrive
    sink.wait_for("initial video frames", |seen| seen.video.len() >= 3)
        .await;

    // Pause the stream
    handle.set_paused(true);
    assert!(handle.is_paused(), "handle reflects paused state");

    // Give time for control message to reach host and pause transmission
    tokio::time::sleep(Duration::from_millis(150)).await;
    let count_while_paused = sink.snapshot().video.len();

    // Sleep an additional interval: during pause, no new frames should be produced
    tokio::time::sleep(Duration::from_millis(200)).await;
    let count_after_wait = sink.snapshot().video.len();
    assert_eq!(
        count_while_paused, count_after_wait,
        "host must not transmit video frames while paused"
    );

    // Resume the stream
    handle.set_paused(false);
    assert!(!handle.is_paused(), "handle reflects resumed state");

    // Host should resume and emit a forced keyframe
    sink.wait_for("frames after resume", |seen| {
        seen.video.len() > count_while_paused
    })
    .await;

    let resumed_frames = &sink.snapshot().video[count_while_paused..];
    assert!(
        resumed_frames.iter().any(|f| f.keyframe),
        "resuming must deliver a fresh keyframe"
    );

    handle.close();
    host.stop().await;
}
