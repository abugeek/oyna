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

/// Unified cross-platform screen capturer trait.
pub trait ScreenCapturer: Send {
    fn capture_frame(&mut self) -> Result<CapturedFrame, String>;
}

#[cfg(target_os = "windows")]
impl ScreenCapturer for windows_capture::WindowsGdiCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, String> {
        self.capture_frame()
    }
}

/// Cross-platform fallback capturer for non-Windows platforms and testing environments.
#[derive(Debug)]
pub struct FallbackCapturer {
    pub display_id: u32,
    pub width: u16,
    pub height: u16,
    prev_rgba: Vec<u8>,
    frame_count: u64,
}

impl FallbackCapturer {
    pub fn new(display: &DisplayInfo) -> Self {
        Self {
            display_id: display.id,
            width: display.width as u16,
            height: display.height as u16,
            prev_rgba: Vec::new(),
            frame_count: 0,
        }
    }
}

impl ScreenCapturer for FallbackCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, String> {
        let total_bytes = (self.width as usize) * (self.height as usize) * 4;
        let mut rgba = vec![40u8; total_bytes];
        for chunk in rgba.chunks_exact_mut(4) {
            chunk[3] = 255;
        }
        self.frame_count += 1;
        let dirty_rects =
            compute_dirty_rects_64x64(&self.prev_rgba, &rgba, self.width, self.height);
        self.prev_rgba = rgba.clone();
        let timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        Ok(CapturedFrame {
            width: self.width,
            height: self.height,
            rgba,
            dirty_rects,
            cursor: Some(CursorInfo {
                x: 100,
                y: 100,
                visible: true,
            }),
            timestamp_ms,
        })
    }
}

/// Factory to construct the appropriate platform screen capturer.
pub fn create_capturer(display: &DisplayInfo) -> Result<Box<dyn ScreenCapturer>, String> {
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows_capture::WindowsGdiCapturer::new(display)?))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(Box::new(FallbackCapturer::new(display)))
    }
}
