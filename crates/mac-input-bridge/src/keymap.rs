//! Complete DOM `KeyboardEvent.code` and character to X11 / macOS RFB `keysym` mapping table.

pub const BACKSPACE: u32 = 0xFF08;
pub const TAB: u32 = 0xFF09;
pub const RETURN: u32 = 0xFF0D;
pub const PAUSE: u32 = 0xFF13;
pub const SCROLL_LOCK: u32 = 0xFF14;
pub const ESCAPE: u32 = 0xFF1B;
pub const PRINT: u32 = 0xFF61;
pub const INSERT: u32 = 0xFF63;
pub const MENU: u32 = 0xFF67;
pub const NUM_LOCK: u32 = 0xFF7F;
pub const DELETE: u32 = 0xFFFF;

pub const HOME: u32 = 0xFF50;
pub const LEFT: u32 = 0xFF51;
pub const UP: u32 = 0xFF52;
pub const RIGHT: u32 = 0xFF53;
pub const DOWN: u32 = 0xFF54;
pub const PAGE_UP: u32 = 0xFF55;
pub const PAGE_DOWN: u32 = 0xFF56;
pub const END: u32 = 0xFF57;

pub const F1: u32 = 0xFFBE;
pub const F2: u32 = 0xFFBF;
pub const F3: u32 = 0xFFC0;
pub const F4: u32 = 0xFFC1;
pub const F5: u32 = 0xFFC2;
pub const F6: u32 = 0xFFC3;
pub const F7: u32 = 0xFFC4;
pub const F8: u32 = 0xFFC5;
pub const F9: u32 = 0xFFC6;
pub const F10: u32 = 0xFFC7;
pub const F11: u32 = 0xFFC8;
pub const F12: u32 = 0xFFC9;
pub const F13: u32 = 0xFFCA;
pub const F14: u32 = 0xFFCB;
pub const F15: u32 = 0xFFCC;
pub const F16: u32 = 0xFFCD;
pub const F17: u32 = 0xFFCE;
pub const F18: u32 = 0xFFCF;
pub const F19: u32 = 0xFFD0;
pub const F20: u32 = 0xFFD1;

pub const SHIFT_L: u32 = 0xFFE1;
pub const SHIFT_R: u32 = 0xFFE2;
pub const CONTROL_L: u32 = 0xFFE3;
pub const CONTROL_R: u32 = 0xFFE4;
pub const CAPS_LOCK: u32 = 0xFFE5;
pub const MAC_COMMAND_L: u32 = 0xFFE7;
pub const MAC_COMMAND_R: u32 = 0xFFE8;
pub const MAC_OPTION_L: u32 = 0xFFE9;
pub const MAC_OPTION_R: u32 = 0xFFEA;
pub const SUPER_L: u32 = 0xFFEB;
pub const SUPER_R: u32 = 0xFFEC;
pub const SPACE: u32 = 0x0020;

