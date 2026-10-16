//! RFB / X11 Keysym to Windows Virtual-Key translation table.

/// Translates an X11/RFB keysym into a Windows Virtual-Key code (VK_*) if known.
#[must_use]
pub fn keysym_to_win_vk(keysym: u32) -> Option<u16> {
    // Standard ASCII characters
    match keysym {
        0x0020 => Some(0x20),                                     // Space
        0x0030..=0x0039 | 0x0041..=0x005A => Some(keysym as u16), // '0'-'9', 'A'-'Z'
        0x0061..=0x007A => Some((keysym - 0x20) as u16),          // 'a'-'z' -> VK_A-VK_Z

        // Control characters
        0xFF08 => Some(0x08), // Backspace (VK_BACK)
        0xFF09 => Some(0x09), // Tab (VK_TAB)
        0xFF0D => Some(0x0D), // Return / Enter (VK_RETURN)
        0xFF1B => Some(0x1B), // Escape (VK_ESCAPE)
        0xFFFF => Some(0x2E), // Delete (VK_DELETE)

        // Navigation
        0xFF50 => Some(0x24), // Home (VK_HOME)
        0xFF51 => Some(0x25), // Left (VK_LEFT)
        0xFF52 => Some(0x26), // Up (VK_UP)
        0xFF53 => Some(0x27), // Right (VK_RIGHT)
        0xFF54 => Some(0x28), // Down (VK_DOWN)
        0xFF55 => Some(0x21), // Prior / Page Up (VK_PRIOR)
        0xFF56 => Some(0x22), // Next / Page Down (VK_NEXT)
        0xFF57 => Some(0x23), // End (VK_END)
        0xFF63 => Some(0x2D), // Insert (VK_INSERT)

        // Modifiers
        0xFFE1 => Some(0xA0),          // Left Shift (VK_LSHIFT)
        0xFFE2 => Some(0xA1),          // Right Shift (VK_RSHIFT)
        0xFFE3 => Some(0xA2),          // Left Control (VK_LCONTROL)
        0xFFE4 => Some(0xA3),          // Right Control (VK_RCONTROL)
        0xFFE9 => Some(0xA4),          // Left Alt/Option (VK_LMENU)
        0xFFEA => Some(0xA5),          // Right Alt/Option (VK_RMENU)
        0xFFEB | 0xFFE7 => Some(0x5B), // Left Super/Command (VK_LWIN)
        0xFFEC | 0xFFE8 => Some(0x5C), // Right Super/Command (VK_RWIN)
        0xFFE5 => Some(0x14),          // Caps Lock (VK_CAPITAL)

        // Function keys F1 - F12
        0xFFBE => Some(0x70), // F1
        0xFFBF => Some(0x71), // F2
        0xFFC0 => Some(0x72), // F3
        0xFFC1 => Some(0x73), // F4
        0xFFC2 => Some(0x74), // F5
        0xFFC3 => Some(0x75), // F6
        0xFFC4 => Some(0x76), // F7
        0xFFC5 => Some(0x77), // F8
        0xFFC6 => Some(0x78), // F9
        0xFFC7 => Some(0x79), // F10
        0xFFC8 => Some(0x7A), // F11
        0xFFC9 => Some(0x7B), // F12

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_keysym_ascii_letters() {
        assert_eq!(keysym_to_win_vk(0x0061), Some(0x41)); // 'a' -> VK_A
        assert_eq!(keysym_to_win_vk(0x0041), Some(0x41)); // 'A' -> VK_A
        assert_eq!(keysym_to_win_vk(0x0035), Some(0x35)); // '5' -> VK_5
    }

    #[test]
    fn test_keysym_modifiers() {
        assert_eq!(keysym_to_win_vk(0xFFE1), Some(0xA0)); // LSHIFT
        assert_eq!(keysym_to_win_vk(0xFFE3), Some(0xA2)); // LCONTROL
        assert_eq!(keysym_to_win_vk(0xFFE9), Some(0xA4)); // LMENU / LALT
        assert_eq!(keysym_to_win_vk(0xFFEB), Some(0x5B)); // LWIN
    }

    #[test]
    fn test_keysym_navigation() {
        assert_eq!(keysym_to_win_vk(0xFF51), Some(0x25)); // LEFT
        assert_eq!(keysym_to_win_vk(0xFF52), Some(0x26)); // UP
        assert_eq!(keysym_to_win_vk(0xFF53), Some(0x27)); // RIGHT
        assert_eq!(keysym_to_win_vk(0xFF54), Some(0x28)); // DOWN
        assert_eq!(keysym_to_win_vk(0xFF0D), Some(0x0D)); // RETURN
    }
}
