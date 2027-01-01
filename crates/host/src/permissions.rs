//! Plan 13 rule 3: one table that says which viewer may apply what.
//!
//! Every message whose payload the host *applies* is gated by
//! [`ViewerAccess::allows`] — not by an ad-hoc `if control` at the call site.
//! The decision lives in [`PermissionTable`]: one row per [`HostAction`], one
//! column per access profile. Adding a message type means adding an action, a
//! row here and an entry in the test's expectation table; the test module
//! fails to compile without the expectation.
//!
//! The seven profiles:
//!
//! | profile | how a session gets it |
//! |---|---|
//! | view-only | `--view-only`, a `ViewOnly` consent answer, or a device without `control` |
//! | one-off, waiting | a one-off visitor before [`crate::admission::ONE_OFF_CONTROL_DELAY`] |
//! | one-off, controlled | the same visitor after the delay |
//! | device, no control | a trusted device without `control` (arrives view-only) |
//! | device, control | a trusted device with `control` |
//! | device, files | a trusted device with `control` **and** `files` |
//! | controller only | a viewer whose hello asked to join as a controller (Phase 3 plan 03) |
//!
//! | action | view-only | one-off waiting | one-off controlled | device no control | device control | device files | controller only |
//! |---|:--:|:--:|:--:|:--:|:--:|:--:|:--:|
//! | pointer / button input | | | ✓ | | ✓ | ✓ | |
//! | relative pointer input | | | ✓ | | ✓ | ✓ | |
//! | scroll input | | | ✓ | | ✓ | ✓ | |
//! | key input | | | ✓ | | ✓ | ✓ | |
//! | gamepad input | | | ✓ | | ✓ | ✓ | ✓ |
//! | input batch (TCP mirror) | | | ✓ | | ✓ | ✓ | ✓ |
//! | input batch (sealed UDP) | | | ✓ | | ✓ | ✓ | ✓ |
//! | clipboard read | | | | | ✓ | ✓ | |
//! | clipboard write | | | | | ✓ | ✓ | |
//! | file transfer | | | ✓* | | | ✓ | |
//! | audio control | | | ✓ | | ✓ | ✓ | |
//! | select display | | | ✓ | | ✓ | ✓ | |
//! | set bitrate | | | ✓ | | ✓ | ✓ | |
//! | set frame rate | | | ✓ | | ✓ | ✓ | |
//! | request keyframe | ✓† | ✓† | ✓ | ✓† | ✓ | ✓ | ✓† |
//! | read capabilities | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
//! | open display stream | | | ✓ | | ✓ | ✓ | |
//! | close display stream | | | ✓ | | ✓ | ✓ | |
//!
//! Rules this encodes (plan 13 rule 3): input and every control-driven action
//! require control. Clipboard access also requires a trusted device with
//! the clipboard grant. Visitors never get clipboard access. Files need
//! the `files` grant *and* control; view-only accepts none of them; a one-off
//! visitor gets control only after [`crate::admission::ONE_OFF_CONTROL_DELAY`];
//! any admitted viewer may read capabilities and request a keyframe.
//!
//! `*` A one-off visitor's transfer is allowed by the table once control
//! starts, but the session asks the person at the host before accepting each
//! transfer ([`crate::prompter::HostPrompter::confirm_files`]). The table says
//! "may ask"; the prompt is the second, human gate.
//!
//! `†` Everyone who sees the picture has to be able to repair it after packet
//! loss, or it stays frozen until the next periodic keyframe. The session
//! answers a viewer that has no control at most twice a second
//! ([`crate::control::KeyframeGate`]), so it cannot hold the encoder at
//! keyframe-only.
//!
//! The seventh profile is a **controller-only guest** (Phase 3 plan 03, P3): a
//! viewer that joined to play, not to drive the desktop. It may inject pads and
//! send the sequenced batches those snapshots travel in; beyond that it has only
//! what every admitted viewer has. The
//! batch row is why the session filters a batch event by event: allowing the
//! batch is what lets a pad snapshot through, and the filter is what keeps a
//! pointer or key event inside the same batch from being applied.

use std::time::Instant;

use crate::admission::ViewerAccess;

