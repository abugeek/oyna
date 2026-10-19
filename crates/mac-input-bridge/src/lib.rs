//! `OrchardPane` Mac-on-Windows Input Bridge with stateful key tracking and gesture synthesis.

pub mod keymap;

use std::collections::HashMap;

use keymap::{
    map_physical_dom_code, map_special_dom_code, CONTROL_L, CONTROL_R, DELETE, DOWN, ESCAPE, F11,
    LEFT, MAC_COMMAND_L, MAC_COMMAND_R, MAC_OPTION_L, MAC_OPTION_R, RIGHT, SHIFT_L, SPACE, SUPER_L,
    TAB, UP,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MacSystemGesture {
    MissionControl,
    AppExpose,
    ShowDesktop,
    SpaceLeft,
    SpaceRight,
    Spotlight,
    ScreenshotArea,
    LockScreen,
    AppSwitcherNext,
    ForceQuit,
    CtrlAltDel,
    WinTaskView,
    WinSearch,
    WinShowDesktop,
    WinLock,
}

pub type SystemGesture = MacSystemGesture;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyAction {
    pub down: bool,
    pub keysym: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacInputConfig {
    pub swap_ctrl_and_cmd: bool,
    pub right_ctrl_is_terminal_ctrl: bool,
    pub scroll_friction: f32,
}

impl Default for MacInputConfig {
    fn default() -> Self {
        Self {
            swap_ctrl_and_cmd: true,
            right_ctrl_is_terminal_ctrl: true,
            scroll_friction: 0.86,
        }
    }
}

#[derive(Debug)]
pub struct MacInputBridge {
    pub config: MacInputConfig,
    pressed_keys: HashMap<String, u32>,
    shift_held: bool,
    scroll_velocity_y: f32,
    scroll_velocity_x: f32,
}

impl MacInputBridge {
    pub fn new(config: MacInputConfig) -> Self {
        Self {
            config,
            pressed_keys: HashMap::new(),
            shift_held: false,
            scroll_velocity_y: 0.0,
            scroll_velocity_x: 0.0,
        }
    }

    /// Process a keyboard event statefully, recording held keys on keydown
    /// and returning the exact same keysym on keyup to prevent stuck modifier keys.
    pub fn process_key_event(
        &mut self,
        dom_code: &str,
        key_char: Option<char>,
        down: bool,
    ) -> Option<u32> {
        if dom_code == "ShiftLeft" || dom_code == "ShiftRight" {
            self.shift_held = down;
        }

        if down {
            let sym = self.translate_windows_key(dom_code, key_char)?;
            self.pressed_keys.insert(dom_code.to_string(), sym);
            Some(sym)
        } else {
            let sym = self
                .pressed_keys
                .remove(dom_code)
                .or_else(|| self.translate_windows_key(dom_code, key_char))?;
            Some(sym)
        }
    }

    pub fn translate_windows_key(&self, dom_code: &str, key_char: Option<char>) -> Option<u32> {
        match dom_code {
            "ControlLeft" => Some(if self.config.swap_ctrl_and_cmd {
                MAC_COMMAND_L
            } else {
                CONTROL_L
            }),
            "ControlRight" => Some(if self.config.right_ctrl_is_terminal_ctrl {
                CONTROL_R
            } else if self.config.swap_ctrl_and_cmd {
                MAC_COMMAND_R
            } else {
                CONTROL_R
            }),
            "AltLeft" => Some(MAC_OPTION_L),
            "AltRight" => Some(MAC_OPTION_R),
            "MetaLeft" | "OSLeft" => Some(if self.config.swap_ctrl_and_cmd {
                CONTROL_L
            } else {
                MAC_COMMAND_L
            }),
            "MetaRight" | "OSRight" => Some(if self.config.swap_ctrl_and_cmd {
                CONTROL_R
            } else {
                MAC_COMMAND_R
            }),
            other => map_special_dom_code(other)
                .or_else(|| map_physical_dom_code(other, self.shift_held))
                .or_else(|| key_char.map(|c| c as u32)),
        }
    }

    /// Releases and drains all currently held keys, generating keyup actions.
    pub fn drain_pressed_keys(&mut self) -> Vec<KeyAction> {
        self.shift_held = false;
        let mut actions = Vec::with_capacity(self.pressed_keys.len());
        for (_, keysym) in self.pressed_keys.drain() {
            actions.push(KeyAction {
                down: false,
                keysym,
            });
        }
        actions
    }

    pub fn synthesize_gesture(gesture: MacSystemGesture) -> Vec<KeyAction> {
        match gesture {
            MacSystemGesture::MissionControl => chord(&[CONTROL_L], UP),
            MacSystemGesture::AppExpose => chord(&[CONTROL_L], DOWN),
            MacSystemGesture::ShowDesktop => chord(&[], F11),
            MacSystemGesture::SpaceLeft => chord(&[CONTROL_L], LEFT),
            MacSystemGesture::SpaceRight => chord(&[CONTROL_L], RIGHT),
            MacSystemGesture::Spotlight => chord(&[MAC_COMMAND_L], SPACE),
            MacSystemGesture::ScreenshotArea => chord(&[MAC_COMMAND_L, SHIFT_L], u32::from(b'4')),
            MacSystemGesture::LockScreen => chord(&[MAC_COMMAND_L, CONTROL_L], u32::from(b'q')),
            MacSystemGesture::AppSwitcherNext => chord(&[MAC_COMMAND_L], TAB),
            MacSystemGesture::ForceQuit => chord(&[MAC_COMMAND_L, MAC_OPTION_L], ESCAPE),
            MacSystemGesture::CtrlAltDel => chord(&[CONTROL_L, MAC_OPTION_L], DELETE),
            MacSystemGesture::WinTaskView => chord(&[SUPER_L], TAB),
            MacSystemGesture::WinSearch => chord(&[SUPER_L], u32::from(b's')),
            MacSystemGesture::WinShowDesktop => chord(&[SUPER_L], u32::from(b'd')),
            MacSystemGesture::WinLock => chord(&[SUPER_L], u32::from(b'l')),
        }
    }

    pub fn push_wheel_impulse(&mut self, delta_x: f32, delta_y: f32) {
        // Normalize incoming browser delta (typically ~100.0 or 120.0 per wheel notch)
        // so a single physical notch queues a smooth decaying impulse across ~8-12 ticks at 120Hz.
        let norm_x = (delta_x / 100.0).clamp(-10.0, 10.0) * 3.5;
        let norm_y = (delta_y / 100.0).clamp(-10.0, 10.0) * 3.5;
        self.scroll_velocity_x += norm_x;
        self.scroll_velocity_y += norm_y;
    }

    pub fn step_inertia(&mut self) -> (i32, i32) {
        if self.scroll_velocity_x.abs() < 0.4 && self.scroll_velocity_y.abs() < 0.4 {
            self.scroll_velocity_x = 0.0;
            self.scroll_velocity_y = 0.0;
            return (0, 0);
        }
        let step_x = self.scroll_velocity_x.round() as i32;
        let step_y = self.scroll_velocity_y.round() as i32;
        self.scroll_velocity_x *= self.config.scroll_friction;
        self.scroll_velocity_y *= self.config.scroll_friction;
        (step_x, step_y)
    }
}

fn chord(modifiers: &[u32], main_key: u32) -> Vec<KeyAction> {
    let mut seq = Vec::with_capacity(modifiers.len() * 2 + 2);
    for &m in modifiers {
        seq.push(KeyAction {
            down: true,
            keysym: m,
        });
    }
    seq.push(KeyAction {
        down: true,
        keysym: main_key,
    });
    seq.push(KeyAction {
        down: false,
        keysym: main_key,
    });
    for &m in modifiers.iter().rev() {
        seq.push(KeyAction {
            down: false,
            keysym: m,
        });
    }
    seq
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ctrl_cmd_swap_and_right_ctrl_terminal_passthrough() {
        let bridge = MacInputBridge::new(MacInputConfig {
            swap_ctrl_and_cmd: true,
            right_ctrl_is_terminal_ctrl: true,
            scroll_friction: 0.86,
        });

        assert_eq!(
            bridge.translate_windows_key("ControlLeft", None),
            Some(MAC_COMMAND_L)
        );
        assert_eq!(
            bridge.translate_windows_key("ControlRight", None),
            Some(CONTROL_R)
        );
        assert_eq!(
            bridge.translate_windows_key("AltLeft", None),
            Some(MAC_OPTION_L)
        );
        assert_eq!(
            bridge.translate_windows_key("MetaLeft", None),
            Some(CONTROL_L)
        );
    }

    #[test]
    fn test_keyup_returns_exact_keydown_keysym_after_shift_release() {
        let mut bridge = MacInputBridge::new(MacInputConfig::default());

        let shift_sym = bridge.process_key_event("ShiftLeft", None, true);
        assert_eq!(shift_sym, Some(SHIFT_L));

        let a_down = bridge.process_key_event("KeyA", Some('A'), true);
        assert_eq!(a_down, Some(u32::from(b'A')));

        let _shift_up = bridge.process_key_event("ShiftLeft", None, false);

        // When releasing KeyA, it must emit 'A' (0x41) matching down event, not 'a' (0x61)
        let a_up = bridge.process_key_event("KeyA", Some('a'), false);
        assert_eq!(a_up, Some(u32::from(b'A')));
    }

    #[test]
    fn test_drain_pressed_keys_on_blur_or_peer_switch() {
        let mut bridge = MacInputBridge::new(MacInputConfig::default());

        bridge.process_key_event("ControlLeft", None, true);
        bridge.process_key_event("KeyC", Some('c'), true);

        let drained = bridge.drain_pressed_keys();
        assert_eq!(drained.len(), 2);
        assert!(drained.iter().all(|a| !a.down));

        let drained_again = bridge.drain_pressed_keys();
        assert!(drained_again.is_empty());
    }
}
