//! Phase 3 plan 03 M3, the viewer half: pad snapshots, their schedule, rumble
//! in with a ttl, and pointer-locked motion as a running total.
//!
//! Every test drives the real `crates/host` engine through a pinned-TLS session,
//! so the host's slot map, keep-alive expiry and rumble routing are its own
//! code. Only the driver edge is a recorder (`support::RecordingGamepads`), so
//! what a test asserts on is what a game would see.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_pairing::{HostIdentity, PairingKey};
use oyna_viewer::{
    Auth, ConnectRequest, GamepadState, MediaTransport, PadKind, PointerEvent, SessionHandle,
    SessionSink, ViewerRuntime,
};

/// A pinned-code host with a recording virtual-pad sink, and the key its
/// sessions use. The directory has to outlive the host, so it is returned too.
struct PinnedHost {
    /// Kept alive so the identity file outlives the host.
    _directory: tempfile::TempDir,
    host: support::Host,
    key: PairingKey,
}

async fn pinned_host() -> PinnedHost {
    let directory = tempfile::tempdir().expect("identity dir");
    let identity_path = directory.path().join("pairing.key");
    let identity = HostIdentity::load_or_create(&identity_path).expect("host identity");
    let key = identity.pairing_key().clone();
    drop(identity);
    let host = support::start_host(support::HostOptions {
        pinned_code: Some(identity_path.to_string_lossy().into_owned()),
        gamepads: true,
        ..support::HostOptions::default()
    })
    .await;
    PinnedHost {
        _directory: directory,
        host,
        key,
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

/// Polls until `predicate` holds, for state no sink callback reports.
async fn eventually(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Connects and waits for the capabilities document, which is where the host
/// says whether it injects pads.
async fn connect(host: &PinnedHost, sink: Arc<support::RecordingSink>) -> SessionHandle {
    let handle = ViewerRuntime::new()
        .connect(
            &request(host.host.port, host.key.clone()),
            Arc::clone(&sink) as Arc<dyn SessionSink>,
        )
        .await
        .expect("session");
    sink.wait_for("capabilities", |seen| seen.features.is_some())
        .await;
    handle
}

fn pressed(pad: u8, buttons: u32) -> GamepadState {
    GamepadState {
        buttons,
        ..GamepadState::neutral(pad)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pad_attaches_updates_and_detaches_on_the_host() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;

    let capability = handle
        .gamepad_capability()
        .expect("the host advertises gamepad");
    assert_eq!(capability.max_pads, 4);

    assert!(handle.attach_pad(0, PadKind::Xbox, "Xbox Wireless Controller"));
    eventually("the host to attach the pad", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event == "attach 0 0 Xbox Wireless Controller")
    })
    .await;

    // A change reaches the host as a full snapshot on the player slot.
    assert!(handle.update_pad(pressed(0, oyna_protocol::gamepad::PAD_A)));
    eventually("the host to apply the snapshot", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event.starts_with("update 0 0x1000 "))
    })
    .await;

    // The keep-alive repeats the state, so a lost release heals and the host
    // never expires the pad.
    let before = host
        .host
        .pad_events()
        .iter()
        .filter(|event| event.starts_with("update 0 "))
        .count();
    eventually("a keep-alive snapshot", || {
        host.host
            .pad_events()
            .iter()
            .filter(|event| event.starts_with("update 0 "))
            .count()
            > before
    })
    .await;

    assert!(handle.detach_pad(0));
    eventually("the host to detach the pad", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event == "detach 0")
    })
    .await;
    // A second detach has nothing to do.
    assert!(!handle.detach_pad(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_for_an_unattached_pad_is_refused() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;
    assert!(!handle.update_pad(pressed(3, oyna_protocol::gamepad::PAD_A)));
    assert!(!handle.detach_pad(3));
    assert!(
        host.host.pad_events().is_empty(),
        "nothing reached the host: {:?}",
        host.host.pad_events()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rumble_reaches_the_viewer_once_per_level_and_stops_on_a_stop() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;
    assert!(handle.attach_pad(0, PadKind::Xbox, "pad"));
    eventually("the host to attach the pad", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event == "attach 0 0 pad")
    })
    .await;

    // The game asks for rumble on the slot the viewer's pad owns.
    host.host.rumble(0, 40_000, 10_000);
    sink.wait_for("the rumble command", |seen| {
        seen.rumble.contains(&(0, 40_000, 10_000))
    })
    .await;

    // The host repeats a non-zero command every 100 ms with a fresh ttl. A
    // repeat of the same level must not re-drive the motors, so the shell sees
    // one command, not ten.
    tokio::time::sleep(Duration::from_millis(350)).await;
    let drives = sink
        .snapshot()
        .rumble
        .iter()
        .filter(|(_, low, high)| *low == 40_000 && *high == 10_000)
        .count();
    assert_eq!(
        drives, 1,
        "a repeat refreshes the ttl, it does not re-drive"
    );

    // The game stops the motors; the viewer passes the stop on.
    host.host.rumble(0, 0, 0);
    sink.wait_for("the motors to stop", |seen| {
        seen.rumble.contains(&(0, 0, 0))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn detaching_a_pad_stops_its_motors() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;
    assert!(handle.attach_pad(0, PadKind::Xbox, "pad"));
    eventually("the host to attach the pad", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event == "attach 0 0 pad")
    })
    .await;
    host.host.rumble(0, 30_000, 0);
    sink.wait_for("the rumble command", |seen| {
        seen.rumble.contains(&(0, 30_000, 0))
    })
    .await;
    assert!(handle.detach_pad(0));
    sink.wait_for("the motors to stop on detach", |seen| {
        seen.rumble.contains(&(0, 0, 0))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pointer_locked_motion_arrives_as_the_difference_of_the_totals() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;

    // Three moves: the host injects each delta, not the running total.
    for (dx, dy) in [(10i16, 0i16), (5, -3), (-20, 8)] {
        handle.send_pointer(PointerEvent::relative(dx, dy, 0));
    }
    eventually("the host to inject the motion", || {
        host.host
            .input_events()
            .iter()
            .filter(|event| event.starts_with("relative "))
            .count()
            >= 3
    })
    .await;
    let injected: Vec<String> = host
        .host
        .input_events()
        .into_iter()
        .filter(|event| event.starts_with("relative "))
        .collect();
    assert_eq!(
        injected,
        vec![
            "relative 0 10 0 0 0".to_owned(),
            "relative 0 5 -3 0 0".to_owned(),
            "relative 0 -20 8 0 0".to_owned(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sensitivity_scales_the_motion_the_host_injects() {
    // Phase 3 plan 07 M1: the multiplier is applied on the viewer, to the
    // totals, with the sub-pixel remainder carried.
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;

    assert_eq!(handle.pointer_sensitivity(), 1.0, "the default");
    handle.set_pointer_sensitivity(2.0);
    assert_eq!(handle.pointer_sensitivity(), 2.0);
    handle.send_pointer(PointerEvent::relative(10, -4, 0));
    eventually("the doubled motion", || {
        host.host
            .input_events()
            .iter()
            .any(|event| event == "relative 0 20 -8 0 0")
    })
    .await;

    // Half speed: one pixel twice is 0 px then 1 px, not 0 px twice.
    handle.set_pointer_sensitivity(0.5);
    handle.send_pointer(PointerEvent::relative(1, 0, 0));
    handle.send_pointer(PointerEvent::relative(1, 0, 0));
    eventually("the carried remainder", || {
        host.host
            .input_events()
            .iter()
            .any(|event| event == "relative 0 1 0 0 0")
    })
    .await;

    // A value outside the range is clamped rather than refused, so a shell
    // cannot leave the mouse dead.
    handle.set_pointer_sensitivity(0.0);
    assert_eq!(
        handle.pointer_sensitivity(),
        oyna_viewer::MIN_POINTER_SENSITIVITY
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_inside_pointer_lock_is_injected_even_without_motion() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;

    handle.send_pointer(PointerEvent::relative(4, 4, 0));
    handle.send_pointer(PointerEvent::relative(0, 0, 1));
    handle.send_pointer(PointerEvent::relative(0, 0, 0));
    eventually("the host to inject the click", || {
        let events = host.host.input_events();
        events.iter().any(|event| event == "relative 1 0 0 0 0")
            && events.iter().any(|event| event == "relative 0 0 0 0 0")
    })
    .await;
}

/// Phase 3 plan 03 (P3): a guest that joins as a controller plays and cannot
/// drive the desktop.
#[tokio::test(flavor = "multi_thread")]
async fn a_controller_only_guest_plays_and_cannot_touch_the_desktop() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let mut request = request(host.host.port, host.key.clone());
    request.controller_only = true;
    let handle = ViewerRuntime::new()
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("session");
    sink.wait_for("capabilities", |seen| seen.features.is_some())
        .await;

    // The pad works: the host injects it on a player slot.
    assert!(handle.attach_pad(0, PadKind::Xbox, "guest pad"));
    eventually("the host to attach the guest's pad", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event == "attach 0 0 guest pad")
    })
    .await;
    assert!(handle.update_pad(pressed(0, oyna_protocol::gamepad::PAD_A)));
    eventually("the host to apply the guest's snapshot", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event.starts_with("update 0 0x1000 "))
    })
    .await;

    // The desktop does not: a click, a key and a relative move are all refused.
    handle.send_pointer(PointerEvent::moved(100, 100));
    handle.send_pointer(PointerEvent::button(100, 100, 1, true));
    handle.send_pointer(PointerEvent::relative(30, 0, 0));
    handle.send_key(true, 0x61);
    // Give the host time to have applied them if it were going to.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let injected = host.host.input_events();
    assert!(
        injected.is_empty(),
        "a controller-only guest injected {injected:?}"
    );
}

/// Phase 3 plan 05 M1: a platform adapter hands over raw values and the shared
/// mapping produces the snapshot the host applies.
#[tokio::test(flavor = "multi_thread")]
async fn a_raw_report_reaches_the_host_through_the_shared_mapping() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;
    assert!(handle.attach_pad(0, PadKind::Xbox, "pad"));
    eventually("the host to attach the pad", || {
        host.host
            .pad_events()
            .iter()
            .any(|event| event == "attach 0 0 pad")
    })
    .await;

    // A pressed, left trigger half, left stick pushed right past the deadzone.
    let raw = oyna_viewer::RawPad {
        pad: 0,
        kind: PadKind::Xbox,
        buttons: oyna_protocol::gamepad::PAD_A,
        left_trigger: 0.5,
        right_trigger: 0.0,
        left_stick: (0.54, 0.0),
        right_stick: (0.0, 0.0),
    };
    assert!(handle.update_pad_raw(&raw));
    eventually("the host to apply the mapped snapshot", || {
        host.host.pad_events().iter().any(|event| {
            let fields: Vec<&str> = event.split(' ').collect();
            fields.first() == Some(&"update")
                && fields.get(1) == Some(&"0")
                && fields.get(2) == Some(&"0x1000")
        })
    })
    .await;
    let snapshot = host
        .host
        .pad_events()
        .into_iter()
        .find(|event| event.starts_with("update 0 0x1000 "))
        .expect("the mapped snapshot");
    let numbers: Vec<i32> = snapshot
        .split(' ')
        .skip(3)
        .map(|field| field.parse().expect("a number"))
        .collect();
    assert_eq!(numbers.len(), 6, "trigger, trigger, four stick axes");
    assert!(
        (numbers[0] - 32_100).abs() <= 1,
        "half a trigger is half the range, got {}",
        numbers[0]
    );
    assert_eq!(numbers[1], 0, "the right trigger is released");
    assert!(
        (numbers[2] - 16_384).abs() <= 2,
        "the stick past the deadzone is rescaled, got {}",
        numbers[2]
    );
    assert_eq!(numbers[3], 0);

    // A raw report for a pad that is not attached is refused, not sent.
    let mut other = raw;
    other.pad = 5;
    assert!(!handle.update_pad_raw(&other));
}