/// One operation the host applies on a viewer's behalf.
///
/// Transport chatter the host answers without touching host state (ping, NACK,
/// receiver reports) and the trust-store messages (`trust`, `approval`) are not
/// actions: they are gated by the transport and the trust store, not by what a
/// viewer may do to the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostAction {
    /// Pointer movement and button events (`TYPE_MOUSE`, actions 0–2).
    PointerInput,
    /// Pointer-locked deltas (`TYPE_MOUSE`, action 4); only remote clients.
    RelativePointerInput,
    /// Wheel events, both the `TYPE_MOUSE` action 3 and UDP `Scroll`.
    ScrollInput,
    /// Key press and release (`TYPE_KEY`, UDP `Key`).
    KeyInput,
    /// `TYPE_GAMEPAD`. Parsed and logged today; no injector call exists yet, so
    /// the gate keeps it from ever becoming an unguarded path.
    GamepadInput,
    /// The TCP mirror of a sequenced input batch (`TYPE_INPUT_SEQ`).
    InputBatch,
    /// A sealed input batch read from the OYN2 uplink socket.
    UdpInput,
    /// `CONTROL_CLIPBOARD_READ`: sends the host clipboard to the viewer.
    ClipboardRead,
    /// Writes the viewer's text or picture to the host clipboard.
    ClipboardWrite,
    /// `TYPE_FILE_OFFER` / `TYPE_FILE_DATA` / `TYPE_FILE_CANCEL`.
    FileTransfer,
    /// `CONTROL_AUDIO`: switch the audio stream off, PCM or Opus.
    AudioControl,
    /// `CONTROL_SELECT_DISPLAY`: change which display stream has focus.
    SelectDisplay,
    /// `CONTROL_SET_BITRATE`: retarget the encoder's bitrate.
    SetBitrate,
    /// `CONTROL_SET_FPS`: retarget the encoder's frame rate.
    SetFps,
    /// `CONTROL_REQUEST_KEYFRAME`: make the encoder emit an IDR.
    RequestKeyframe,
    /// `CONTROL_REQUEST_CAPABILITIES`: re-send the capabilities document.
    ReadCapabilities,
    /// `TYPE_STREAM_OPEN`: start a pipeline for another display.
    OpenDisplayStream,
    /// `TYPE_STREAM_CLOSE`: stop an extra display pipeline.
    CloseDisplayStream,
    /// `CONTROL_THUMBNAIL`: one still picture for a device card, sent while a
    /// pre-connected session stays paused.
    Thumbnail,
}

impl HostAction {
    /// Number of actions; the table and the tests are sized by it.
    pub const COUNT: usize = 19;

    /// Every action, in table order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::PointerInput,
        Self::RelativePointerInput,
        Self::ScrollInput,
        Self::KeyInput,
        Self::GamepadInput,
        Self::InputBatch,
        Self::UdpInput,
        Self::ClipboardRead,
        Self::ClipboardWrite,
        Self::FileTransfer,
        Self::AudioControl,
        Self::SelectDisplay,
        Self::SetBitrate,
        Self::SetFps,
        Self::RequestKeyframe,
        Self::ReadCapabilities,
        Self::OpenDisplayStream,
        Self::CloseDisplayStream,
        Self::Thumbnail,
    ];
}

/// One table row: which of the six profiles may perform the action.
///
/// The bools are the point: this is a truth table, not a state machine.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionRow {
    /// Watch-only: `--view-only`, a `ViewOnly` answer, or no `control`.
    pub view_only: bool,
    /// A one-off visitor before the ten-second control delay.
    pub one_off_waiting: bool,
    /// A one-off visitor after the delay. Equal to [`Self::device_control`] by
    /// rule 3: control is control, and neither profile has the files grant.
    pub one_off_controlled: bool,
    /// A trusted device without `control` (arrives watch-only).
    pub device_no_control: bool,
    /// A trusted device with `control` but not `files`.
    pub device_control: bool,
    /// A trusted device with `control` and `files`.
    pub device_files: bool,
    /// A controller-only guest (Phase 3 plan 03, P3).
    pub controller_only: bool,
}

/// Rows that need control: everything but capabilities and keyframe requests.
const WITH_CONTROL: PermissionRow = PermissionRow {
    view_only: false,
    one_off_waiting: false,
    one_off_controlled: true,
    device_no_control: false,
    device_control: true,
    device_files: true,
    controller_only: false,
};

