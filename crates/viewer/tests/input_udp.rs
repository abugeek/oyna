//! Plan 10 M2, the viewer half: sequenced input over OYN2 UDP, redundancy, and
//! the OYN1 type 28 mirror.
//!
//! Every test drives the real `crates/host` engine through a pinned-TLS session,
//! because that is the only kind of session the host offers `udpInput` for (it
//! needs an authenticated OYN2 sender). `support::LossyInputRelay` terminates
//! the pinned TLS at a relay and opens a second pinned session to the host, so
//! it can sit on both UDP legs and drop, reorder, or freeze datagrams while the
//! viewer still authenticates the host identity it paired with.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_pairing::{HostIdentity, PairingKey};
use oyna_viewer::{
    Auth, ConnectRequest, InputMode, InputStats, MediaTransport, PointerEvent, SessionSink,
    ViewerRuntime,
};

/// A pinned-code host plus the identity file and key its sessions use.
struct PinnedHost {
    _directory: tempfile::TempDir,
    host: support::Host,
    key: PairingKey,
    identity_path: PathBuf,
}

async fn pinned_host() -> PinnedHost {
    let directory = tempfile::tempdir().expect("identity dir");
    let identity_path = directory.path().join("pairing.key");
    let identity = HostIdentity::load_or_create(&identity_path).expect("host identity");
    let key = identity.pairing_key().clone();
    drop(identity);
    let host = support::start_host(support::HostOptions {
        pinned_code: Some(identity_path.to_string_lossy().into_owned()),
        ..support::HostOptions::default()
    })
    .await;
    PinnedHost {
        _directory: directory,
        host,
        key,
        identity_path,
    }
}

