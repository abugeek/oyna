//! Complete DOM `KeyboardEvent.code` and character to X11 / macOS RFB `keysym` mapping table.

pub const BACKSPACE: u32 = 0xFF08;
pub const TAB: u32 = 0xFF09;
pub const RETURN: u32 = 0xFF0D;
pub const ESCAPE: u32 = 0xFF1B;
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

pub const SHIFT_L: u32 = 0xFFE1;
pub const SHIFT_R: u32 = 0xFFE2;
pub const CONTROL_L: u32 = 0xFFE3;
pub const CONTROL_R: u32 = 0xFFE4;
pub const MAC_COMMAND_L: u32 = 0xFFE7;
pub const MAC_COMMAND_R: u32 = 0xFFE8;
pub const MAC_OPTION_L: u32 = 0xFFE9;
pub const MAC_OPTION_R: u32 = 0xFFEA;
pub const SPACE: u32 = 0x0020;

pub fn map_special_dom_code(dom_code: &str) -> Option<u32> {
    match dom_code {
        "Backspace" => Some(BACKSPACE),
        "Tab" => Some(TAB),
        "Enter" | "NumpadEnter" => Some(RETURN),
        "Escape" => Some(ESCAPE),
        "Delete" => Some(DELETE),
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
        "ShiftLeft" => Some(SHIFT_L),
        "ShiftRight" => Some(SHIFT_R),
        "Space" => Some(SPACE),
        _ => None,
    }
}
