//! Low-latency OS Input Synthesis & Guest Permission Gating
//!
//! Synthesizes mouse movements, clicks, wheel scrolls, and keyboard events using
//! OS-native input APIs (Win32 `SendInput`), with stateful tracking to release all keys on exit.

#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::borrow_as_ptr,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::unnecessary_mut_passed
)]

pub mod keysym;

/// Magic `SendInput` extra info. The native Windows overlay ignores messages
/// carrying this tag so same-machine (loopback) injection cannot feed back into
/// the viewer as new input. The value is ASCII "ORCH".
pub const INJECTED_INPUT_EXTRA_INFO: usize = 0x4F52_4348;

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Per-guest interaction permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestPermission {
    pub allow_mouse: bool,
    pub allow_keyboard: bool,
    pub allow_clipboard: bool,
}

impl Default for GuestPermission {
    fn default() -> Self {
        Self {
            allow_mouse: true,
            allow_keyboard: true,
            allow_clipboard: true,
        }
    }
}

/// OS-native input injector with stateful key tracking and permission enforcement.
#[derive(Debug)]
pub struct InputInjector {
    screen_x: i32,
    screen_y: i32,
    screen_width: u32,
    screen_height: u32,
    last_button_mask: u8,
    pressed_keys: HashSet<u16>,
}

impl InputInjector {
    /// Create a new injector bound to a specific monitor's virtual desktop coordinates.
    pub fn new(screen_x: i32, screen_y: i32, screen_width: u32, screen_height: u32) -> Self {
        Self {
            screen_x,
            screen_y,
            screen_width,
            screen_height,
            last_button_mask: 0,
            pressed_keys: HashSet::new(),
        }
    }

    /// Update target screen bounds if display resolution or placement changes.
    pub fn update_bounds(
        &mut self,
        screen_x: i32,
        screen_y: i32,
        screen_width: u32,
        screen_height: u32,
    ) {
        self.screen_x = screen_x;
        self.screen_y = screen_y;
        self.screen_width = screen_width;
        self.screen_height = screen_height;
    }