/// Polls until `predicate` holds, for state no sink callback reports.
async fn eventually(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn request(port: u16, key: PairingKey) -> ConnectRequest {
    let mut request = ConnectRequest::new("127.0.0.1", port);
    request.auth = Auth::Pinned(key);
    request.media = MediaTransport::Udp;
    request.width = 640;
    request.height = 360;
    request.fps = 30;
    request
}

/// One key press/release pair and one click: four sequenced events.
fn click_at(index: u32) -> (u16, u16) {
    // Small deterministic positions inside the fake host's 1280x720 display.
    ((10 + index % 100) as u16, (20 + index % 50) as u16)
}

/// Sends 1,000 events (250 key pairs and 250 clicks), paced so the input queue
/// never overflows: the shell is allowed to drop, but this test is about the
/// network path.
async fn send_thousand(handle: &oyna_viewer::SessionHandle) -> Vec<String> {
    let mut expected = Vec::with_capacity(1_000);
    for index in 0..250u32 {
        let keysym = u32::from(b'a') + index % 26;
        let (x, y) = click_at(index);
        expected.push(format!("key true {keysym:#x}"));
        expected.push(format!("key false {keysym:#x}"));
        expected.push(format!("pointer 1 {x} {y}"));
        expected.push(format!("pointer 0 {x} {y}"));
        handle.send_key(true, keysym);
        handle.send_key(false, keysym);
        handle.send_pointer(PointerEvent::button(x, y, 1, true));
        handle.send_pointer(PointerEvent::button(x, y, 0, false));
        if index % 5 == 4 {
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    }
    expected
}

/// Waits until the host applied every event, then compares the whole run.
async fn assert_applied(host: &support::Host, expected: &[String]) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while host.input_events().len() < expected.len() {
        assert!(
            Instant::now() < deadline,
            "only {} of {} events reached the host: {:?}",
            host.input_events().len(),
            expected.len(),
            host.input_events()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        host.input_events(),
        expected,
        "every event lands exactly once and in order"
    );
    assert!(
        !host
            .input_events()
            .iter()
            .any(|event| event == "release_all"),
        "no gap ever expired"
    );
}

async fn await_ack(handle: &oyna_viewer::SessionHandle, highest: u32) -> InputStats {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let stats = handle.input_stats();
        if stats.acked == Some(highest) {
            return stats;
        }
        assert!(
            Instant::now() < deadline,
            "the ack never covered {highest}: {stats:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// 3 % loss, 1 % reordering on the uplink: still exactly once, in order.
#[tokio::test]
async fn three_percent_loss_and_reordering_lands_every_event_exactly_once() {
    run_loss_case(3, 1).await;
}

/// 10 % loss: the redundancy window repairs every event without a stuck key.
#[tokio::test]
async fn ten_percent_loss_lands_every_event_exactly_once() {
    run_loss_case(10, 1).await;
}

async fn run_loss_case(loss: u32, reorder: u32) {
    let host = pinned_host().await;
    let relay = support::LossyInputRelay::start(
        host.host.port,
        host.identity_path.clone(),
        loss,
        reorder,
        0,
    )
    .await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = ViewerRuntime::new()
        .connect(
            &request(relay.port, host.key.clone()),
            Arc::clone(&sink) as Arc<dyn SessionSink>,
        )
        .await
        .expect("the relay's pinned session is served");

    let collected = sink
        .wait_for("the udpInput capability", |seen| {
            seen.features
                .as_ref()
                .is_some_and(|features| features.udp_input.is_some())
        })
        .await;
    let capability = collected
        .features
        .and_then(|features| features.udp_input)
        .expect("udpInput");
    assert!(capability.is_usable());
    eventually("input on the sequenced UDP path", || {
        handle.input_stats().mode == InputMode::Udp
    })
    .await;

    let expected = send_thousand(&handle).await;
    assert_applied(&host.host, &expected).await;

    // The ack's highest contiguous sequence covers the last one; the sequence
    // space began at 0.
    let stats = await_ack(&handle, 999).await;
    assert_eq!(stats.sequenced, 1_000);
    assert_eq!(stats.datagrams, 1_000, "one datagram per event");
    assert_eq!(stats.malformed_acks, 0);
    assert_eq!(stats.dropped, 0, "the input queue never overflowed");
    assert_eq!(stats.pending, 0, "nothing is left unacknowledged");

    let dropped = relay
        .dropped_uplink
        .load(std::sync::atomic::Ordering::Relaxed);
    let reordered = relay.reordered.load(std::sync::atomic::Ordering::Relaxed);
    let forwarded = relay
        .forwarded_uplink
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        dropped > 0,
        "the {loss}% loss rig actually dropped datagrams"
    );
    assert!(
        reordered > 0,
        "the {reorder}% reorder rig actually reordered datagrams"
    );
    eprintln!(
        "loss {loss}% reorder {reorder}%: {} sequenced, {} applied, {} datagrams, \
         {dropped} dropped, {reordered} reordered, {forwarded} forwarded, \
         acked {:?}, mirrors {}",
        stats.sequenced,
        host.host.input_events().len(),
        stats.datagrams,
        stats.acked,
        stats.mirrors
    );

    handle.close();
    host.host.stop().await;
}

/// A host that does not offer `udpInput` keeps the old OYN1 path and never sees
/// a type 28 mirror.
#[tokio::test]
async fn a_host_without_udp_input_gets_the_tcp_path_and_no_mirror() {
    let host = support::start_host(support::HostOptions::default()).await;
    let sink = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.media = MediaTransport::Udp;
    let handle = ViewerRuntime::new()
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("a plain viewer connects");

    let collected = sink
        .wait_for("the capabilities document", |seen| seen.features.is_some())
        .await;
    assert!(
        collected
            .features
            .and_then(|features| features.udp_input)
            .is_none(),
        "a plain session has no authenticated uplink, so no udpInput"
    );

    handle.send_key(true, u32::from(b'x'));
    handle.send_key(false, u32::from(b'x'));
    handle.send_pointer(PointerEvent::moved(10, 20));
    handle.send_pointer(PointerEvent::button(10, 20, 1, true));
    handle.send_pointer(PointerEvent::button(10, 20, 0, false));
    eventually("the legacy packets at the host", || {
        host.input_events().len() >= 5
    })
    .await;
    let expected = vec![
        "key true 0x78".to_owned(),
        "key false 0x78".to_owned(),
        "pointer 0 10 20".to_owned(),
        "pointer 1 10 20".to_owned(),
        "pointer 0 10 20".to_owned(),
    ];
    assert_eq!(host.input_events(), expected);
    let stats = handle.input_stats();
    assert_eq!(stats.mode, InputMode::Tcp);
    assert_eq!(stats.sequenced, 0, "no sequence numbers were used");
    assert_eq!(stats.mirrors, 0, "nothing was mirrored on OYN1 type 28");
    assert_eq!(stats.datagrams, 0);

    handle.close();
    host.stop().await;
}

/// A frozen uplink delivers every event through the 40 ms mirror, and the
/// session then falls back to TCP-only input without losing a key.
#[tokio::test]
async fn a_frozen_uplink_delivers_through_the_mirror_and_falls_back() {
    let host = pinned_host().await;
    // 100 % loss in both directions: the input datagrams never arrive, and no
    // InputAck can reach the viewer to hide it.
    let relay =
        support::LossyInputRelay::start(host.host.port, host.identity_path.clone(), 100, 0, 100)
            .await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = ViewerRuntime::new()
        .connect(
            &request(relay.port, host.key.clone()),
            Arc::clone(&sink) as Arc<dyn SessionSink>,
        )
        .await
        .expect("connect");

    sink.wait_for("the udpInput capability", |seen| {
        seen.features
            .as_ref()
            .is_some_and(|features| features.udp_input.is_some())
    })
    .await;
    eventually("input on the sequenced UDP path", || {
        handle.input_stats().mode == InputMode::Udp
    })
    .await;

    let mut expected = Vec::new();
    for index in 0..20u32 {
        let keysym = u32::from(b'A') + index;
        let (x, y) = click_at(index);
        expected.push(format!("key true {keysym:#x}"));
        expected.push(format!("pointer 1 {x} {y}"));
        expected.push(format!("pointer 0 {x} {y}"));
    }
    let started = Instant::now();
    for index in 0..20u32 {
        let keysym = u32::from(b'A') + index;
        let (x, y) = click_at(index);
        handle.send_key(true, keysym);
        handle.send_pointer(PointerEvent::button(x, y, 1, true));
        handle.send_pointer(PointerEvent::button(x, y, 0, false));
    }
    // Everything must arrive through the mirror, well before the 300 ms
    // fallback could be what saved it.
    assert_applied(&host.host, &expected).await;
    let mirrored = started.elapsed();
    assert!(
        mirrored < Duration::from_millis(250),
        "the mirror policy delivered in {mirrored:?}"
    );
    let stats = handle.input_stats();
    assert!(
        stats.mirrors >= 60,
        "every event was mirrored: {}",
        stats.mirrors
    );
    assert_eq!(stats.dropped, 0);

    // No ack can arrive, so input is given up and the session stays usable on
    // the legacy path.
    eventually("input to fall back to TCP", || {
        handle.input_stats().mode == InputMode::UdpGivenUp
    })
    .await;
    handle.send_key(true, u32::from(b'z'));
    handle.send_key(false, u32::from(b'z'));
    expected.push("key true 0x7a".to_owned());
    expected.push("key false 0x7a".to_owned());
    assert_applied(&host.host, &expected).await;
    eprintln!(
        "frozen uplink: {} mirrored within {mirrored:?}, mode {:?}, {} dropped downlink",
        stats.mirrors,
        handle.input_stats().mode,
        relay
            .dropped_downlink
            .load(std::sync::atomic::Ordering::Relaxed)
    );

    handle.close();
    host.host.stop().await;
}
