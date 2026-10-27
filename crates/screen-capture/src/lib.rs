//! `OrchardPane` High-FPS Screen Capture & Damage Tracker
//!
//! Provides cross-platform monitor enumeration, hardware/GDI frame capture,
//! 64x64 SIMD dirty-tile damage tracking, and anti-mirror window exclusion.

// Windows-only lints: the raw-pointer GDI/DXGI paths and Win32 integer fields
// are compiled out on other targets, so `expect` would be unfulfilled there.
#![allow(
    unsafe_code,
    clippy::borrow_as_ptr,
    clippy::cast_sign_loss,
    clippy::chunks_exact_to_as_chunks,
    clippy::map_unwrap_or
)]

pub mod differ;
#[cfg(target_os = "windows")]
pub mod windows_capture;

pub use differ::{Rect, compute_dirty_rects_64x64};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;

/// A capture failure. Platform details stay in `Platform` so callers can log
/// them without matching on OS-specific error types.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CaptureError {
    #[error("display {width}x{height} does not fit a capture surface")]
    Dimensions { width: u32, height: u32 },
    #[error("could not obtain the screen DC")]
    ScreenDc,
    #[error("could not create a compatible memory DC")]
    MemoryDc,
    #[error("could not create the DIB section for the frame buffer")]
    DibSection,
    #[error("could not select the DIB into the memory DC")]
    SelectObject,
    #[error("BitBlt screen capture failed")]
    BitBlt,
    #[error("{0}")]
    Platform(String),
}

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
    /// Shared with the next capture's damage comparison. Cloning a frame is an
    /// `Arc` bump, not a full-frame copy (RUST-05b/PERF-3).
    pub rgba: Arc<Vec<u8>>,
    pub dirty_rects: Vec<Rect>,
    pub cursor: Option<CursorInfo>,
    pub timestamp_ms: u64,
}

/// Double-buffers captured frames so the steady state allocates no new frame
/// storage (RUST-05b). The previous frame is only reclaimed once the consumer
/// drops its `Arc`; a lagging consumer gets one fresh buffer instead of
/// overwriting the frame it is still reading.
#[derive(Debug)]
pub(crate) struct FramePool {
    previous: Arc<Vec<u8>>,
    spare: Vec<Vec<u8>>,
    #[cfg(test)]
    allocations: usize,
}

impl FramePool {
    pub(crate) fn new() -> Self {
        Self {
            previous: Arc::new(Vec::new()),
            spare: Vec::new(),
            #[cfg(test)]
            allocations: 0,
        }
    }

    /// A writable frame buffer. Reuses a recycled buffer when one is free.
    pub(crate) fn next(&mut self, len: usize) -> Vec<u8> {
        let mut buffer = if let Some(buffer) = self.spare.pop() {
            buffer
        } else {
            #[cfg(test)]
            {
                self.allocations += 1;
            }
            vec![0u8; len]
        };
        buffer.resize(len, 0);
        buffer
    }

    /// Makes `frame` the current frame, recycling the one it replaces when the
    /// consumer has already dropped it.
    pub(crate) fn publish(&mut self, frame: Vec<u8>) -> Arc<Vec<u8>> {
        let current = Arc::new(frame);
        let previous = std::mem::replace(&mut self.previous, Arc::clone(&current));
        // The initial `previous` is empty; recycling it would only make the
        // next allocation look reused.
        if !previous.is_empty()
            && let Ok(buffer) = Arc::try_unwrap(previous)
        {
            self.spare.push(buffer);
        }
        current
    }

    pub(crate) fn previous(&self) -> &[u8] {
        &self.previous
    }

    #[cfg(test)]
    pub(crate) fn allocations(&self) -> usize {
        self.allocations
    }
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
    fn capture_frame(&mut self) -> Result<CapturedFrame, CaptureError>;
}

#[cfg(target_os = "windows")]
impl ScreenCapturer for windows_capture::WindowsGdiCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, CaptureError> {
        self.capture_frame()
    }
}

/// Cross-platform fallback capturer for non-Windows platforms and testing environments.
#[derive(Debug)]
pub struct FallbackCapturer {
    pub display_id: u32,
    pub width: u16,
    pub height: u16,
    pool: FramePool,
    frame_count: u64,
}

impl FallbackCapturer {
    pub fn new(display: &DisplayInfo) -> Self {
        Self {
            display_id: display.id,
            width: display.width as u16,
            height: display.height as u16,
            pool: FramePool::new(),
            frame_count: 0,
        }
    }
}

impl ScreenCapturer for FallbackCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, CaptureError> {
        let total_bytes = (self.width as usize) * (self.height as usize) * 4;
        let mut rgba = self.pool.next(total_bytes);
        for chunk in rgba.chunks_exact_mut(4) {
            chunk.fill(40);
            chunk[3] = 255;
        }
        self.frame_count += 1;
        let dirty_rects =
            compute_dirty_rects_64x64(self.pool.previous(), &rgba, self.width, self.height);
        let rgba = self.pool.publish(rgba);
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
pub fn create_capturer(display: &DisplayInfo) -> Result<Box<dyn ScreenCapturer>, CaptureError> {
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows_capture::WindowsGdiCapturer::new(display)?))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(Box::new(FallbackCapturer::new(display)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish(pool: &mut FramePool, value: u8) -> Arc<Vec<u8>> {
        let mut buffer = pool.next(64);
        buffer.fill(value);
        pool.publish(buffer)
    }

    #[test]
    fn frame_pool_reuses_two_buffers_in_steady_state() {
        let mut pool = FramePool::new();
        let first = publish(&mut pool, 1);
        let first_ptr = first.as_ptr();
        drop(first);
        let second = publish(&mut pool, 2);
        let second_ptr = second.as_ptr();
        drop(second);
        let third = publish(&mut pool, 3);
        assert_eq!(
            third.as_ptr(),
            first_ptr,
            "third frame should reuse the first buffer"
        );
        drop(third);
        let fourth = publish(&mut pool, 4);
        assert_eq!(
            fourth.as_ptr(),
            second_ptr,
            "fourth frame should reuse the second buffer"
        );
        assert_eq!(pool.allocations(), 2);
    }

    #[test]
    fn frame_pool_does_not_overwrite_a_frame_the_consumer_still_holds() {
        let mut pool = FramePool::new();
        let first = publish(&mut pool, 1);
        let second = publish(&mut pool, 2);
        assert_ne!(first.as_ptr(), second.as_ptr());
        assert_eq!(first.as_slice(), &[1u8; 64]);
        assert_eq!(second.as_slice(), &[2u8; 64]);
    }

    #[test]
    fn fallback_frames_share_their_buffer() {
        let display = DisplayInfo {
            id: 0,
            name: "test".to_string(),
            x: 0,
            y: 0,
            width: 8,
            height: 8,
            is_primary: true,
            scale_factor: 1.0,
        };
        let mut capturer = FallbackCapturer::new(&display);
        let frame = capturer.capture_frame().expect("fallback frame");
        let clone = frame.clone();
        assert_eq!(frame.rgba.as_ptr(), clone.rgba.as_ptr());
        assert_eq!(frame.rgba.len(), 8 * 8 * 4);
    }
}
