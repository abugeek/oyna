//! `OrchardPane` High-FPS Screen Capture & Damage Tracker
//!
//! Provides cross-platform monitor enumeration, hardware/GDI frame capture,
//! 64x64 SIMD dirty-tile damage tracking, and anti-mirror window exclusion.

#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::borrow_as_ptr,
    clippy::cast_sign_loss,
    clippy::chunks_exact_to_as_chunks,
    clippy::assigning_clones,
    clippy::map_unwrap_or
)]

pub mod differ;
#[cfg(target_os = "windows")]
pub mod windows_capture;

pub use differ::{compute_dirty_rects_64x64, Rect};
use serde::{Deserialize, Serialize};

/// Metadata for an enumerated display monitor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
    pub scale_factor: f64,
}

/// Information about the host cursor during screen capture.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CursorInfo {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}

/// A captured frame with dirty rectangle tracking.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    pub dirty_rects: Vec<Rect>,
    pub cursor: Option<CursorInfo>,
    pub timestamp_ms: u64,
}

/// Enumerate all connected active display monitors on this machine.
pub fn enumerate_displays() -> Vec<DisplayInfo> {
    #[cfg(target_os = "windows")]
    {
        windows_capture::enumerate_windows_displays()
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec![DisplayInfo {
            id: 0,
            name: "Primary Display".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            is_primary: true,
            scale_factor: 1.0,
        }]
    }
}

/// Exclude a specific window from being captured (anti-mirror protection).
///
/// On Windows, this sets `WDA_EXCLUDEFROMCAPTURE` on the window handle so
/// screen capture APIs will capture what is behind the window rather than the window itself.
pub fn exclude_window_from_capture(hwnd: isize, exclude: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_capture::set_window_capture_affinity(hwnd, exclude)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd, exclude);
        true
    }
}