    /// Inject an RFB pointer event (button state + absolute x/y).
    pub fn inject_pointer(
        &mut self,
        button_mask: u8,
        x: u16,
        y: u16,
        permission: &GuestPermission,
    ) {
        if !permission.allow_mouse {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
                MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
                MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
                MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN,
            };

            unsafe {
                let v_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let v_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let v_w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                let v_h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

                // Target pixel in absolute virtual screen coords
                let abs_x = self.screen_x + i32::from(x).min(self.screen_width as i32 - 1);
                let abs_y = self.screen_y + i32::from(y).min(self.screen_height as i32 - 1);

                // Normalized 0..65535 coordinate space
                let norm_x = ((abs_x - v_x) * 65535) / v_w;
                let norm_y = ((abs_y - v_y) * 65535) / v_h;

                let mut inputs = Vec::new();

                // 1. Mouse move
                let mut move_input: INPUT = std::mem::zeroed();
                move_input.r#type = INPUT_MOUSE;
                move_input.Anonymous.mi = MOUSEINPUT {
                    dx: norm_x,
                    dy: norm_y,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
                };
                inputs.push(move_input);

                // 2. Buttons: Left (bit 0)
                let prev_l = (self.last_button_mask & 1) != 0;
                let curr_l = (button_mask & 1) != 0;
                if !prev_l && curr_l {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_LEFTDOWN, 0));
                } else if prev_l && !curr_l {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_LEFTUP, 0));
                }

                // Middle (bit 1)
                let prev_m = (self.last_button_mask & 2) != 0;
                let curr_m = (button_mask & 2) != 0;
                if !prev_m && curr_m {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_MIDDLEDOWN, 0));
                } else if prev_m && !curr_m {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_MIDDLEUP, 0));
                }

                // Right (bit 2)
                let prev_r = (self.last_button_mask & 4) != 0;
                let curr_r = (button_mask & 4) != 0;
                if !prev_r && curr_r {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_RIGHTDOWN, 0));
                } else if prev_r && !curr_r {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_RIGHTUP, 0));
                }

                // Vertical scroll: Wheel Up (bit 3), Wheel Down (bit 4)
                if (button_mask & 8) != 0 {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_WHEEL, 120));
                }
                if (button_mask & 16) != 0 {
                    inputs.push(make_mouse_input(
                        norm_x,
                        norm_y,
                        MOUSEEVENTF_WHEEL,
                        (-120i32) as u32,
                    ));
                }

                // Horizontal scroll: Wheel Left (bit 5), Wheel Right (bit 6)
                if (button_mask & 32) != 0 {
                    inputs.push(make_mouse_input(
                        norm_x,
                        norm_y,
                        MOUSEEVENTF_HWHEEL,
                        (-120i32) as u32,
                    ));
                }
                if (button_mask & 64) != 0 {
                    inputs.push(make_mouse_input(norm_x, norm_y, MOUSEEVENTF_HWHEEL, 120));
                }

                if !inputs.is_empty() {
                    SendInput(
                        inputs.len() as u32,
                        inputs.as_mut_ptr(),
                        std::mem::size_of::<INPUT>() as i32,
                    );
                }
            }
        }

        self.last_button_mask = button_mask;
    }

    /// Inject relative (raw) mouse motion for pointer-locked gaming sessions.
    ///
    /// The deltas are in native host pixels. Buttons are edge-detected against
    /// the same state used by absolute injection, so switching modes mid-button
    /// press does not leave a button stuck.
    pub fn inject_relative_pointer(
        &mut self,
        button_mask: u8,
        dx: i16,
        dy: i16,
        scroll_x: i16,
        scroll_y: i16,
        permission: &GuestPermission,
    ) {
        if !permission.allow_mouse {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                SendInput, INPUT, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
                MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
                MOUSEEVENTF_MOVE_NOCOALESCE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
                MOUSEEVENTF_WHEEL,
            };

            let mut inputs = Vec::new();

            if dx != 0 || dy != 0 {
                inputs.push(make_relative_mouse_input(
                    i32::from(dx),
                    i32::from(dy),
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE,
                    0,
                ));
            }

            let prev_l = (self.last_button_mask & 1) != 0;
            let curr_l = (button_mask & 1) != 0;
            if !prev_l && curr_l {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_LEFTDOWN, 0));
            } else if prev_l && !curr_l {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_LEFTUP, 0));
            }

            let prev_m = (self.last_button_mask & 2) != 0;
            let curr_m = (button_mask & 2) != 0;
            if !prev_m && curr_m {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_MIDDLEDOWN, 0));
            } else if prev_m && !curr_m {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_MIDDLEUP, 0));
            }

            let prev_r = (self.last_button_mask & 4) != 0;
            let curr_r = (button_mask & 4) != 0;
            if !prev_r && curr_r {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_RIGHTDOWN, 0));
            } else if prev_r && !curr_r {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_RIGHTUP, 0));
            }

            if scroll_y > 0 {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_WHEEL, 120));
            } else if scroll_y < 0 {
                inputs.push(make_relative_mouse_input(
                    0,
                    0,
                    MOUSEEVENTF_WHEEL,
                    (-120i32) as u32,
                ));
            }
            if scroll_x > 0 {
                inputs.push(make_relative_mouse_input(0, 0, MOUSEEVENTF_HWHEEL, 120));
            } else if scroll_x < 0 {
                inputs.push(make_relative_mouse_input(
                    0,
                    0,
                    MOUSEEVENTF_HWHEEL,
                    (-120i32) as u32,
                ));
            }

            if !inputs.is_empty() {
                unsafe {
                    SendInput(
                        inputs.len() as u32,
                        inputs.as_mut_ptr(),
                        std::mem::size_of::<INPUT>() as i32,
                    );
                }
            }
        }

        self.last_button_mask = button_mask;
    }

    /// Inject an RFB key event (down/up + X11 keysym).
    pub fn inject_key(&mut self, down: bool, keysym: u32, permission: &GuestPermission) {
        if !permission.allow_keyboard {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
                KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
            };

            // Shift/Ctrl/Alt/Command must be injected as the generic modifier VK
            // with its physical scan code. SendInput accepts VK_LSHIFT (0xA0)
            // and the low-level hook sees it, but Windows' ToUnicode translation
            // does not treat it as a held modifier, so Shift+A arrives as 'a'.
            let modifier = match keysym {
                0xFFE1 => Some((0x10u16, 0x2Au16, 0u32)), // Left Shift
                0xFFE2 => Some((0x10, 0x36, 0)),          // Right Shift
                0xFFE3 => Some((0x11, 0x1D, 0)),          // Left Control
                0xFFE4 => Some((0x11, 0x1D, KEYEVENTF_EXTENDEDKEY)), // Right Control
                0xFFE9 => Some((0x12, 0x38, 0)),          // Left Option / Alt
                0xFFEA => Some((0x12, 0x38, KEYEVENTF_EXTENDEDKEY)), // Right Option
                0xFFE7 => Some((0x5B, 0x5B, KEYEVENTF_EXTENDEDKEY)), // Left Command
                0xFFE8 => Some((0x5C, 0x5C, KEYEVENTF_EXTENDEDKEY)), // Right Command
                _ => None,
            };

            if let Some((vk, scan, extra)) = modifier {
                if down {
                    self.pressed_keys.insert(vk);
                } else {
                    self.pressed_keys.remove(&vk);
                }
                unsafe {
                    let mut input: INPUT = std::mem::zeroed();
                    input.r#type = INPUT_KEYBOARD;
                    input.Anonymous.ki = KEYBDINPUT {
                        wVk: 0,
                        wScan: scan,
                        dwFlags: KEYEVENTF_SCANCODE
                            | extra
                            | if down { 0 } else { KEYEVENTF_KEYUP },
                        time: 0,
                        dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
                    };
                    SendInput(1, &mut input, std::mem::size_of::<INPUT>() as i32);
                }
            } else if let Some(vk) = keysym::keysym_to_win_vk(keysym) {
                if down {
                    self.pressed_keys.insert(vk);
                } else {
                    self.pressed_keys.remove(&vk);
                }

                unsafe {
                    let mut input: INPUT = std::mem::zeroed();
                    input.r#type = INPUT_KEYBOARD;
                    input.Anonymous.ki = KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: if down { 0 } else { KEYEVENTF_KEYUP },
                        time: 0,
                        dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
                    };
                    SendInput(1, &mut input, std::mem::size_of::<INPUT>() as i32);
                }
            } else if down && (0x20..=0xFFFF).contains(&keysym) {
                // Unicode character input fallback
                unsafe {
                    let mut input: INPUT = std::mem::zeroed();
                    input.r#type = INPUT_KEYBOARD;
                    input.Anonymous.ki = KEYBDINPUT {
                        wVk: 0,
                        wScan: keysym as u16,
                        dwFlags: KEYEVENTF_UNICODE,
                        time: 0,
                        dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
                    };
                    SendInput(1, &mut input, std::mem::size_of::<INPUT>() as i32);
                }
            }
        }
    }

    /// Cleanly release all currently held keys and mouse buttons.
    pub fn release_all(&mut self) {
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTUP,
                MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTUP,
            };

            let mut inputs = Vec::new();

            // Release all held keys
            for &vk in &self.pressed_keys {
                unsafe {
                    let mut input: INPUT = std::mem::zeroed();
                    input.r#type = INPUT_KEYBOARD;
                    input.Anonymous.ki = KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
                    };
                    inputs.push(input);
                }
            }

            // Release held mouse buttons
            if (self.last_button_mask & 1) != 0 {
                inputs.push(make_mouse_input(0, 0, MOUSEEVENTF_LEFTUP, 0));
            }
            if (self.last_button_mask & 2) != 0 {
                inputs.push(make_mouse_input(0, 0, MOUSEEVENTF_MIDDLEUP, 0));
            }
            if (self.last_button_mask & 4) != 0 {
                inputs.push(make_mouse_input(0, 0, MOUSEEVENTF_RIGHTUP, 0));
            }

            if !inputs.is_empty() {
                unsafe {
                    SendInput(
                        inputs.len() as u32,
                        inputs.as_mut_ptr(),
                        std::mem::size_of::<INPUT>() as i32,
                    );
                }
            }
        }

        self.pressed_keys.clear();
        self.last_button_mask = 0;
    }
}

