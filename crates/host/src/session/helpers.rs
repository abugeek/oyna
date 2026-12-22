//! Session helpers: ack encoding, input/mode/pad locking, stats logging, and capability checks.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use oyna_protocol::{self as protocol, InputEvent, MultiDisplayCapability};
use oyna_transport::ThreadedSender;
use tokio::sync::mpsc;

use crate::admission::ViewerAccess;
use crate::backend::{CaptureHandle, DisplaySource};
use crate::control::EncoderTarget;
use crate::gamepad::{PadSlots, SharedPads};
use crate::input_udp::{InputPipeline, SharedInput};
use crate::permissions::HostAction;
use crate::streams::Share;

/// Latch the shared link budget on stream 0.
///
/// Stream 0 is the session's own pipeline: its encoder and sender live in this
/// module, not in [`SessionStreams`], so the manager hands its share back and
/// the session loop applies it here. A bitrate change asks the encoder for an
/// IDR (the capture backend does that), which a new or closed window wants
/// anyway.
pub(super) fn apply_stream0_share(
    target: &mut EncoderTarget,
    capture: &mut Option<Box<dyn CaptureHandle>>,
    sender: Option<&Arc<ThreadedSender>>,
    share: Share,
) {
    if target.bitrate_bps() != share.bitrate_bps {
        target.store_bitrate(share.bitrate_bps);
        if let Some(sender) = sender
            && let Err(error) = sender.set_bitrate(share.bitrate_bps)
        {
            tracing::warn!(?error, "could not latch stream 0's budget share");
        }
        if let Some(handle) = capture.as_deref_mut() {
            handle.set_bitrate_bps(share.bitrate_bps);
        }
        tracing::info!(
            bitrate_bps = share.bitrate_bps,
            "stream 0 re-budgeted for extra display streams"
        );
    }
    if target.fps() != share.fps {
        target.store_fps(share.fps);
        if let Some(handle) = capture.as_deref_mut() {
            handle.set_fps(share.fps);
        }
        tracing::info!(fps = share.fps, "stream 0 frame rate re-budgeted");
    }
}

/// What `multiDisplay` this session may advertise, if any (plan 16 MD2).
///
/// Three things must all hold: the backend can run a pipeline per display, the
/// session has per-stream exporter keys (a plain TCP or legacy pinned session
/// does not), and the viewer may control the host — opening a display is a
/// control action. A single-display host advertises nothing, so the viewer's
/// picker never offers a display that would be refused.
pub(crate) fn multi_display_offer(
    display: &dyn DisplaySource,
    authenticated: bool,
    access: ViewerAccess,
) -> Option<MultiDisplayCapability> {
    if !authenticated
        || !access.may_eventually_allow(HostAction::OpenDisplayStream)
        || !display.supports_multi_display()
    {
        return None;
    }
    let displays = display.displays().ok()?;
    (displays.len() > 1).then(MultiDisplayCapability::current)
}

/// The `wake` interfaces a session may advertise.///
/// Plan 17 WK2: only a mutually authenticated device session sees hardware
/// addresses. A one-off visitor, a pinned-code client and an unauthenticated
/// TCP viewer get `None` even when the platform can enumerate interfaces, so a
/// stranger's scan never learns the MAC address of the machine it connects to.
pub(crate) fn wake_interfaces(
    trusted: bool,
    source: Option<&dyn crate::backend::WakeSource>,
) -> Option<Vec<oyna_protocol::WakeInterface>> {
    if !trusted {
        return None;
    }
    let interfaces = source.map(crate::backend::WakeSource::interfaces)?;
    (!interfaces.is_empty()).then_some(interfaces)
}

pub(super) fn log_sender_stats(sender: &ThreadedSender, message: &'static str) {
    let stats = sender.stats();
    tracing::info!(
        frames_sent = stats.frames_sent,
        packets_sent = stats.packets_sent,
        bytes_sent = stats.bytes_sent,
        dropped_frames = stats.dropped_frames,
        dropped_packets = stats.dropped_packets,
        retransmits = stats.retransmits,
        send_errors = stats.send_errors,
        uplink_nacks = stats.uplink_nacks,
        uplink_inputs = stats.uplink_inputs,
        input_acks_sent = stats.input_acks_sent,
        "{message}"
    );
}

