//! Low-level Windows keyboard hook (`WH_KEYBOARD_LL`) to capture and forward OS-intercepted shortcuts
//! (such as Alt+Tab, Win+Space, Alt+Space, Win) when the OrchardPane viewport is focused.

#![allow(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use tauri::AppHandle;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum HookKeyEvent {
    #[serde(rename = "gesture")]
    Gesture { gesture: String },
    #[serde(rename = "key")]
    Key { dom_code: String, down: bool },
}

static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "windows")]
pub(crate) static VIEWPORT_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "windows")]
static WIN_HELD: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_viewport_capture_active(active: bool) {
    #[cfg(target_os = "windows")]
    VIEWPORT_CAPTURE_ACTIVE.store(active, Ordering::SeqCst);
    #[cfg(not(target_os = "windows"))]
    let _ = active;
}

pub(crate) fn init_keyboard_hook(app: AppHandle) {
    if let Err(error) = APP_HANDLE.set(app) {
        tracing::debug!(?error, "APP_HANDLE.set failed");
    }

    #[cfg(target_os = "windows")]
    {
        std::thread::spawn(|| {
            use tauri::Emitter;
            use windows_sys::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                CallNextHookEx, GetMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
                KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL,
            };

            const WM_KEYDOWN: u32 = 0x0100;
            const WM_KEYUP: u32 = 0x0101;
            const WM_SYSKEYDOWN: u32 = 0x0104;
            const WM_SYSKEYUP: u32 = 0x0105;

            unsafe extern "system" fn low_level_keyboard_proc(
                code: i32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                if code >= 0 && VIEWPORT_CAPTURE_ACTIVE.load(Ordering::Relaxed) {
                    // SAFETY: lparam is a valid non-null pointer to KBDLLHOOKSTRUCT passed by the OS hook subsystem.
                    let kbd = unsafe { *(lparam as *const KBDLLHOOKSTRUCT) };
                    let vk = kbd.vkCode;
                    let msg = wparam as u32;
                    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

                    // Pass through local emergency escape chords: ESC (0x1B) or F11 (0x7A)
                    if vk == 0x1B || vk == 0x7A {
                        // SAFETY: Forwarding unconsumed keyboard message down the hook chain.
                        return unsafe {
                            CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
                        };
                    }

                    // Intercept Alt+Tab (vk == VK_TAB [0x09] with Alt held [flags & 0x20 != 0])
                    let alt_down = (kbd.flags & 0x20) != 0;
                    if vk == 0x09 && alt_down {
                        if is_down {
                            if let Some(app) = APP_HANDLE.get() {
                                if let Err(error) = app.emit(
                                    "hook-key-event",
                                    HookKeyEvent::Gesture {
                                        gesture: "AppSwitcherNext".into(),
                                    },
                                ) {
                                    tracing::debug!(?error, "app.emit failed");
                                }
                            }
                        }
                        return 1;
                    }

                    // Intercept Win + Space (Spotlight / WinSearch)
                    if vk == 0x20 && WIN_HELD.load(Ordering::Relaxed) {
                        if is_down {
                            if let Some(app) = APP_HANDLE.get() {
                                if let Err(error) = app.emit(
                                    "hook-key-event",
                                    HookKeyEvent::Gesture {
                                        gesture: "Spotlight".into(),
                                    },
                                ) {
                                    tracing::debug!(?error, "app.emit failed");
                                }
                            }
                        }
                        return 1;
                    }

                    // Intercept standalone Win key to prevent local Start Menu theft
                    // VK_LWIN (0x5B) or VK_RWIN (0x5C)
                    if vk == 0x5B || vk == 0x5C {
                        let dom_code = if vk == 0x5C { "MetaRight" } else { "MetaLeft" };
                        if is_down {
                            WIN_HELD.store(true, Ordering::Relaxed);
                            if let Some(app) = APP_HANDLE.get() {
                                if let Err(error) = app.emit(
                                    "hook-key-event",
                                    HookKeyEvent::Key {
                                        dom_code: dom_code.into(),
                                        down: true,
                                    },
                                ) {
                                    tracing::debug!(?error, "app.emit failed");
                                }
                            }
                        } else if is_up {
                            WIN_HELD.store(false, Ordering::Relaxed);
                            if let Some(app) = APP_HANDLE.get() {
                                if let Err(error) = app.emit(
                                    "hook-key-event",
                                    HookKeyEvent::Key {
                                        dom_code: dom_code.into(),
                                        down: false,
                                    },
                                ) {
                                    tracing::debug!(?error, "app.emit failed");
                                }
                            }
                        }
                        return 1;
                    }
                }

                // SAFETY: Forwarding standard keyboard event down the hook chain.
                unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
            }

            // SAFETY: Registering WH_KEYBOARD_LL hook with thread message pump.
            let hook: HHOOK = unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(low_level_keyboard_proc),
                    std::ptr::null_mut() as HINSTANCE,
                    0,
                )
            };

            if hook.is_null() {
                tracing::warn!("Failed to install WH_KEYBOARD_LL hook");
                return;
            }

            tracing::info!("WH_KEYBOARD_LL keyboard hook installed successfully");

            // SAFETY: MSG struct can be zero-initialized safely.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: GetMessageW runs standard message pump on dedicated hook thread.
            while unsafe { GetMessageW(std::ptr::addr_of_mut!(msg), std::ptr::null_mut(), 0, 0) }
                > 0
            {}

            // SAFETY: Cleaning up the hook before thread termination.
            unsafe {
                UnhookWindowsHookEx(hook);
            }
        });
    }
}
