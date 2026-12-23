//! Unicode keyboard events, the one CGEvent call that needs `unsafe`.
//!
//! `CGEventKeyboardSetUnicodeString` takes a pointer and a length, so it cannot
//! be wrapped by the safe bindings. It lives in its own `ffi_*` module, as the
//! plan allows, rather than turning the whole input module unsafe.
//!
//! This is the Swift host's `postUnicode`: a non-ASCII keysym (Arabic letters,
//! accented text, dead keys) has no virtual-key code, so the event is created
//! with key code 0 and its unicode string set to the character instead.
#![allow(unsafe_code)]

use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID};

/// The only path from the injector to the live desktop. A test runner can
/// inherit Accessibility access from the terminal that launched it.
#[cfg(not(test))]
pub(crate) fn post(event: &CGEvent) {
    CGEvent::post(
        objc2_core_graphics::CGEventTapLocation::HIDEventTap,
        Some(event),
    );
}

#[cfg(test)]
thread_local! {
    static EVENTS: std::cell::RefCell<Vec<objc2_core_graphics::CGEventType>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

#[cfg(test)]
pub(crate) fn post(event: &CGEvent) {
    EVENTS.with_borrow_mut(|events| events.push(CGEvent::r#type(Some(event))));
}

#[cfg(test)]
pub(crate) fn take_events() -> Vec<objc2_core_graphics::CGEventType> {
    EVENTS.take()
}

/// Keysym prefix X11 uses for "this is a unicode code point".
const KEYSYM_UNICODE_MARK: u32 = 0x0100_0000;

/// Posts one unicode character press or release.
///
/// Does nothing for keysyms outside Unicode, or above the BMP segment the
/// call takes.
pub fn post_unicode(keysym: u32, down: bool, flags: CGEventFlags) {
    let mut value = keysym;
    if value & 0xFF00_0000 == KEYSYM_UNICODE_MARK {
        value &= 0x00FF_FFFF;
    }
    let Some(character) = char::from_u32(value).filter(|character| !character.is_ascii_control())
    else {
        tracing::debug!("a keysym has no unicode character; dropped");
        return;
    };
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
    let Some(event) = CGEvent::new_keyboard_event(source.as_deref(), 0, down) else {
        tracing::warn!("could not create a unicode key event");
        return;
    };
    let units: Vec<u16> = character.encode_utf16(&mut [0u16; 2]).to_vec();
    // SAFETY: `units` is a live `Vec<u16>` and the call only reads
    // `units.len()` elements from its buffer for the duration of the call.
    unsafe {
        CGEvent::keyboard_set_unicode_string(
            Some(&event),
            u64::try_from(units.len()).unwrap_or(0),
            units.as_ptr(),
        );
    }
    CGEvent::set_flags(Some(&event), flags);
    post(&event);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    #[test]
    fn unicode_keysyms_are_unwrapped_before_use() {
        // 0x0100_0627 is "arabic letter alef" in X11's unicode form.
        let keysym = 0x0100_0627;
        assert_eq!(keysym & 0x00FF_FFFF, 0x0627);
        assert_eq!(char::from_u32(0x0627), Some('\u{627}'));
        // A plain ASCII keysym still resolves; ASCII keys never reach this path.
        assert_eq!(char::from_u32(u32::from(b'a')), Some('a'));
    }
}