/// Queues one hello acknowledgement for the session writer.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_ack(
    tx: &mpsc::Sender<Vec<u8>>,
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
) {
    send_ack_with_nonce(
        tx,
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        None,
    )
    .await;
}

/// [`send_ack`] with the optional per-session media nonce.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_ack_with_nonce(
    tx: &mpsc::Sender<Vec<u8>>,
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
    session_nonce: Option<&[u8; oyna_transport::SESSION_NONCE_LEN]>,
) {
    let packet = protocol::hello_ack_with_nonce(
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        session_nonce,
    );
    if let Err(error) = tx.send(packet).await {
        tracing::debug!(?error, "tx.send failed");
    }
}

pub(super) fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

/// Locks the shared input sink and sequencer.
///
/// A poisoned lock means another input path panicked while holding it; the
/// session is already lost at that point, so recovering the guard is right:
/// the caller still gets to release held keys on the way out.
pub(super) fn lock_input(
    input: &SharedInput,
) -> std::sync::MutexGuard<'_, (Box<dyn crate::InputSink>, InputPipeline)> {
    input
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Locks this session's Desk/Game rule table.
pub(super) fn lock_mode(
    policy: &Arc<Mutex<oyna_protocol::ModePolicy>>,
) -> std::sync::MutexGuard<'_, oyna_protocol::ModePolicy> {
    policy
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Locks the host-wide pad slot map.
///
/// A poisoned lock means another session panicked while holding it; the pads
/// are still worth releasing, so the guard is recovered rather than dropped.
pub(super) fn lock_pads(pads: &SharedPads) -> std::sync::MutexGuard<'_, PadSlots> {
    pads.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The permission one sequenced event needs.
///
/// A batch is one message but many actions, so the table is consulted per
/// event: that is what lets a controller-only guest send pad snapshots in a
/// batch without also being able to send a click.
const fn event_action(event: InputEvent) -> HostAction {
    match event {
        InputEvent::Pointer { .. } | InputEvent::Button { .. } => HostAction::PointerInput,
        InputEvent::Relative { .. } => HostAction::RelativePointerInput,
        InputEvent::Scroll { .. } => HostAction::ScrollInput,
        InputEvent::Key { .. } => HostAction::KeyInput,
        InputEvent::Gamepad { .. } => HostAction::GamepadInput,
    }
}

/// Whether this session may use a pad now.
///
/// Where a pad types and clicks (the Mac), it also needs keyboard and pointer
/// permission: a controller-only guest keeps its pads narrowed to pads.
pub(super) fn pad_allowed(pads: &SharedPads, access: ViewerAccess, now: Instant) -> bool {
    access.allows(HostAction::GamepadInput, now)
        && (!lock_pads(pads).acts_as_keyboard() || pad_may_type(access, now))
}

fn pad_may_type(access: ViewerAccess, now: Instant) -> bool {
    access.allows(HostAction::KeyInput, now) && access.allows(HostAction::PointerInput, now)
}

/// Applies one pad snapshot, logging the first time a pad is unknown.
///
/// An unknown pad means the viewer sent a snapshot before its `PAD_ATTACH`
/// arrived, or after the host expired it. The viewer re-attaches on its next
/// keep-alive, so this is a debug line, not an error.
pub(super) fn apply_pad_state(
    pads: &SharedPads,
    viewer_id: u64,
    state: &oyna_protocol::GamepadState,
    peer: std::net::SocketAddr,
) {
    if !lock_pads(pads).update(viewer_id, state, Instant::now()) {
        tracing::debug!(%peer, pad = state.pad, "gamepad snapshot for an unattached pad");
    }
}

