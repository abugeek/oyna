//! Pointer and keyboard injection through CGEvent.
//!
//! A port of the Swift host's `Input.swift`: the same keysym → `CGKeyCode`
//! table, the same modifier tracking, the same button-diffing and
//! `release_all`, and the same pixel → display-point mapping
//! (`displayBounds.minX + x * displayBounds.width / frameWidth`). The keysym
//! vocabulary is the one `oyna-mac-input-bridge` defines for the viewer side,
//! so both ends of the wire agree on the numbers.
//!
//! Coordinates on the wire are framebuffer pixels; CGEvent wants display points
//! in the global display space, so a secondary display's origin is added as
//! well. The engine already suppresses relative input from a loopback client,
//! because injecting motion back into the same machine feeds the cursor forward.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use oyna_host_engine::{InputSink, InputSource};
use oyna_mac_input_bridge::keymap;

use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventType,
    CGMouseButton, CGScrollEventUnit,
};

use crate::displays;

/// The first `CGKeyCode` of the modifier keys, as `Input.swift` tracks them.
const MODIFIER_CODES: [u16; 9] = [54, 55, 56, 57, 58, 59, 60, 61, 62];

/// One keysym's macOS virtual key and whether it needs a shift flag.
#[derive(Debug, Clone, Copy)]
struct KeyMapping {
    code: u16,
    shift: bool,
}

/// The Swift host's `keyMap`, built once.
fn key_map() -> &'static HashMap<u32, KeyMapping> {
    static MAP: OnceLock<HashMap<u32, KeyMapping>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        let mut put = |keysym: u32, code: u16, shift: bool| {
            map.insert(keysym, KeyMapping { code, shift });
        };
        // Letters: lower-case keysym, upper-case keysym with shift.
        let letters: [(u32, u16); 26] = [
            (0x61, 0),
            (0x73, 1),
            (0x64, 2),
            (0x66, 3),
            (0x68, 4),
            (0x67, 5),
            (0x7A, 6),
            (0x78, 7),
            (0x63, 8),
            (0x76, 9),
            (0x62, 11),
            (0x71, 12),
            (0x77, 13),
            (0x65, 14),
            (0x72, 15),
            (0x79, 16),
            (0x74, 17),
            (0x6F, 31),
            (0x75, 32),
            (0x69, 34),
            (0x70, 35),
            (0x6C, 37),
            (0x6A, 38),
            (0x6B, 40),
            (0x6E, 45),
            (0x6D, 46),
        ];
        for (lower, code) in letters {
            put(lower, code, false);
            put(lower - 0x20, code, true);
        }
        let digits: [(u32, u16); 10] = [
            (0x31, 18),
            (0x32, 19),
            (0x33, 20),
            (0x34, 21),
            (0x35, 23),
            (0x36, 22),
            (0x37, 26),
            (0x38, 28),
            (0x39, 25),
            (0x30, 29),
        ];
        for (keysym, code) in digits {
            put(keysym, code, false);
        }
        let shifted_digits: [(u32, u16); 10] = [
            (0x21, 18),
            (0x40, 19),
            (0x23, 20),
            (0x24, 21),
            (0x25, 23),
            (0x5E, 22),
            (0x26, 26),
            (0x2A, 28),
            (0x28, 25),
            (0x29, 29),
        ];
        for (keysym, code) in shifted_digits {
            put(keysym, code, true);
        }
        put(0x2D, 27, false);
        put(0x5F, 27, true);
        put(0x3D, 24, false);
        put(0x2B, 24, true);
        put(0x5B, 33, false);
        put(0x7B, 33, true);
        put(0x5D, 30, false);
        put(0x7D, 30, true);
        put(0x5C, 42, false);
        put(0x7C, 42, true);
        put(0x3B, 41, false);
        put(0x3A, 41, true);
        put(0x27, 39, false);
        put(0x22, 39, true);
        put(0x2C, 43, false);
        put(0x3C, 43, true);
        put(0x2E, 47, false);
        put(0x3E, 47, true);
        put(0x2F, 44, false);
        put(0x3F, 44, true);
        put(0x60, 50, false);
        put(0x7E, 50, true);
        put(keymap::SPACE, 49, false);

        put(keymap::BACKSPACE, 51, false);
        put(keymap::TAB, 48, false);
        put(keymap::RETURN, 36, false);
        put(keymap::ESCAPE, 53, false);
        put(keymap::INSERT, 114, false);
        put(keymap::DELETE, 117, false);
        put(keymap::HOME, 115, false);
        put(keymap::LEFT, 123, false);
        put(keymap::UP, 126, false);
        put(keymap::RIGHT, 124, false);
        put(keymap::DOWN, 125, false);
        put(keymap::PAGE_UP, 116, false);
        put(keymap::PAGE_DOWN, 121, false);
        put(keymap::END, 119, false);

        let function_codes: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
        for (index, code) in function_codes.iter().enumerate() {
            // F1 is 0xFFBE and the block is contiguous up to F12.
            #[allow(clippy::cast_possible_truncation)]
            let keysym = keymap::F1 + index as u32;
            put(keysym, *code, false);
        }

        put(keymap::SHIFT_L, 56, false);
        put(keymap::SHIFT_R, 60, false);
        put(keymap::CONTROL_L, 59, false);
        put(keymap::CONTROL_R, 62, false);
        put(keymap::MAC_COMMAND_L, 55, false);
        put(keymap::MAC_COMMAND_R, 54, false);
        put(keymap::MAC_OPTION_L, 58, false);
        put(keymap::MAC_OPTION_R, 61, false);
        put(keymap::CAPS_LOCK, 57, false);
        put(keymap::NUM_LOCK, 71, false);
        map
    })
}

