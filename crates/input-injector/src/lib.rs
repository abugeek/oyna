//! Low-latency OS Input Synthesis & Guest Permission Gating
//!
//! Synthesizes mouse movements, clicks, wheel scrolls, and keyboard events using
//! OS-native input APIs (Win32 `SendInput`), with stateful tracking to release all keys on exit.

// Windows-only lints: `SendInput`, raw pointers and the Win32 integer fields
// are compiled out on other targets, so `expect` would be unfulfilled there.
#![allow(
    unsafe_code,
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

/// One held key, with the exact fields it was pressed with.
///
/// Releases must reuse the press flags: a modifier pressed as
/// `KEYEVENTF_SCANCODE` and released by `wVk` alone leaves the scan-code key
/// state stuck after a disconnect (RUST-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PressedKey {
    vk: u16,
    /// Zero when the press used `wVk` instead of a scan code.
    scan: u16,
    extended: bool,
}

/// The most fingers the synthetic touch device is created with.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MAX_TOUCHES: usize = 10;

/// One finger on the synthetic touch device, in virtual-desktop pixels.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TouchContact {
    id: u32,
    x: i32,
    y: i32,
    pressure: u16,
    major_axis: u16,
    minor_axis: u16,
}

/// What a finger does in one injected frame.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TouchPhase {
    /// It just touched down.
    Down,
    /// It is still down (moved or not).
    Hold,
    /// It lifted.
    Up,
    /// It was cancelled.
    Cancel,
}

