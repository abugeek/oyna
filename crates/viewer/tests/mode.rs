//! Phase 3 plan 02 M4, the viewer's `ControllerConnected` source.
//!
//! Every test drives the real `crates/host` engine through a pinned-TLS session,
//! so the host's own rule table, its confirmation and its ten-second clock are
//! its own code. What a test asserts on is what the shell would be told.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use oyna_pairing::{HostIdentity, PairingKey};
use oyna_viewer::{
    Auth, ConnectRequest, MediaTransport, ModeSource, PadKind, SessionHandle, SessionMode,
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

/// Connects and waits for the capabilities document, which is where the host
/// says whether it offers game mode.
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

#[tokio::test(flavor = "multi_thread")]
async fn the_first_pad_turns_the_session_into_game_mode() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;

    assert!(
        handle.game_capability().is_some(),
        "a host with a pad sink offers game mode"
    );
    assert_eq!(
        handle.mode(),
        SessionMode::Desk,
        "a session starts at the desk"
    );
    assert!(!handle.mode_pinned());

    assert!(handle.attach_pad(0, PadKind::Xbox, "Xbox Wireless Controller"));
    let seen = sink
        .wait_for("the host to confirm game mode", |seen| {
            seen.modes
                .contains(&(SessionMode::Game, ModeSource::ControllerConnected))
        })
        .await;
    assert_eq!(
        seen.modes,
        vec![(SessionMode::Game, ModeSource::ControllerConnected)],
        "one confirmation, from the pad"
    );
    assert_eq!(handle.mode(), SessionMode::Game);
    assert!(!handle.mode_pinned(), "an automatic source does not pin");

    // A second pad is not a second source: the mode must not flap.
    assert!(handle.attach_pad(1, PadKind::Xbox, "Xbox Wireless Controller"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sink.snapshot().modes.len(),
        1,
        "a second pad changes nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_pad_leaving_waits_ten_seconds_before_the_desk() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;

    assert!(handle.attach_pad(0, PadKind::Xbox, "Xbox Wireless Controller"));
    sink.wait_for("game mode", |seen| {
        seen.modes
            .contains(&(SessionMode::Game, ModeSource::ControllerConnected))
    })
    .await;

    assert!(handle.detach_pad(0));
    // The source leaving does not move the mode: a controller that reconnects
    // after a battery change must not flap the session.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(handle.mode(), SessionMode::Game, "not yet");
    assert_eq!(sink.snapshot().modes.len(), 1, "no confirmation yet");

    // The host's own ten-second clock is what ends it, and it says so with
    // `Auto` so the viewer is not left pinned.
    sink.wait_for_within(
        "the desk after ten seconds",
        Duration::from_secs(20),
        |seen| seen.modes.contains(&(SessionMode::Desk, ModeSource::Auto)),
    )
    .await;
    assert_eq!(handle.mode(), SessionMode::Desk);
    assert!(!handle.mode_pinned(), "an automatic leave does not pin");

    // And the next pad enters game mode again, which is what a pin would have
    // broken.
    assert!(handle.attach_pad(0, PadKind::Xbox, "Xbox Wireless Controller"));
    sink.wait_for("game mode again", |seen| {
        seen.modes
            .iter()
            .filter(|(mode, _)| *mode == SessionMode::Game)
            .count()
            == 2
    })
    .await;
    assert_eq!(handle.mode(), SessionMode::Game);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_choice_pins_the_mode_until_auto() {
    let host = pinned_host().await;
    let sink = Arc::new(support::RecordingSink::default());
    let handle = connect(&host, Arc::clone(&sink)).await;

    assert!(handle.attach_pad(0, PadKind::Xbox, "Xbox Wireless Controller"));
    sink.wait_for("game mode", |seen| {
        seen.modes
            .contains(&(SessionMode::Game, ModeSource::ControllerConnected))
    })
    .await;

    // A person picks the desk while the pad is still attached.
    assert!(handle.set_mode(SessionMode::Desk));
    sink.wait_for("the desk", |seen| {
        seen.modes
            .contains(&(SessionMode::Desk, ModeSource::Manual))
    })
    .await;
    assert_eq!(handle.mode(), SessionMode::Desk);
    assert!(handle.mode_pinned());

    // The pad is still there, so the automatic source keeps saying game mode;
    // the pin is what makes it a no-op.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(handle.mode(), SessionMode::Desk, "the pin holds");

    // "Auto" hands it back, and the pad is still attached, so game mode.
    assert!(handle.clear_mode_pin());
    sink.wait_for("game mode after auto", |seen| {
        seen.modes
            .iter()
            .filter(|(mode, _)| *mode == SessionMode::Game)
            .count()
            == 2
    })
    .await;
    assert_eq!(handle.mode(), SessionMode::Game);
    assert!(!handle.mode_pinned());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_the_capability_never_hears_about_the_mode() {
    // No pad sink, so the host advertises neither `gamepad` nor `game`.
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
    let sink = Arc::new(support::RecordingSink::default());
    let handle = ViewerRuntime::new()
        .connect(
            &request(host.port, key),
            Arc::clone(&sink) as Arc<dyn SessionSink>,
        )
        .await
        .expect("session");
    sink.wait_for("capabilities", |seen| seen.features.is_some())
        .await;

    assert!(handle.game_capability().is_none());
    assert!(!handle.set_mode(SessionMode::Game), "nothing to ask");
    assert!(!handle.clear_mode_pin());
    assert_eq!(handle.mode(), SessionMode::Desk);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sink.snapshot().modes, Vec::new());
}