/// Keyboard and pointer injection bound to one display.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacInputSource {
    /// The engine's display index, so absolute coordinates land on the display
    /// being streamed rather than always on the main one.
    display_index: usize,
}

impl MacInputSource {
    /// Injection for the display `display_index` streams.
    #[must_use]
    pub const fn new(display_index: usize) -> Self {
        Self { display_index }
    }
}

impl InputSource for MacInputSource {
    fn open(&self, width: u32, height: u32) -> Box<dyn InputSink> {
        let bounds = display_bounds(self.display_index).unwrap_or_else(|error| {
            tracing::warn!(%error, "input falls back to framebuffer coordinates");
            DisplayBounds::pixels(width, height)
        });
        Box::new(MacInputSink::new(bounds, width, height))
    }
}

/// The captured display's rectangle in global display points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayBounds {
    /// Left edge in points.
    pub x: f64,
    /// Top edge in points.
    pub y: f64,
    /// Width in points.
    pub width: f64,
    /// Height in points.
    pub height: f64,
}

impl DisplayBounds {
    /// Identity mapping: one unit on the wire is one point.
    const fn pixels(width: u32, height: u32) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: width as f64,
            height: height as f64,
        }
    }

    /// Maps framebuffer pixels on a `frame_width` × `frame_height` stream to a
    /// point in the global display space, exactly like `VideoGeometry.hostPoint`.
    fn host_point(self, x: u16, y: u16, frame_width: u32, frame_height: u32) -> CGPoint {
        let frame_width = f64::from(frame_width.max(1));
        let frame_height = f64::from(frame_height.max(1));
        CGPoint {
            x: self.x + f64::from(x) * self.width / frame_width,
            y: self.y + f64::from(y) * self.height / frame_height,
        }
    }
}

/// Point bounds of the display the engine streams.
///
/// # Errors
///
/// A message when the display is missing, which leaves input in pixel space
/// instead of dropping it.
pub fn display_bounds(index: usize) -> Result<DisplayBounds, String> {
    let id = displays::display_id(index)?;
    let bounds = objc2_core_graphics::CGDisplayBounds(id);
    Ok(DisplayBounds {
        x: bounds.origin.x,
        y: bounds.origin.y,
        width: bounds.size.width,
        height: bounds.size.height,
    })
}

/// One session's injector, with the state `release_all` needs.
pub struct MacInputSink {
    bounds: DisplayBounds,
    frame_width: u32,
    frame_height: u32,
    pressed_buttons: u8,
    modifiers: HashSet<u16>,
    pressed_keys: HashSet<u16>,
    last_point: CGPoint,
}

impl std::fmt::Debug for MacInputSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MacInputSink")
            .field("bounds", &self.bounds)
            .field("frame_width", &self.frame_width)
            .field("frame_height", &self.frame_height)
            .field("pressed_buttons", &self.pressed_buttons)
            .finish_non_exhaustive()
    }
}