pub fn map_special_dom_code(dom_code: &str) -> Option<u32> {
    match dom_code {
        "Backspace" => Some(BACKSPACE),
        "Tab" => Some(TAB),
        "Enter" | "NumpadEnter" => Some(RETURN),
        "Escape" => Some(ESCAPE),
        "Delete" => Some(DELETE),
        "Insert" => Some(INSERT),
        "Pause" => Some(PAUSE),
        "ScrollLock" => Some(SCROLL_LOCK),
        "PrintScreen" => Some(PRINT),
        "ContextMenu" => Some(MENU),
        "NumLock" => Some(NUM_LOCK),
        "CapsLock" => Some(CAPS_LOCK),
        "Home" => Some(HOME),
        "End" => Some(END),
        "PageUp" => Some(PAGE_UP),
        "PageDown" => Some(PAGE_DOWN),
        "ArrowLeft" => Some(LEFT),
        "ArrowUp" => Some(UP),
        "ArrowRight" => Some(RIGHT),
        "ArrowDown" => Some(DOWN),
        "F1" => Some(F1),
        "F2" => Some(F2),
        "F3" => Some(F3),
        "F4" => Some(F4),
        "F5" => Some(F5),
        "F6" => Some(F6),
        "F7" => Some(F7),
        "F8" => Some(F8),
        "F9" => Some(F9),
        "F10" => Some(F10),
        "F11" => Some(F11),
        "F12" => Some(F12),
        "F13" => Some(F13),
        "F14" => Some(F14),
        "F15" => Some(F15),
        "F16" => Some(F16),
        "F17" => Some(F17),
        "F18" => Some(F18),
        "F19" => Some(F19),
        "F20" => Some(F20),
        "ShiftLeft" => Some(SHIFT_L),
        "ShiftRight" => Some(SHIFT_R),
        "Space" => Some(SPACE),
        "Numpad0" => Some(u32::from(b'0')),
        "Numpad1" => Some(u32::from(b'1')),
        "Numpad2" => Some(u32::from(b'2')),
        "Numpad3" => Some(u32::from(b'3')),
        "Numpad4" => Some(u32::from(b'4')),
        "Numpad5" => Some(u32::from(b'5')),
        "Numpad6" => Some(u32::from(b'6')),
        "Numpad7" => Some(u32::from(b'7')),
        "Numpad8" => Some(u32::from(b'8')),
        "Numpad9" => Some(u32::from(b'9')),
        "NumpadAdd" => Some(u32::from(b'+')),
        "NumpadSubtract" => Some(u32::from(b'-')),
        "NumpadMultiply" => Some(u32::from(b'*')),
        "NumpadDivide" => Some(u32::from(b'/')),
        "NumpadDecimal" => Some(u32::from(b'.')),
        _ => None,
    }
}

/// Fallback translation for alphanumeric and punctuation DOM codes
/// ensuring key combinations work even when local IME or Option modifier alters key_char.
pub fn map_physical_dom_code(dom_code: &str, shift: bool) -> Option<u32> {
    if let Some(stripped) = dom_code.strip_prefix("Key") {
        if stripped.len() == 1 {
            let ch = stripped.chars().next()?;
            return if shift {
                Some(u32::from(ch.to_ascii_uppercase() as u8))
            } else {
                Some(u32::from(ch.to_ascii_lowercase() as u8))
            };
        }
    }

    if let Some(stripped) = dom_code.strip_prefix("Digit") {
        if stripped.len() == 1 {
            let ch = stripped.chars().next()?;
            if !shift {
                return Some(u32::from(ch as u8));
            }
            return match ch {
                '1' => Some(u32::from(b'!')),
                '2' => Some(u32::from(b'@')),
                '3' => Some(u32::from(b'#')),
                '4' => Some(u32::from(b'$')),
                '5' => Some(u32::from(b'%')),
                '6' => Some(u32::from(b'^')),
                '7' => Some(u32::from(b'&')),
                '8' => Some(u32::from(b'*')),
                '9' => Some(u32::from(b'(')),
                '0' => Some(u32::from(b')')),
                _ => None,
            };
        }
    }

    match dom_code {
        "Minus" => Some(if shift {
            u32::from(b'_')
        } else {
            u32::from(b'-')
        }),
        "Equal" => Some(if shift {
            u32::from(b'+')
        } else {
            u32::from(b'=')
        }),
        "BracketLeft" => Some(if shift {
            u32::from(b'{')
        } else {
            u32::from(b'[')
        }),
        "BracketRight" => Some(if shift {
            u32::from(b'}')
        } else {
            u32::from(b']')
        }),
        "Backslash" => Some(if shift {
            u32::from(b'|')
        } else {
            u32::from(b'\\')
        }),
        "Semicolon" => Some(if shift {
            u32::from(b':')
        } else {
            u32::from(b';')
        }),
        "Quote" => Some(if shift {
            u32::from(b'"')
        } else {
            u32::from(b'\'')
        }),
        "Backquote" => Some(if shift {
            u32::from(b'~')
        } else {
            u32::from(b'`')
        }),
        "Comma" => Some(if shift {
            u32::from(b'<')
        } else {
            u32::from(b',')
        }),
        "Period" => Some(if shift {
            u32::from(b'>')
        } else {
            u32::from(b'.')
        }),
        "Slash" => Some(if shift {
            u32::from(b'?')
        } else {
            u32::from(b'/')
        }),
        _ => None,
    }
}