impl Drop for InputInjector {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(target_os = "windows")]
fn make_relative_mouse_input(
    dx: i32,
    dy: i32,
    flags: u32,
    data: u32,
) -> windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, MOUSEINPUT};

    unsafe {
        let mut input: INPUT = std::mem::zeroed();
        input.r#type = INPUT_MOUSE;
        input.Anonymous.mi = MOUSEINPUT {
            dx,
            dy,
            mouseData: data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
        };
        input
    }
}

#[cfg(target_os = "windows")]
fn make_mouse_input(
    norm_x: i32,
    norm_y: i32,
    flags: u32,
    data: u32,
) -> windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT,
    };

    unsafe {
        let mut input: INPUT = std::mem::zeroed();
        input.r#type = INPUT_MOUSE;
        input.Anonymous.mi = MOUSEINPUT {
            dx: norm_x,
            dy: norm_y,
            mouseData: data,
            dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
        };
        input
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_guest_permission_default_allows_all() {
        let perm = GuestPermission::default();
        assert!(perm.allow_mouse);
        assert!(perm.allow_keyboard);
        assert!(perm.allow_clipboard);
    }

    #[test]
    fn test_injector_creation_and_bounds_update() {
        let mut injector = InputInjector::new(0, 0, 1920, 1080);
        assert_eq!(injector.screen_width, 1920);
        injector.update_bounds(1920, 0, 2560, 1440);
        assert_eq!(injector.screen_x, 1920);
        assert_eq!(injector.screen_width, 2560);
    }
}