impl MacInputSink {
    fn new(bounds: DisplayBounds, frame_width: u32, frame_height: u32) -> Self {
        tracing::info!(
            frame_width,
            frame_height,
            point_width = bounds.width,
            point_height = bounds.height,
            origin_x = bounds.x,
            origin_y = bounds.y,
            "input injector: framebuffer pixels -> display points"
        );
        Self {
            bounds,
            frame_width,
            frame_height,
            pressed_buttons: 0,
            modifiers: HashSet::new(),
            pressed_keys: HashSet::new(),
            last_point: CGPoint {
                x: bounds.x,
                y: bounds.y,
            },
        }
    }

    fn host_point(&self, x: u16, y: u16) -> CGPoint {
        self.bounds
            .host_point(x, y, self.frame_width, self.frame_height)
    }

    fn current_flags(&self) -> CGEventFlags {
        let mut flags = CGEventFlags::empty();
        if self.modifiers.contains(&56) || self.modifiers.contains(&60) {
            flags.insert(CGEventFlags::MaskShift);
        }
        if self.modifiers.contains(&59) || self.modifiers.contains(&62) {
            flags.insert(CGEventFlags::MaskControl);
        }
        if self.modifiers.contains(&58) || self.modifiers.contains(&61) {
            flags.insert(CGEventFlags::MaskAlternate);
        }
        if self.modifiers.contains(&55) || self.modifiers.contains(&54) {
            flags.insert(CGEventFlags::MaskCommand);
        }
        flags
    }

    fn post_key(code: u16, down: bool, flags: CGEventFlags) {
        let event_source = source();
        let Some(event) = CGEvent::new_keyboard_event(event_source.as_deref(), code, down) else {
            tracing::warn!(code, down, "CGEventCreateKeyboardEvent returned nothing");
            return;
        };
        CGEvent::set_flags(Some(&event), flags);
        crate::ffi_event::post(&event);
    }

    fn post_mouse(event_type: CGEventType, point: CGPoint, button: CGMouseButton) {
        let event_source = source();
        let Some(event) =
            CGEvent::new_mouse_event(event_source.as_deref(), event_type, point, button)
        else {
            tracing::warn!("CGEventCreateMouseEvent returned nothing");
            return;
        };
        if event_type == CGEventType::OtherMouseDown
            || event_type == CGEventType::OtherMouseUp
            || event_type == CGEventType::OtherMouseDragged
        {
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::MouseEventButtonNumber,
                i64::from(button.0),
            );
        }
        crate::ffi_event::post(&event);
    }

    fn post_scroll(scroll_x: i16, scroll_y: i16, point: CGPoint) {
        Self::post_mouse(CGEventType::MouseMoved, point, CGMouseButton::Left);
        let event_source = source();
        let Some(event) = CGEvent::new_scroll_wheel_event2(
            event_source.as_deref(),
            CGScrollEventUnit::Pixel,
            1,
            i32::from(scroll_y),
            i32::from(scroll_x),
            0,
        ) else {
            tracing::warn!("CGEventCreateScrollWheelEvent2 returned nothing");
            return;
        };
        crate::ffi_event::post(&event);
    }

    /// Applies a button-mask transition and a position in one call.
    ///
    /// The engine hands over the *full* mask, so press and release are derived
    /// by diffing against the last one, as `Input.swift` does.
    fn apply_pointer(&mut self, buttons: u8, point: CGPoint) {
        let added = buttons & !self.pressed_buttons;
        let removed = self.pressed_buttons & !buttons;
        self.pressed_buttons = buttons;
        self.last_point = point;
        if let Some(bit) = first_button(added) {
            Self::post_mouse(down_type(bit), point, cg_button(bit));
        }
        // Every released bit, not just the first: a mask that drops two buttons
        // at once must not leave one of them held.
        for bit in [1u8, 4, 2] {
            if removed & bit != 0 {
                Self::post_mouse(up_type(bit), point, cg_button(bit));
            }
        }
        if added == 0 && removed == 0 {
            Self::post_mouse(move_type(buttons), point, CGMouseButton::Left);
        }
    }
}