/// Files need the `files` grant and control; a one-off visitor may ask once
/// control starts, but only through the per-transfer prompt the session shows.
const WITH_FILES: PermissionRow = PermissionRow {
    view_only: false,
    one_off_waiting: false,
    one_off_controlled: true,
    device_no_control: false,
    device_control: false,
    device_files: true,
    controller_only: false,
};

/// Any admitted viewer, including watch-only.
const ANY_ADMITTED: PermissionRow = PermissionRow {
    view_only: true,
    one_off_waiting: true,
    one_off_controlled: true,
    device_no_control: true,
    device_control: true,
    device_files: true,
    controller_only: true,
};

/// A trusted device with control. Clipboard and thumbnail grants are checked
/// separately. A thumbnail is offered only to the person's
/// own trusted devices: never to a one-off visitor, a watch-only viewer or a
/// controller-only guest, whatever they could see once a session is open.
/// Admission also clears [`ViewerAccess::thumbnails_granted`] for a trusted
/// device that is someone else's (Saved), which this table can't tell apart.
const TRUSTED_DEVICE_ONLY: PermissionRow = PermissionRow {
    view_only: false,
    one_off_waiting: false,
    one_off_controlled: false,
    device_no_control: false,
    device_control: true,
    device_files: true,
    controller_only: false,
};

/// Control, and also a controller-only guest: pads and the batches they travel
/// in are the one thing a guest may do, and a normal viewer keeps them too.
const WITH_CONTROL_OR_CONTROLLER: PermissionRow = PermissionRow {
    view_only: false,
    one_off_waiting: false,
    one_off_controlled: true,
    device_no_control: false,
    device_control: true,
    device_files: true,
    controller_only: true,
};

/// The one permission table. Indexed by [`HostAction`].
#[derive(Debug, Clone, Copy)]
pub struct PermissionTable([PermissionRow; HostAction::COUNT]);

impl PermissionTable {
    /// The row for one action.
    #[must_use]
    pub const fn row(self, action: HostAction) -> PermissionRow {
        self.0[action as usize]
    }
}

/// The table every session consults.
pub static PERMISSIONS: PermissionTable = PermissionTable([
    WITH_CONTROL,               // PointerInput
    WITH_CONTROL,               // RelativePointerInput
    WITH_CONTROL,               // ScrollInput
    WITH_CONTROL,               // KeyInput
    WITH_CONTROL_OR_CONTROLLER, // GamepadInput
    WITH_CONTROL_OR_CONTROLLER, // InputBatch
    WITH_CONTROL_OR_CONTROLLER, // UdpInput
    TRUSTED_DEVICE_ONLY,        // ClipboardRead
    TRUSTED_DEVICE_ONLY,        // ClipboardWrite
    WITH_FILES,                 // FileTransfer
    WITH_CONTROL,               // AudioControl
    WITH_CONTROL,               // SelectDisplay
    WITH_CONTROL,               // SetBitrate
    WITH_CONTROL,               // SetFps
    ANY_ADMITTED,               // RequestKeyframe
    ANY_ADMITTED,               // ReadCapabilities
    WITH_CONTROL,               // OpenDisplayStream
    WITH_CONTROL,               // CloseDisplayStream
    TRUSTED_DEVICE_ONLY,        // Thumbnail
]);

impl ViewerAccess {
    /// Whether this viewer may perform `action` at `now`.
    ///
    /// This is the only permission decision the session loop makes. The clock
    /// only matters for the one-off delay: a one-off visitor is "waiting" while
    /// `now < control_after` and controlled from that instant on.
    #[must_use]
    pub fn allows(self, action: HostAction, now: Instant) -> bool {
        if matches!(
            action,
            HostAction::ClipboardRead | HostAction::ClipboardWrite
        ) && !self.clipboard_granted()
        {
            return false;
        }
        if action == HostAction::Thumbnail && !self.thumbnails_granted() {
            return false;
        }
        let row = PERMISSIONS.row(action);
        // `view_only` and the one-off control delay are hard security ceilings:
        // a client's self-declared `controller_only` flag may narrow desktop
        // control to pads only, never escalate past view-only or the delay.
        if self.view_only() {
            row.view_only
        } else if self.one_off() && now < self.control_after() {
            row.one_off_waiting
        } else if self.controller_only() {
            row.controller_only
        } else if self.one_off() {
            row.one_off_controlled
        } else if self.files_granted() {
            row.device_files
        } else {
            row.device_control
        }
    }

