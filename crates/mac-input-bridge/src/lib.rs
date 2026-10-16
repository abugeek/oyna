//! `OrchardPane` Mac-on-Windows Input Bridge.

pub mod keymap;

use keymap::{
    map_special_dom_code, CONTROL_L, CONTROL_R, DOWN, F11, LEFT, MAC_COMMAND_L, MAC_COMMAND_R,
    MAC_OPTION_L, MAC_OPTION_R, RIGHT, SHIFT_L, SPACE, TAB, UP,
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
}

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
    scroll_velocity_y: f32,
    scroll_velocity_x: f32,
}

impl MacInputBridge {
    pub fn new(config: MacInputConfig) -> Self {
        Self {
            config,
            scroll_velocity_y: 0.0,
            scroll_velocity_x: 0.0,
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
            other => map_special_dom_code(other).or_else(|| key_char.map(|c| c as u32)),
        }
    }

    pub fn synthesize_gesture(gesture: MacSystemGesture) -> Vec<KeyAction> {
        match gesture {
            MacSystemGesture::MissionControl => chord(&[CONTROL_L], UP),
            MacSystemGesture::AppExpose => chord(&[CONTROL_L], DOWN),
            MacSystemGesture::ShowDesktop => chord(&[], F11),
            MacSystemGesture::SpaceLeft => chord(&[CONTROL_L], LEFT),
            MacSystemGesture::SpaceRight => chord(&[CONTROL_L], RIGHT),
            MacSystemGesture::Spotlight => chord(&[MAC_COMMAND_L], SPACE),
            MacSystemGesture::ScreenshotArea => chord(&[MAC_COMMAND_L, SHIFT_L], '4' as u32),
            MacSystemGesture::LockScreen => chord(&[MAC_COMMAND_L, CONTROL_L], 'q' as u32),
            MacSystemGesture::AppSwitcherNext => chord(&[MAC_COMMAND_L], TAB),
        }
    }

    pub fn push_wheel_impulse(&mut self, delta_x: f32, delta_y: f32) {
        self.scroll_velocity_x += delta_x * 0.35;
        self.scroll_velocity_y += delta_y * 0.35;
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