/// `CGEventSource(stateID: .hidSystemState)`, created per post as Swift does.
fn source() -> Option<objc2_core_foundation::CFRetained<CGEventSource>> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState)
}

fn first_button(bits: u8) -> Option<u8> {
    // VNC mask bits: 1 left, 2 middle, 4 right.
    [1u8, 4, 2].into_iter().find(|bit| bits & bit != 0)
}

const fn cg_button(bit: u8) -> CGMouseButton {
    match bit {
        4 => CGMouseButton::Right,
        2 => CGMouseButton::Center,
        _ => CGMouseButton::Left,
    }
}

const fn down_type(bit: u8) -> CGEventType {
    match bit {
        4 => CGEventType::RightMouseDown,
        2 => CGEventType::OtherMouseDown,
        _ => CGEventType::LeftMouseDown,
    }
}

const fn up_type(bit: u8) -> CGEventType {
    match bit {
        4 => CGEventType::RightMouseUp,
        2 => CGEventType::OtherMouseUp,
        _ => CGEventType::LeftMouseUp,
    }
}

const fn move_type(buttons: u8) -> CGEventType {
    if buttons & 1 != 0 {
        CGEventType::LeftMouseDragged
    } else if buttons & 4 != 0 {
        CGEventType::RightMouseDragged
    } else if buttons & 2 != 0 {
        CGEventType::OtherMouseDragged
    } else {
        CGEventType::MouseMoved
    }
}

impl InputSink for MacInputSink {
    fn pointer(&mut self, buttons: u8, x: u16, y: u16) {
        let point = self.host_point(x, y);
        self.apply_pointer(buttons, point);
    }

    fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, scroll_x: i16, scroll_y: i16) {
        // Deltas are framebuffer pixels, so they scale into display points.
        let scale_x = self.bounds.width / f64::from(self.frame_width.max(1));
        let scale_y = self.bounds.height / f64::from(self.frame_height.max(1));
        let current =
            CGEvent::new(None).map_or(self.last_point, |event| CGEvent::location(Some(&event)));
        let target = CGPoint {
            x: (current.x + f64::from(dx) * scale_x)
                .clamp(self.bounds.x, self.bounds.x + self.bounds.width - 1.0),
            y: (current.y + f64::from(dy) * scale_y)
                .clamp(self.bounds.y, self.bounds.y + self.bounds.height - 1.0),
        };
        self.apply_pointer(buttons, target);
        if scroll_x != 0 || scroll_y != 0 {
            Self::post_scroll(scroll_x, scroll_y, target);
        }
    }

    fn scroll(&mut self, scroll_x: i16, scroll_y: i16) {
        Self::post_scroll(scroll_x, scroll_y, self.last_point);
    }

    fn key(&mut self, down: bool, keysym: u32) {
        let Some(mapping) = key_map().get(&keysym).copied() else {
            // Non-ASCII keysyms (Arabic text, dead keys) have no virtual-key
            // code; they go through the unicode path, as `Input.swift` does.
            crate::ffi_event::post_unicode(keysym, down, self.current_flags());
            return;
        };
        let code = mapping.code;
        if MODIFIER_CODES.contains(&code) {
            if down {
                self.modifiers.insert(code);
            } else {
                self.modifiers.remove(&code);
            }
        } else if down {
            self.pressed_keys.insert(code);
        } else {
            self.pressed_keys.remove(&code);
        }
        let mut flags = self.current_flags();
        if mapping.shift {
            flags.insert(CGEventFlags::MaskShift);
        }
        Self::post_key(code, down, flags);
    }

    fn release_all(&mut self) {
        if self.pressed_buttons != 0 {
            for bit in [1u8, 4, 2] {
                if self.pressed_buttons & bit != 0 {
                    Self::post_mouse(up_type(bit), self.last_point, cg_button(bit));
                }
            }
            self.pressed_buttons = 0;
        }
        for code in std::mem::take(&mut self.pressed_keys) {
            let flags = self.current_flags();
            Self::post_key(code, false, flags);
        }
        // Release each modifier with the flags of the modifiers still held, as
        // `Input.swift` does, so a chord cannot stay latched.
        let modifiers: Vec<u16> = self.modifiers.iter().copied().collect();
        for code in modifiers {
            let mut flags = self.current_flags();
            match code {
                56 | 60 => flags.remove(CGEventFlags::MaskShift),
                59 | 62 => flags.remove(CGEventFlags::MaskControl),
                58 | 61 => flags.remove(CGEventFlags::MaskAlternate),
                55 | 54 => flags.remove(CGEventFlags::MaskCommand),
                _ => {}
            }
            Self::post_key(code, false, flags);
            self.modifiers.remove(&code);
        }
    }

    fn touch(&mut self, event: &oyna_protocol::TouchEvent) {
        // macOS has no synthetic touch injection API (D5): map primary contact (touch_id 0) to pointer.
        if event.touch_id == 0 {
            let point = self.host_point(event.x, event.y);
            let buttons = match event.action {
                0 /* Down */ | 1 /* Move */ => 1,
                _ /* Up, Cancel */ => 0,
            };
            self.apply_pointer(buttons, point);
        }
    }

    fn pen(&mut self, event: &oyna_protocol::PenEvent) {
        // macOS has no synthetic digitizer injection API (D5): map pen to pointer.
        let point = self.host_point(event.x, event.y);
        let button = if event.buttons & oyna_protocol::PEN_BUTTON_BARREL != 0 {
            4 // VNC right button (2 is middle)
        } else {
            u8::from(event.buttons & oyna_protocol::PEN_BUTTON_ERASER == 0)
        };
        let buttons = match event.action {
            0 /* Down */ => button,
            1 /* Move */ if event.pressure > 0 => button,
            _ /* Up, Hover */ => 0,
        };
        self.apply_pointer(buttons, point);
    }
}