/// The fingers that are down. Windows reads each injected touch frame as the
/// complete set of contacts, so a frame naming only the finger that moved
/// lifts every other one: a second finger used to cancel the first. Each
/// frame from here repeats every finger still down.
#[derive(Debug, Default)]
struct TouchFrame {
    down: Vec<TouchContact>,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl TouchFrame {
    /// Applies one wire event (`action`: 0 down, 1 move, 2 up, 3 cancel) and
    /// returns the full frame to inject. Empty when there is nothing to send
    /// (an up for a finger that is not down, or an eleventh finger).
    fn apply(&mut self, contact: TouchContact, action: u8) -> Vec<(TouchContact, TouchPhase)> {
        let known = self.down.iter().position(|c| c.id == contact.id);
        let phase = match (action, known) {
            (2 | 3, None) => return Vec::new(),
            (2, Some(_)) => TouchPhase::Up,
            (3, Some(_)) => TouchPhase::Cancel,
            (_, Some(_)) => TouchPhase::Hold,
            // A move for an unknown finger (its down was lost) starts it.
            (_, None) if self.down.len() >= MAX_TOUCHES => return Vec::new(),
            (_, None) => TouchPhase::Down,
        };
        match known {
            Some(index) => self.down[index] = contact,
            None => self.down.push(contact),
        }
        let frame = self
            .down
            .iter()
            .map(|c| {
                (
                    *c,
                    if c.id == contact.id {
                        phase
                    } else {
                        TouchPhase::Hold
                    },
                )
            })
            .collect();
        if matches!(phase, TouchPhase::Up | TouchPhase::Cancel) {
            self.down.retain(|c| c.id != contact.id);
        }
        frame
    }

    /// Forgets every finger.
    fn clear(&mut self) {
        self.down.clear();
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
    pressed_keys: HashSet<PressedKey>,
    #[cfg(target_os = "windows")]
    touch_device: Option<windows_sys::Win32::UI::Controls::HSYNTHETICPOINTERDEVICE>,
    #[cfg(target_os = "windows")]
    pen_device: Option<windows_sys::Win32::UI::Controls::HSYNTHETICPOINTERDEVICE>,
    /// Use real synthetic touch and pen devices when Windows offers them.
    /// Always true outside tests; the fallback test turns it off so it
    /// checks mouse emulation on any machine.
    #[cfg(target_os = "windows")]
    synthetic_pointer: bool,
    /// Fingers currently down on the synthetic touch device. Windows takes
    /// each injected touch frame as the full set of contacts, so every frame
    /// must repeat the fingers that did not move, or they are lifted.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    touches: TouchFrame,
}

// SAFETY: HSYNTHETICPOINTERDEVICE is an opaque Windows kernel handle;
// transferring ownership across threads is safe.
unsafe impl Send for InputInjector {}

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
            #[cfg(target_os = "windows")]
            touch_device: None,
            #[cfg(target_os = "windows")]
            pen_device: None,
            #[cfg(target_os = "windows")]
            synthetic_pointer: true,
            touches: TouchFrame::default(),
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

        #[cfg(not(target_os = "windows"))]
        {
            // No native pointer injection outside Windows.
            let _ = (x, y);
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                INPUT, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
                MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
                MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
                MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN,
            };

            // SAFETY: SendInput reads the valid INPUT array passed to it for
            // the duration of the call; no pointer escapes this block.
            unsafe {
                let v_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let v_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let v_w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                let v_h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

                // Target pixel in absolute virtual screen coords
                let abs_x = self.screen_x + i32::from(x).min(self.screen_width as i32 - 1);
                let abs_y = self.screen_y + i32::from(y).min(self.screen_height as i32 - 1);

                // Normalized 0..65535 coordinate space, aimed inside the target pixel.
                let norm_x = normalize_axis(abs_x - v_x, v_w);
                let norm_y = normalize_axis(abs_y - v_y, v_h);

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

        #[cfg(not(target_os = "windows"))]
        {
            // No native pointer injection outside Windows.
            let _ = (dx, dy, scroll_x, scroll_y);
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                INPUT, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
                MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
                MOUSEEVENTF_MOVE_NOCOALESCE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
                MOUSEEVENTF_WHEEL, SendInput,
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

            if scroll_y != 0 {
                inputs.push(make_relative_mouse_input(
                    0,
                    0,
                    MOUSEEVENTF_WHEEL,
                    wheel_units(scroll_y) as u32,
                ));
            }
            if scroll_x != 0 {
                inputs.push(make_relative_mouse_input(
                    0,
                    0,
                    MOUSEEVENTF_HWHEEL,
                    wheel_units(scroll_x) as u32,
                ));
            }

            if !inputs.is_empty() {
                // SAFETY: `inputs` is a live Vec of initialized INPUT values;
                // SendInput only reads it during this call.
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

    /// Inject a scroll at the current cursor position, keeping the delta's size.
    ///
    /// Deltas are the stream protocol's pixels (positive = up / right); see
    /// [`wheel_units`]. Does nothing when mouse input is not permitted.
    pub fn inject_scroll(&mut self, scroll_x: i16, scroll_y: i16, permission: &GuestPermission) {
        if permission.allow_mouse && (scroll_x != 0 || scroll_y != 0) {
            #[cfg(target_os = "windows")]
            {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                    INPUT, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, SendInput,
                };

                let mut inputs = Vec::new();
                if scroll_y != 0 {
                    inputs.push(make_relative_mouse_input(
                        0,
                        0,
                        MOUSEEVENTF_WHEEL,
                        wheel_units(scroll_y) as u32,
                    ));
                }
                if scroll_x != 0 {
                    inputs.push(make_relative_mouse_input(
                        0,
                        0,
                        MOUSEEVENTF_HWHEEL,
                        wheel_units(scroll_x) as u32,
                    ));
                }
                // SAFETY: `inputs` is a live Vec of initialized INPUT values;
                // SendInput only reads it during this call.
                unsafe {
                    SendInput(
                        inputs.len() as u32,
                        inputs.as_mut_ptr(),
                        std::mem::size_of::<INPUT>() as i32,
                    );
                }
            }
        }
    }

    /// Inject an RFB key event (down/up + X11 keysym).
    pub fn inject_key(&mut self, down: bool, keysym: u32, permission: &GuestPermission) {
        if permission.allow_keyboard {
            #[cfg(target_os = "windows")]
            {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                    INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
                    KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, SendInput,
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
                    let key = PressedKey {
                        vk,
                        scan,
                        extended: extra & KEYEVENTF_EXTENDEDKEY != 0,
                    };
                    if down {
                        self.pressed_keys.insert(key);
                    } else {
                        self.pressed_keys.remove(&key);
                    }
                    // SAFETY: INPUT is a plain C struct; zero is a valid start and
                    // every field sent to SendInput is set before the call.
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
                    let key = PressedKey {
                        vk,
                        scan: 0,
                        extended: false,
                    };
                    if down {
                        self.pressed_keys.insert(key);
                    } else {
                        self.pressed_keys.remove(&key);
                    }

                    // SAFETY: INPUT is a plain C struct; zero is a valid start and
                    // every field sent to SendInput is set before the call.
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
                    // SAFETY: INPUT is a plain C struct; zero is a valid start and
                    // every field sent to SendInput is set before the call.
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

            #[cfg(not(target_os = "windows"))]
            {
                // No native keyboard injection outside Windows.
                let _ = (down, keysym);
            }
        }
    }

    /// Keyboard release events for every held key, with the press flags.
    ///
    /// Split out from [`Self::release_all`] so a test can check the flags
    /// without injecting into the real desktop.
    #[cfg(target_os = "windows")]
    fn release_key_inputs(&self) -> Vec<windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
            KEYEVENTF_SCANCODE,
        };

        let mut inputs = Vec::with_capacity(self.pressed_keys.len());
        for &key in &self.pressed_keys {
            // SAFETY: INPUT is a plain C union initialized to zero; every
            // field used below is then set explicitly.
            let mut input: INPUT = unsafe { std::mem::zeroed() };
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki = KEYBDINPUT {
                wVk: if key.scan == 0 { key.vk } else { 0 },
                wScan: key.scan,
                dwFlags: KEYEVENTF_KEYUP
                    | if key.scan != 0 { KEYEVENTF_SCANCODE } else { 0 }
                    | if key.extended {
                        KEYEVENTF_EXTENDEDKEY
                    } else {
                        0
                    },
                time: 0,
                dwExtraInfo: INJECTED_INPUT_EXTRA_INFO,
            };
            inputs.push(input);
        }
        inputs
    }

    /// Cleanly release all currently held keys and mouse buttons.
    pub fn release_all(&mut self) {
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                INPUT, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTUP, SendInput,
            };

            let mut inputs = self.release_key_inputs();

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
                // SAFETY: `inputs` is a live Vec of initialized INPUT values;
                // SendInput only reads it during this call.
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

    /// Inject a multi-touch contact event (Phase 2 D5).
    ///
    /// On Windows, this synthesizes real touch contacts using `InjectSyntheticPointerInput`.
    /// If synthetic pointer input fails or is unavailable, it cleanly falls back to mouse emulation.
    #[allow(clippy::too_many_arguments)]
    pub fn inject_touch(
        &mut self,
        touch_id: u32,
        x: u16,
        y: u16,
        action: u8,
        pressure: u16,
        major_axis: u16,
        minor_axis: u16,
        permission: &GuestPermission,
    ) {
        if !permission.allow_mouse {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Foundation::{POINT, RECT};
            use windows_sys::Win32::UI::Controls::{
                CreateSyntheticPointerDevice, POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO,
            };
            use windows_sys::Win32::UI::Input::Pointer::{
                InjectSyntheticPointerInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
                POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                PT_TOUCH, TOUCH_MASK_CONTACTAREA, TOUCH_MASK_PRESSURE,
            };

            if self.synthetic_pointer && self.touch_device.is_none() {
                // SAFETY: CreateSyntheticPointerDevice is a standard Win32 API.
                let dev =
                    unsafe { CreateSyntheticPointerDevice(PT_TOUCH, 10, POINTER_FEEDBACK_DEFAULT) };
                if !dev.is_null() {
                    self.touch_device = Some(dev);
                }
            }

            if let Some(dev) = self.touch_device {
                let abs_x = self.screen_x + i32::from(x).min(self.screen_width as i32 - 1);
                let abs_y = self.screen_y + i32::from(y).min(self.screen_height as i32 - 1);

                let frame = self.touches.apply(
                    TouchContact {
                        id: touch_id,
                        x: abs_x,
                        y: abs_y,
                        pressure,
                        major_axis,
                        minor_axis,
                    },
                    action,
                );
                if frame.is_empty() {
                    return;
                }
                let infos: Vec<POINTER_TYPE_INFO> = frame
                    .iter()
                    .map(|(contact, phase)| {
                        let flags = match phase {
                            TouchPhase::Down => {
                                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT
                            }
                            TouchPhase::Up => POINTER_FLAG_UP,
                            TouchPhase::Cancel => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
                            TouchPhase::Hold => {
                                POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT
                            }
                        };
                        let half_w = i32::from(contact.major_axis) / 2;
                        let half_h = i32::from(contact.minor_axis) / 2;
                        // SAFETY: zeroed POINTER_TYPE_INFO is valid before assigning union fields.
                        let mut info: POINTER_TYPE_INFO = unsafe { std::mem::zeroed() };
                        info.r#type = PT_TOUCH;
                        info.Anonymous.touchInfo.pointerInfo.pointerType = PT_TOUCH;
                        info.Anonymous.touchInfo.pointerInfo.pointerId = contact.id;
                        info.Anonymous.touchInfo.pointerInfo.ptPixelLocation = POINT {
                            x: contact.x,
                            y: contact.y,
                        };
                        info.Anonymous.touchInfo.pointerInfo.pointerFlags = flags;
                        info.Anonymous.touchInfo.touchMask = TOUCH_MASK_CONTACTAREA
                            | if contact.pressure > 0 {
                                TOUCH_MASK_PRESSURE
                            } else {
                                0
                            };
                        info.Anonymous.touchInfo.pressure = u32::from(contact.pressure);
                        info.Anonymous.touchInfo.rcContact = RECT {
                            left: contact.x - half_w,
                            top: contact.y - half_h,
                            right: contact.x + half_w,
                            bottom: contact.y + half_h,
                        };
                        info
                    })
                    .collect();

                // SAFETY: dev is a valid pointer device and every entry is initialized.
                let success =
                    unsafe { InjectSyntheticPointerInput(dev, infos.as_ptr(), infos.len() as u32) };
                if success != 0 {
                    return;
                }
                // Windows refused the frame: forget the fingers so the next
                // frame starts clean, then fall back to the mouse below.
                self.touches.clear();
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (touch_id, pressure, major_axis, minor_axis);
        }

        // Fallback to mouse emulation
        match action {
            0 => self.inject_pointer(1, x, y, permission),
            1 => self.inject_pointer(self.last_button_mask, x, y, permission),
            _ => self.inject_pointer(0, x, y, permission),
        }
    }

    /// Inject a digitizer pen event with pressure, tilt, and buttons (Phase 2 D5).
    ///
    /// On Windows, this synthesizes real pen input using `InjectSyntheticPointerInput`.
    /// If synthetic pointer input fails or is unavailable, it cleanly falls back to mouse emulation.
    #[allow(clippy::too_many_arguments)]
    pub fn inject_pen(
        &mut self,
        x: u16,
        y: u16,
        pressure: u16,
        tilt_x: i8,
        tilt_y: i8,
        buttons: u8,
        action: u8,
        permission: &GuestPermission,
    ) {
        if !permission.allow_mouse {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Foundation::POINT;
            use windows_sys::Win32::UI::Controls::{
                CreateSyntheticPointerDevice, POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO,
            };
            use windows_sys::Win32::UI::Input::Pointer::{
                InjectSyntheticPointerInput, POINTER_FLAG_DOWN, POINTER_FLAG_INCONTACT,
                POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_MASK_PRESSURE, PEN_MASK_TILT_X,
                PEN_MASK_TILT_Y, PT_PEN,
            };

            if self.synthetic_pointer && self.pen_device.is_none() {
                // SAFETY: CreateSyntheticPointerDevice is a standard Win32 API.
                let dev =
                    unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) };
                if !dev.is_null() {
                    self.pen_device = Some(dev);
                }
            }

            if let Some(dev) = self.pen_device {
                let abs_x = self.screen_x + i32::from(x).min(self.screen_width as i32 - 1);
                let abs_y = self.screen_y + i32::from(y).min(self.screen_height as i32 - 1);

                let flags = match action {
                    0 => POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                    2 => POINTER_FLAG_UP,
                    3 => POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE,
                    _ => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                };

                let mut pen_flags = 0;
                if (buttons & 1) != 0 {
                    pen_flags |= PEN_FLAG_BARREL;
                }
                if (buttons & 2) != 0 {
                    pen_flags |= PEN_FLAG_ERASER;
                }

                // SAFETY: zeroed POINTER_TYPE_INFO is valid before assigning union fields.
                let mut info: POINTER_TYPE_INFO = unsafe { std::mem::zeroed() };
                info.r#type = PT_PEN;
                info.Anonymous.penInfo.pointerInfo.pointerType = PT_PEN;
                info.Anonymous.penInfo.pointerInfo.pointerId = 0;
                info.Anonymous.penInfo.pointerInfo.ptPixelLocation = POINT { x: abs_x, y: abs_y };
                info.Anonymous.penInfo.pointerInfo.pointerFlags = flags;
                info.Anonymous.penInfo.penMask =
                    PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y;
                info.Anonymous.penInfo.pressure = u32::from(pressure);
                info.Anonymous.penInfo.tiltX = i32::from(tilt_x);
                info.Anonymous.penInfo.tiltY = i32::from(tilt_y);
                info.Anonymous.penInfo.penFlags = pen_flags;

                // SAFETY: dev is a valid pointer device and info is initialized.
                let success = unsafe { InjectSyntheticPointerInput(dev, &info, 1) };
                if success != 0 {
                    return;
                }
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (pressure, tilt_x, tilt_y, buttons);
        }

        // Fallback to mouse emulation
        match action {
            0 => self.inject_pointer(1, x, y, permission),
            1 => self.inject_pointer(self.last_button_mask, x, y, permission),
            _ => self.inject_pointer(0, x, y, permission),
        }
    }
}

impl Drop for InputInjector {
    fn drop(&mut self) {
        self.release_all();
        #[cfg(target_os = "windows")]
        // SAFETY: dev is a non-null synthetic pointer device handle created with CreateSyntheticPointerDevice.
        unsafe {
            if let Some(dev) = self.touch_device.take()
                && !dev.is_null()
            {
                windows_sys::Win32::UI::Controls::DestroySyntheticPointerDevice(dev);
            }
            if let Some(dev) = self.pen_device.take()
                && !dev.is_null()
            {
                windows_sys::Win32::UI::Controls::DestroySyntheticPointerDevice(dev);
            }
        }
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

    // SAFETY: INPUT is a plain C struct; zero is a valid start and every field
    // used by SendInput is set below.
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

    // SAFETY: INPUT is a plain C struct; zero is a valid start and every field
    // used by SendInput is set below.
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

/// Converts a stream scroll delta (pixels) to Windows wheel units, where 120 is one
/// notch. One pixel is one unit, so the 120-pixel notch the desktop viewer sends is
/// exactly one notch and smaller deltas from smooth scrolling keep their size. Deltas
/// are capped at ten notches so a stray large value cannot fling the page.
#[must_use]
pub fn wheel_units(delta: i16) -> i32 {
    i32::from(delta).clamp(-1200, 1200)
}

/// Maps a pixel offset inside a span of `span` pixels to the 0..=65535 range that
/// `SendInput` takes with `MOUSEEVENTF_ABSOLUTE`.
///
/// Windows maps a normalized value back to a pixel by scaling it by `span / 65536`,
/// and may floor or round the result. Aiming a quarter of the way into the pixel,
/// `(4p + 1) * 65536 / (4 * span)`, lands on the intended pixel under either
/// conversion (the exact centre would round up to the next pixel). The plain
/// `p * 65535 / span` can land one pixel short, most visibly near the far edge of a
/// large or multi-monitor desktop.
#[must_use]
pub fn normalize_axis(pixel: i32, span: i32) -> i32 {
    let span = i64::from(span.max(1));
    let pixel = i64::from(pixel).clamp(0, span - 1);
    let target = ((4 * pixel + 1) * 65_536) / (4 * span);
    i32::try_from(target.min(65_535)).unwrap_or(65_535)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How Windows turns a normalized value back into a pixel; both plausible
    /// rounding behaviours are checked.
    fn to_pixel(norm: i32, span: i32, round: bool) -> i32 {
        let scaled = i64::from(norm) * i64::from(span);
        let value = if round {
            (scaled + 32_768) / 65_536
        } else {
            scaled / 65_536
        };
        i32::try_from(value).unwrap_or(i32::MAX)
    }

    #[test]
    fn normalized_pointer_lands_on_the_intended_pixel() {
        for span in [800, 1280, 1920, 2560, 3440, 3840, 5120, 7680, 11_520] {
            for pixel in (0..span).step_by(1) {
                let norm = normalize_axis(pixel, span);
                assert!((0..=65_535).contains(&norm), "{norm} out of range");
                for round in [false, true] {
                    assert_eq!(
                        to_pixel(norm, span, round),
                        pixel,
                        "span {span} pixel {pixel} round {round}"
                    );
                }
            }
        }
    }

    #[test]
    fn old_formula_missed_pixels_that_the_new_mapping_hits() {
        // The previous `pixel * 65535 / span` mapping, floored on the way back.
        let span = 3840;
        let missed = (0..span)
            .filter(|pixel| to_pixel(pixel * 65_535 / span, span, false) != *pixel)
            .count();
        assert!(missed > 0, "expected the old mapping to miss some pixels");
    }

    #[test]
    fn wheel_units_keep_the_notch_and_smaller_deltas() {
        assert_eq!(wheel_units(120), 120);
        assert_eq!(wheel_units(-120), -120);
        assert_eq!(wheel_units(15), 15);
        assert_eq!(wheel_units(0), 0);
        assert_eq!(wheel_units(i16::MAX), 1200);
        assert_eq!(wheel_units(i16::MIN), -1200);
    }

    #[test]
    fn normalizing_clamps_out_of_range_pixels() {
        assert_eq!(to_pixel(normalize_axis(-5, 1920), 1920, false), 0);
        assert_eq!(to_pixel(normalize_axis(99_999, 1920), 1920, false), 1919);
        assert_eq!(normalize_axis(10, 0), normalize_axis(0, 1));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn release_reuses_the_press_scan_code_and_extended_flag() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT_KEYBOARD, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
        };

        let mut injector = InputInjector::new(0, 0, 1920, 1080);
        injector.pressed_keys.insert(PressedKey {
            vk: 0x11,
            scan: 0x1D,
            extended: true,
        });
        injector.pressed_keys.insert(PressedKey {
            vk: 0x41,
            scan: 0,
            extended: false,
        });

        let inputs = injector.release_key_inputs();
        assert_eq!(inputs.len(), 2);
        let mut saw_extended_modifier = false;
        let mut saw_plain_key = false;
        for input in &inputs {
            assert_eq!(input.r#type, INPUT_KEYBOARD);
            // SAFETY: `r#type` is INPUT_KEYBOARD, so the union holds `ki`.
            let key = unsafe { input.Anonymous.ki };
            if key.wVk == 0x41 {
                saw_plain_key = true;
                assert_eq!(key.wScan, 0);
                assert_eq!(key.dwFlags, KEYEVENTF_KEYUP);
            } else {
                saw_extended_modifier = true;
                assert_eq!(key.wVk, 0, "a scan-code key must not be released by VK");
                assert_eq!(key.wScan, 0x1D);
                assert_eq!(
                    key.dwFlags,
                    KEYEVENTF_KEYUP | KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY
                );
            }
        }
        assert!(saw_extended_modifier && saw_plain_key);
    }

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

    #[test]
    fn test_injector_touch_and_pen_fallbacks() {
        let mut injector = InputInjector::new(0, 0, 1920, 1080);
        // Windows machines that accept synthetic touch and pen input would
        // never reach the mouse fallback this test checks.
        #[cfg(target_os = "windows")]
        {
            injector.synthetic_pointer = false;
        }
        let perm = GuestPermission::default();

        // Touch down, move, up
        injector.inject_touch(1, 100, 200, 0, 512, 10, 10, &perm);
        assert_eq!(injector.last_button_mask, 1);
        injector.inject_touch(1, 120, 220, 1, 512, 10, 10, &perm);
        assert_eq!(injector.last_button_mask, 1);
        injector.inject_touch(1, 120, 220, 2, 0, 0, 0, &perm);
        assert_eq!(injector.last_button_mask, 0);

        // Pen hover, down, move, up
        injector.inject_pen(300, 400, 0, 0, 0, 0, 3, &perm);
        assert_eq!(injector.last_button_mask, 0);
        injector.inject_pen(300, 400, 800, 10, -5, 0, 0, &perm);
        assert_eq!(injector.last_button_mask, 1);
        injector.inject_pen(310, 410, 800, 10, -5, 0, 1, &perm);
        assert_eq!(injector.last_button_mask, 1);
        injector.inject_pen(310, 410, 0, 0, 0, 0, 2, &perm);
        assert_eq!(injector.last_button_mask, 0);

        // Permissions block injection
        let denied = GuestPermission {
            allow_mouse: false,
            allow_keyboard: true,
            allow_clipboard: true,
        };
        injector.inject_touch(2, 50, 50, 0, 512, 10, 10, &denied);
        assert_eq!(injector.last_button_mask, 0);
        injector.inject_pen(50, 50, 512, 0, 0, 0, 0, &denied);
        assert_eq!(injector.last_button_mask, 0);
    }
    fn finger(id: u32, x: i32) -> TouchContact {
        TouchContact {
            id,
            x,
            y: 10,
            pressure: 0,
            major_axis: 4,
            minor_axis: 4,
        }
    }

    #[test]
    fn second_finger_keeps_the_first_down() {
        let mut frame = TouchFrame::default();
        assert_eq!(
            frame.apply(finger(1, 10), 0),
            vec![(finger(1, 10), TouchPhase::Down)]
        );
        // The second finger's frame repeats the first, still down.
        assert_eq!(
            frame.apply(finger(2, 50), 0),
            vec![
                (finger(1, 10), TouchPhase::Hold),
                (finger(2, 50), TouchPhase::Down)
            ]
        );
        // Moving the first keeps the second.
        assert_eq!(
            frame.apply(finger(1, 20), 1),
            vec![
                (finger(1, 20), TouchPhase::Hold),
                (finger(2, 50), TouchPhase::Hold)
            ]
        );
        // Lifting the first sends its up with the second still held, then forgets it.
        assert_eq!(
            frame.apply(finger(1, 20), 2),
            vec![
                (finger(1, 20), TouchPhase::Up),
                (finger(2, 50), TouchPhase::Hold)
            ]
        );
        assert_eq!(
            frame.apply(finger(2, 55), 3),
            vec![(finger(2, 55), TouchPhase::Cancel)]
        );
        assert_eq!(frame.down.len(), 0);
    }

    #[test]
    fn touch_frame_ignores_unknown_ups_and_caps_fingers() {
        let mut frame = TouchFrame::default();
        assert_eq!(frame.apply(finger(7, 0), 2).len(), 0);
        assert_eq!(frame.apply(finger(7, 0), 3).len(), 0);
        // A move for a finger whose down was lost starts it.
        assert_eq!(
            frame.apply(finger(7, 0), 1),
            vec![(finger(7, 0), TouchPhase::Down)]
        );
        for id in 0..20 {
            frame.apply(finger(100 + id, 0), 0);
        }
        assert_eq!(frame.down.len(), MAX_TOUCHES);
        frame.clear();
        assert_eq!(frame.down.len(), 0);
    }
}
