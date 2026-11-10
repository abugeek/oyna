//! What this PC's own cursor is doing (Phase 3 plan 07 M6).
//!
//! A first-person game takes the mouse by hiding the cursor and confining it to
//! a region smaller than the display. Both together are the signal: a hidden
//! cursor on its own is a full-screen video, and a confined cursor on its own is
//! a window edge. The viewer uses it to lock the pointer without the person
//! having to find a toggle.
//!
//! Two calls, no COM, no allocation: `GetCursorInfo` for the visibility flag and
//! `GetClipCursor` for the confinement. Cheap enough to ask ten times a second.

// Two Win32 calls, with the safety argument written at each call site.
#![allow(unsafe_code)]

use oyna_host_engine::{CursorSource, CursorState};
use windows_sys::Win32::Foundation::{POINT, RECT};

/// The Windows answer to "has the game taken the mouse?".
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsCursor;

impl CursorSource for WindowsCursor {
    fn cursor(&self) -> Option<CursorState> {
        query()
    }
}

/// One `GetCursorInfo` and one `GetClipCursor`.
///
/// `None` when either call fails: a host that cannot tell must not claim the
/// game has the mouse, because that would lock the viewer's pointer on a guess.
fn query() -> Option<CursorState> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CURSOR_SHOWING, CURSORINFO, GetClipCursor, GetCursorInfo,
    };

    let mut info = CURSORINFO {
        cbSize: u32::try_from(std::mem::size_of::<CURSORINFO>()).ok()?,
        flags: 0,
        hCursor: std::ptr::null_mut(),
        ptScreenPos: POINT { x: 0, y: 0 },
    };
    // SAFETY: the call takes one in-out pointer to a value this frame owns, and
    // `cbSize` is set to that value's size as the API requires. Nothing else is
    // written.
    if unsafe { GetCursorInfo(&raw mut info) } == 0 {
        return None;
    }
    let visible = info.flags & CURSOR_SHOWING != 0;

    let mut clip = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: the call takes one out-pointer to a value this frame owns and
    // writes nothing else.
    if unsafe { GetClipCursor(&raw mut clip) } == 0 {
        return None;
    }

    Some(CursorState {
        visible,
        clipped: is_confined(clip),
    })
}

/// Whether a clip rectangle is smaller than the desktop.
///
/// A clip rectangle that covers every monitor is what Windows reports when
/// nothing has confined the cursor, so it is not confinement. Anything smaller
/// is: a game, a window edge, or a modal dialog.
fn is_confined(clip: RECT) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CMONITORS, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    // SAFETY: `GetSystemMetrics` reads a system value and writes nothing.
    let (left, top, width, height, monitors) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
            GetSystemMetrics(SM_CMONITORS),
        )
    };
    if monitors <= 1 {
        // One monitor: the virtual screen is the desktop, and a clip rectangle
        // that covers it is not confinement.
        return clip.left > left
            || clip.top > top
            || clip.right < left.saturating_add(width)
            || clip.bottom < top.saturating_add(height);
    }
    // Several monitors: the virtual screen is the bounding box, so a clip
    // rectangle that covers the box may still be smaller than the desktop. The
    // box is the best cheap answer, and a game that takes the mouse confines to
    // one monitor, which is always smaller than the box.
    clip.left > left
        || clip.top > top
        || clip.right < left.saturating_add(width)
        || clip.bottom < top.saturating_add(height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn a_clip_rectangle_that_covers_the_desktop_is_not_confinement() {
        // The test machine's desktop is whatever it is; a rectangle that covers
        // it exactly must read as unconfined.
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        // SAFETY: `GetSystemMetrics` reads a system value and writes nothing.
        let (left, top, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        assert!(!is_confined(rect(left, top, left + width, top + height)));
    }

    #[test]
    fn a_smaller_clip_rectangle_is_confinement() {
        assert!(is_confined(rect(0, 0, 640, 480)));
    }

    #[test]
    fn a_clip_rectangle_that_starts_inside_the_desktop_is_confinement() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        // SAFETY: `GetSystemMetrics` reads a system value and writes nothing.
        let (left, top, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        assert!(is_confined(rect(left + 1, top, left + width, top + height)));
    }
}