    /// Whether this viewer could perform `action` at some point in the session,
    /// ignoring the one-off delay.
    ///
    /// Only for deciding what to advertise; a message is always applied through
    /// [`ViewerAccess::allows`]. Without it a one-off visitor would not be
    /// offered `multiDisplay` even though it may open a stream after the delay.
    #[must_use]
    pub fn may_eventually_allow(self, action: HostAction) -> bool {
        if matches!(
            action,
            HostAction::ClipboardRead | HostAction::ClipboardWrite
        ) && !self.clipboard_granted()
        {
            return false;
        }
        if action == HostAction::Thumbnail && !self.thumbnails_granted() {
            return false;
        }
        let row = PERMISSIONS.row(action);
        if self.view_only() {
            row.view_only
        } else if self.controller_only() {
            row.controller_only
        } else if self.one_off() {
            row.one_off_controlled
        } else if self.files_granted() {
            row.device_files
        } else {
            row.device_control
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::admission::ONE_OFF_CONTROL_DELAY;

    /// Seven profiles, in table-column order, and the instant to evaluate at.
    const PROFILE_COUNT: usize = 7;

    /// The expected matrix, written out independently of [`PERMISSIONS`] so a
    /// changed row or a new action cannot pass unnoticed.
    const EXPECTED: [(HostAction, [bool; PROFILE_COUNT]); HostAction::COUNT] = [
        (
            HostAction::PointerInput,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::RelativePointerInput,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::ScrollInput,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::KeyInput,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::GamepadInput,
            [false, false, true, false, true, true, true],
        ),
        (
            HostAction::InputBatch,
            [false, false, true, false, true, true, true],
        ),
        (
            HostAction::UdpInput,
            [false, false, true, false, true, true, true],
        ),
        (
            HostAction::ClipboardRead,
            [false, false, false, false, true, true, false],
        ),
        (
            HostAction::ClipboardWrite,
            [false, false, false, false, true, true, false],
        ),
        (
            HostAction::FileTransfer,
            [false, false, true, false, false, true, false],
        ),
        (
            HostAction::AudioControl,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::SelectDisplay,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::SetBitrate,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::SetFps,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::RequestKeyframe,
            [true, true, true, true, true, true, true],
        ),
        (
            HostAction::ReadCapabilities,
            [true, true, true, true, true, true, true],
        ),
        (
            HostAction::OpenDisplayStream,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::CloseDisplayStream,
            [false, false, true, false, true, true, false],
        ),
        (
            HostAction::Thumbnail,
            [false, false, false, false, true, true, false],
        ),
    ];

    /// The seven access profiles, evaluated at `start` except the controlled
    /// one-off, which is evaluated exactly at the end of its delay.
    fn profiles(start: Instant) -> [(ViewerAccess, Instant); PROFILE_COUNT] {
        let mut waiting = ViewerAccess::new(false, start);
        waiting.mark_one_off();
        waiting.delay_control_at(start, ONE_OFF_CONTROL_DELAY);
        let mut files = ViewerAccess::new(false, start);
        files.grant_files();
        let mut controller = ViewerAccess::new(false, start);
        controller.mark_controller_only();
        [
            (ViewerAccess::new(true, start), start),
            (waiting, start),
            (waiting, start + ONE_OFF_CONTROL_DELAY),
            (ViewerAccess::new(true, start), start),
            (ViewerAccess::new(false, start), start),
            (files, start),
            (controller, start),
        ]
    }

    /// Everything a viewer without any control may do.
    const fn without_control(action: HostAction) -> bool {
        matches!(
            action,
            HostAction::ReadCapabilities | HostAction::RequestKeyframe
        )
    }

    /// Table position for each action, with no wildcard arm: a new action does
    /// not compile until its expectation is added.
    const fn expected_index(action: HostAction) -> usize {
        match action {
            HostAction::PointerInput => 0,
            HostAction::RelativePointerInput => 1,
            HostAction::ScrollInput => 2,
            HostAction::KeyInput => 3,
            HostAction::GamepadInput => 4,
            HostAction::InputBatch => 5,
            HostAction::UdpInput => 6,
            HostAction::ClipboardRead => 7,
            HostAction::ClipboardWrite => 8,
            HostAction::FileTransfer => 9,
            HostAction::AudioControl => 10,
            HostAction::SelectDisplay => 11,
            HostAction::SetBitrate => 12,
            HostAction::SetFps => 13,
            HostAction::RequestKeyframe => 14,
            HostAction::ReadCapabilities => 15,
            HostAction::OpenDisplayStream => 16,
            HostAction::CloseDisplayStream => 17,
            HostAction::Thumbnail => 18,
        }
    }

    #[test]
    fn every_action_matches_the_expected_matrix() {
        let start = Instant::now();
        let profiles = profiles(start);
        for (action, expected) in EXPECTED {
            for (index, (access, at)) in profiles.iter().enumerate() {
                assert_eq!(
                    access.allows(action, *at),
                    expected[index],
                    "{action:?} in profile {index}"
                );
            }
        }
    }

    #[test]
    fn every_action_has_one_row_and_one_expectation() {
        assert_eq!(HostAction::ALL.len(), HostAction::COUNT);
        assert_eq!(EXPECTED.len(), HostAction::COUNT);
        let mut seen = [0usize; HostAction::COUNT];
        for action in HostAction::ALL {
            let index = expected_index(action);
            assert_eq!(EXPECTED[index].0, action, "{action:?} is in the wrong row");
            seen[index] += 1;

            // Every column is checked directly too, including the
            // `one_off_controlled` column, which `allows` reaches through the
            // same branch as a controlled device.
            let row = PERMISSIONS.row(action);
            assert_eq!(
                [
                    row.view_only,
                    row.one_off_waiting,
                    row.one_off_controlled,
                    row.device_no_control,
                    row.device_control,
                    row.device_files,
                    row.controller_only,
                ],
                EXPECTED[index].1,
                "{action:?} row"
            );
        }
        assert!(seen.iter().all(|count| *count == 1), "one row per action");
    }

    #[test]
    fn the_one_off_delay_boundary_is_exact() {
        let start = Instant::now();
        let mut access = ViewerAccess::new(false, start);
        access.mark_one_off();
        access.delay_control_at(start, ONE_OFF_CONTROL_DELAY);

        let before = start + Duration::from_millis(9_999);
        let at = start + Duration::from_secs(10);
        let after = start + Duration::from_millis(10_001);

        for action in [
            HostAction::PointerInput,
            HostAction::KeyInput,
            HostAction::SetFps,
            HostAction::OpenDisplayStream,
        ] {
            assert!(!access.allows(action, before), "{action:?} at 9.999 s");
            assert!(access.allows(action, at), "{action:?} at 10.000 s");
            assert!(access.allows(action, after), "{action:?} at 10.001 s");
        }

        for action in [HostAction::ClipboardRead, HostAction::ClipboardWrite] {
            assert!(!access.allows(action, before));
            assert!(!access.allows(action, at));
            assert!(!access.allows(action, after));
            assert!(!access.may_eventually_allow(action));
        }

        // Capabilities never wait. A visitor may ask to send files once
        // control starts, but the session still asks the person per transfer.
        assert!(access.allows(HostAction::ReadCapabilities, start));
        assert!(!access.allows(HostAction::FileTransfer, before));
        assert!(access.allows(HostAction::FileTransfer, after));

        // The wrapper the observer and the logging use agrees with the table.
        assert_eq!(
            access.control_allowed(before),
            access.allows(HostAction::PointerInput, before)
        );
    }

    #[test]
    fn a_view_only_session_with_files_still_transfers_nothing() {
        let start = Instant::now();
        let mut access = ViewerAccess::new(true, start);
        access.grant_files();
        let later = start + Duration::from_hours(1);

        assert!(!access.files_allowed(later), "files need control too");
        assert_eq!(
            access.files_allowed(later),
            access.allows(HostAction::FileTransfer, later),
            "files_allowed is a thin wrapper"
        );
        for action in HostAction::ALL {
            assert_eq!(
                access.allows(action, later),
                without_control(action),
                "{action:?} is refused for a watch-only viewer"
            );
        }

        // A device with the files grant but no control is admitted view-only,
        // so the grant alone must not open the file path.
        let mut no_control = ViewerAccess::new(false, start);
        no_control.force_view_only();
        no_control.grant_files();
        assert!(!no_control.allows(HostAction::FileTransfer, later));
    }

    #[test]
    fn advertising_follows_the_table_but_ignores_the_delay() {
        let start = Instant::now();
        let mut waiting = ViewerAccess::new(false, start);
        waiting.mark_one_off();
        waiting.delay_control_at(start, ONE_OFF_CONTROL_DELAY);
        assert!(!waiting.allows(HostAction::OpenDisplayStream, start));
        assert!(
            waiting.may_eventually_allow(HostAction::OpenDisplayStream),
            "a one-off visitor may open a stream after the delay"
        );

        let watch_only = ViewerAccess::new(true, start);
        assert!(!watch_only.may_eventually_allow(HostAction::OpenDisplayStream));
        assert!(!watch_only.may_eventually_allow(HostAction::KeyInput));
        assert!(watch_only.may_eventually_allow(HostAction::ReadCapabilities));
    }

    #[test]
    fn controller_only_never_escalates_view_only_or_one_off_delay() {
        let start = Instant::now();
        let during_delay = start + ONE_OFF_CONTROL_DELAY / 2;
        let after_delay = start + ONE_OFF_CONTROL_DELAY;

        // A watch-only viewer declaring controller-only remains strictly watch-only.
        let mut watch_only = ViewerAccess::new(true, start);
        watch_only.mark_controller_only();
        for action in HostAction::ALL {
            assert_eq!(
                watch_only.allows(action, after_delay),
                without_control(action),
                "{action:?} must remain refused when view_only + controller_only"
            );
            assert_eq!(
                watch_only.may_eventually_allow(action),
                without_control(action),
                "{action:?} must not be advertised when view_only + controller_only"
            );
        }

        // A one-off visitor declaring controller-only still waits out the delay,
        // and afterward gets pads-only (never pointer/keyboard/files/audio).
        let mut one_off = ViewerAccess::new(false, start);
        one_off.mark_one_off();
        one_off.delay_control_at(start, ONE_OFF_CONTROL_DELAY);
        one_off.mark_controller_only();
        for action in HostAction::ALL {
            assert_eq!(
                one_off.allows(action, during_delay),
                without_control(action),
                "{action:?} must remain blocked during one-off delay even with controller_only"
            );
            let allowed_after = matches!(
                action,
                HostAction::GamepadInput
                    | HostAction::InputBatch
                    | HostAction::UdpInput
                    | HostAction::ReadCapabilities
                    | HostAction::RequestKeyframe
            );
            assert_eq!(
                one_off.allows(action, after_delay),
                allowed_after,
                "{action:?} after delay with controller_only"
            );
        }
    }

    #[test]
    fn deny_clipboard_blocks_clipboard_without_affecting_other_control() {
        let now = Instant::now();
        let mut access = ViewerAccess::new(false, now);
        access.deny_clipboard();
        for action in HostAction::ALL {
            let expected = !matches!(
                action,
                HostAction::ClipboardRead | HostAction::ClipboardWrite | HostAction::FileTransfer
            );
            assert_eq!(
                access.allows(action, now),
                expected,
                "{action:?} with clipboard denied"
            );
            assert_eq!(
                access.may_eventually_allow(action),
                expected,
                "{action:?} advertised with clipboard denied"
            );
        }
    }

    #[test]
    fn deny_thumbnails_blocks_only_the_device_card_picture() {
        let now = Instant::now();
        let mut access = ViewerAccess::new(false, now);
        access.grant_files();
        let before = access;
        assert!(access.allows(HostAction::Thumbnail, now));
        access.deny_thumbnails();
        for action in HostAction::ALL {
            let expected = action != HostAction::Thumbnail && before.allows(action, now);
            assert_eq!(
                access.allows(action, now),
                expected,
                "{action:?} with thumbnails denied"
            );
            assert_eq!(
                access.may_eventually_allow(action),
                expected,
                "{action:?} advertised with thumbnails denied"
            );
        }
    }
}