impl Drop for MacInputSink {
    fn drop(&mut self) {
        // A cancelled session can skip the engine's normal release_all.
        // Only release inputs this sink still owns.
        self.release_all();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_and_digit_the_viewer_sends_has_a_key_code() {
        let map = key_map();
        for lower in b'a'..=b'z' {
            let lower = u32::from(lower);
            assert!(map.contains_key(&lower), "missing {lower:#x}");
            assert!(
                map.contains_key(&(lower - 0x20)),
                "missing upper {lower:#x}"
            );
        }
        for digit in b'0'..=b'9' {
            assert!(map.contains_key(&u32::from(digit)));
        }
        for keysym in [
            keymap::SPACE,
            keymap::RETURN,
            keymap::TAB,
            keymap::ESCAPE,
            keymap::BACKSPACE,
            keymap::DELETE,
            keymap::LEFT,
            keymap::RIGHT,
            keymap::UP,
            keymap::DOWN,
            keymap::F1,
            keymap::F12,
            keymap::SHIFT_L,
            keymap::CONTROL_L,
            keymap::MAC_COMMAND_L,
            keymap::MAC_OPTION_L,
        ] {
            assert!(map.contains_key(&keysym), "missing keysym {keysym:#x}");
        }
    }

    #[test]
    fn letters_map_to_the_swift_hosts_physical_keys() {
        let map = key_map();
        assert_eq!(map[&u32::from(b'a')].code, 0);
        assert_eq!(map[&u32::from(b'q')].code, 12);
        assert_eq!(map[&u32::from(b'm')].code, 46);
        assert!(map[&u32::from(b'A')].shift);
        assert!(!map[&u32::from(b'a')].shift);
        // Return and Delete keep the Swift host's codes.
        assert_eq!(map[&keymap::RETURN].code, 36);
        assert_eq!(map[&keymap::DELETE].code, 117);
    }

    #[test]
    fn shifted_punctuation_carries_the_shift_flag() {
        let map = key_map();
        assert_eq!(map[&0x2F].code, 44);
        assert!(!map[&0x2F].shift);
        assert_eq!(map[&0x3F].code, 44);
        assert!(map[&0x3F].shift);
    }

    #[test]
    fn pixels_map_to_display_points_with_the_display_origin() {
        let bounds = DisplayBounds {
            x: -1920.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        let point = bounds.host_point(960, 540, 1920, 1080);
        assert!((point.x + 960.0).abs() < f64::EPSILON);
        assert!((point.y - 540.0).abs() < f64::EPSILON);
        // A 720p stream of a 4K desktop still lands on the desktop's points.
        let retina = DisplayBounds {
            x: 0.0,
            y: 0.0,
            width: 1512.0,
            height: 982.0,
        };
        let point = retina.host_point(1280, 720, 1280, 720);
        assert!((point.x - 1512.0).abs() < f64::EPSILON);
    }

    #[test]
    fn button_transitions_follow_the_vnc_mask() {
        assert_eq!(first_button(1), Some(1));
        assert_eq!(first_button(2), Some(2));
        assert_eq!(first_button(4), Some(4));
        assert_eq!(first_button(6), Some(4));
        assert_eq!(first_button(0), None);
        assert_eq!(cg_button(4), CGMouseButton::Right);
        assert_eq!(cg_button(2), CGMouseButton::Center);
        assert_eq!(cg_button(1), CGMouseButton::Left);
    }

    #[test]
    fn move_type_follows_the_held_button() {
        assert_eq!(move_type(0), CGEventType::MouseMoved);
        assert_eq!(move_type(1), CGEventType::LeftMouseDragged);
        assert_eq!(move_type(4), CGEventType::RightMouseDragged);
        assert_eq!(move_type(2), CGEventType::OtherMouseDragged);
    }

    #[test]
    fn modifier_flags_follow_the_held_modifier_codes() {
        let mut sink = MacInputSink::new(DisplayBounds::pixels(100, 100), 100, 100);
        assert_eq!(sink.current_flags(), CGEventFlags::empty());
        sink.modifiers.insert(56);
        assert!(sink.current_flags().contains(CGEventFlags::MaskShift));
        sink.modifiers.insert(55);
        assert!(sink.current_flags().contains(CGEventFlags::MaskCommand));
        sink.modifiers.clear();
        sink.modifiers.insert(62);
        assert!(sink.current_flags().contains(CGEventFlags::MaskControl));
        sink.modifiers.clear();
        sink.modifiers.insert(61);
        assert!(sink.current_flags().contains(CGEventFlags::MaskAlternate));
    }

    #[test]
    fn touch_and_pen_events_map_to_pointer_actions() {
        let mut sink = MacInputSink::new(DisplayBounds::pixels(1920, 1080), 1920, 1080);
        let touch_down = oyna_protocol::TouchEvent {
            touch_id: 0,
            x: 500,
            y: 400,
            action: oyna_protocol::TouchAction::Down.wire_id(),
            pressure: 1000,
            major_axis: 10,
            minor_axis: 10,
        };
        sink.touch(&touch_down);
        assert_eq!(sink.pressed_buttons, 1);
        assert_eq!(sink.last_point.x, 500.0);
        assert_eq!(sink.last_point.y, 400.0);

        let touch_up = oyna_protocol::TouchEvent {
            touch_id: 0,
            x: 500,
            y: 400,
            action: oyna_protocol::TouchAction::Up.wire_id(),
            pressure: 0,
            major_axis: 10,
            minor_axis: 10,
        };
        sink.touch(&touch_up);
        assert_eq!(sink.pressed_buttons, 0);

        let pen_down = oyna_protocol::PenEvent {
            x: 300,
            y: 200,
            pressure: 2048,
            tilt_x: 0,
            tilt_y: 0,
            buttons: oyna_protocol::PEN_BUTTON_BARREL,
            action: oyna_protocol::PenAction::Down.wire_id(),
        };
        sink.pen(&pen_down);
        assert_eq!(sink.pressed_buttons, 4);
        assert_eq!(sink.last_point.x, 300.0);
        assert_eq!(sink.last_point.y, 200.0);
        sink.pen(&oyna_protocol::PenEvent {
            action: oyna_protocol::PenAction::Up.wire_id(),
            pressure: 0,
            ..pen_down
        });
        assert_eq!(sink.pressed_buttons, 0);
        drop(sink);
        assert_eq!(
            crate::ffi_event::take_events(),
            [
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
            ]
        );
    }

    #[test]
    fn dropping_a_sink_releases_a_held_middle_button_exactly_once() {
        let mut sink = MacInputSink::new(DisplayBounds::pixels(100, 100), 100, 100);
        sink.pointer(2, 50, 50);
        drop(sink);
        assert_eq!(
            crate::ffi_event::take_events(),
            [CGEventType::OtherMouseDown, CGEventType::OtherMouseUp]
        );
    }
}