/// Feeds one decoded batch through the sequencer, applying what is ready.
///
/// Returns the sequence to acknowledge when the 5 ms window allows it.
///
/// Every event is checked against the permission table as it is applied, not
/// when the batch arrives: a controller-only guest may send batches (its pad
/// snapshots travel in them) but a pointer or key event inside one is dropped.
/// The sequencer still advances through the dropped event, so the sequence
/// stays contiguous and the guest's pads keep working.
#[expect(
    clippy::too_many_arguments,
    reason = "internal session batch dispatcher"
)]
pub(crate) fn feed_input_batch(
    input: &SharedInput,
    pads: &SharedPads,
    input_tag: &crate::input_tag::InputTag,
    viewer_id: u64,
    peer: std::net::SocketAddr,
    log_input: bool,
    access: ViewerAccess,
    events: &[(u32, InputEvent)],
    now: Instant,
) -> Option<u32> {
    // Read before the input lock: the slot map is never taken inside it.
    let pads_type = lock_pads(pads).acts_as_keyboard();
    let mut guard = lock_input(input);
    let (sink, pipeline) = &mut *guard;
    let applied = pipeline.accept(events, now);
    if applied.released {
        sink.release_all();
    }
    // Only a pointer event can move or release a button, so only a pointer
    // event keeps the stuck-button watchdog from firing.
    if applied.events.iter().any(|event| {
        matches!(
            event,
            InputEvent::Pointer { .. } | InputEvent::Button { .. } | InputEvent::Relative { .. }
        )
    }) {
        pipeline.note_pointer(now);
    }
    // Pad snapshots are collected here and applied after the input lock is
    // released: the slot map is host-wide and must never be taken inside a
    // per-session lock.
    // Tag before applying: a frame captured from here on contains this input,
    // and the viewer measures from the moment it sent it.
    if let Some(seq) = applied.highest_seq {
        input_tag.note(seq);
    }
    let mut snapshots = Vec::new();
    let mut logged_move = false;
    for event in applied.events {
        if !access.allows(event_action(event), now) {
            continue;
        }
        if pads_type && matches!(event, InputEvent::Gamepad { .. }) && !pad_may_type(access, now) {
            continue;
        }
        if log_input {
            match event {
                InputEvent::Pointer {
                    stream_id,
                    x,
                    y,
                    buttons,
                } if buttons != 0
                    || (!logged_move
                        && applied
                            .highest_seq
                            .is_none_or(|seq| seq <= 2 || seq.is_multiple_of(20))) =>
                {
                    logged_move = true;
                    tracing::info!(%peer, stream_id, x, y, buttons, "input: mouse");
                }
                InputEvent::Button {
                    stream_id,
                    button,
                    down,
                } => {
                    tracing::info!(%peer, stream_id, button, down, "input: mouse");
                }
                InputEvent::Key {
                    keysym: _,
                    hid_usage: _,
                    down,
                } => {
                    tracing::info!(%peer, down, "input: key");
                }
                _ => {}
            }
        }

        if let Some(state) = pipeline.apply(&mut **sink, event) {
            snapshots.push(state);
        }
    }
    let ack = pipeline.ack_due(now);
    drop(guard);
    if !snapshots.is_empty() {
        let mut slots = lock_pads(pads);
        for state in snapshots {
            if !slots.update(viewer_id, &state, now) {
                tracing::debug!(pad = state.pad, "gamepad snapshot for an unattached pad");
            }
        }
    }
    ack
}

/// Who the viewer is, for the banner and the host's list of past sessions.
///
/// The trust record gives the name; a device not in the store but trusted for
/// now is a "Just this once" pairing; a session with no device record at all
/// is a visitor let in from a prompt.
pub(super) fn viewer_label(
    trust: Option<&super::TrustSync>,
    access: ViewerAccess,
) -> crate::observer::ViewerLabel {
    use crate::observer::{SessionKind, ViewerLabel};
    let guest = ViewerLabel {
        name: None,
        kind: SessionKind::Guest,
        public_key: None,
    };
    if access.one_off() {
        return guest;
    }
    let Some(trust) = trust else {
        return guest;
    };
    let Ok(store) = trust.runtime.trust().lock() else {
        return guest;
    };
    if let Some(device) = store.device(&trust.peer_key) {
        return ViewerLabel {
            name: Some(device.display_name().to_owned()),
            kind: if device.is_mine() {
                SessionKind::Mine
            } else {
                SessionKind::Saved
            },
            public_key: Some(trust.peer_key),
        };
    }
    let once = store
        .once_devices()
        .into_iter()
        .find(|device| device.public_key == trust.peer_key);
    ViewerLabel {
        name: once.as_ref().map(|device| device.display_name().to_owned()),
        kind: SessionKind::Once,
        public_key: Some(trust.peer_key),
    }
}
