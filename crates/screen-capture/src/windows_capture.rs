//! Windows Display Enumeration, GDI High-Performance Capturer & Anti-Mirror Protection

use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{BOOL, HMODULE, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HMONITOR, MONITORINFOEXW, SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, SetWindowDisplayAffinity, MONITORINFOF_PRIMARY,
};

use crate::differ::compute_dirty_rects_64x64;
use crate::{CapturedFrame, CursorInfo, DisplayInfo};

/// Set display affinity on a window handle to exclude it from screen capture (anti-mirror).
pub fn set_window_capture_affinity(hwnd: isize, exclude: bool) -> bool {
    // WDA_NONE = 0x00000000, WDA_EXCLUDEFROMCAPTURE = 0x00000011 (17)
    let affinity: u32 = if exclude { 0x0000_0011 } else { 0 };
    unsafe { SetWindowDisplayAffinity(hwnd as HWND, affinity) != 0 }
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let displays = unsafe { &mut *(lparam as *mut Vec<DisplayInfo>) };
    let mut mi: MONITORINFOEXW = std::mem::zeroed();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

    let mi_ptr: *mut MONITORINFOEXW = &raw mut mi;
    if unsafe { GetMonitorInfoW(hmonitor, mi_ptr.cast()) } != 0 {
        let rc = mi.monitorInfo.rcMonitor;
        let width = (rc.right - rc.left).max(0) as u32;
        let height = (rc.bottom - rc.top).max(0) as u32;
        let is_primary = (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

        // Convert UTF-16 device name to String
        let dev_name_len = mi
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(mi.szDevice.len());
        let name = String::from_utf16_lossy(&mi.szDevice[..dev_name_len]);

        let id = displays.len() as u32;
        displays.push(DisplayInfo {
            id,
            name: if name.is_empty() {
                format!("Display {id}")
            } else {
                name
            },
            x: rc.left,
            y: rc.top,
            width,
            height,
            is_primary,
            scale_factor: 1.0,
        });
    }
    1 // Continue enumeration
}

/// Enumerate all active displays on Windows using EnumDisplayMonitors.
pub fn enumerate_windows_displays() -> Vec<DisplayInfo> {
    let mut displays = Vec::new();
    let ptr_displays: *mut Vec<DisplayInfo> = &raw mut displays;

    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(monitor_enum_proc),
            ptr_displays as LPARAM,
        );
    }

    if displays.is_empty() {
        displays.push(DisplayInfo {
            id: 0,
            name: "Primary Display".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            is_primary: true,
            scale_factor: 1.0,
        });
    }

    displays
}

/// High-performance Windows GDI desktop capturer using DIB section direct memory access.
#[derive(Debug)]
pub struct WindowsGdiCapturer {
    pub display_id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    hdc_screen: HDC,
    hdc_mem: HDC,
    hbm: HBITMAP,
    raw_bits: *mut u8,
    prev_rgba: Vec<u8>,
}

unsafe impl Send for WindowsGdiCapturer {}
unsafe impl Sync for WindowsGdiCapturer {}

impl WindowsGdiCapturer {
    /// Create a new capturer for a specific display.
    pub fn new(display: &DisplayInfo) -> Result<Self, String> {
        let width = u16::try_from(display.width).map_err(|e| e.to_string())?;
        let height = u16::try_from(display.height).map_err(|e| e.to_string())?;

        unsafe {
            let hdc_screen = GetDC(ptr::null_mut());
            if hdc_screen.is_null() {
                return Err("Failed to obtain screen DC".to_string());
            }

            let hdc_mem = CreateCompatibleDC(hdc_screen);
            if hdc_mem.is_null() {
                ReleaseDC(ptr::null_mut(), hdc_screen);
                return Err("Failed to create memory DC".to_string());
            }

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = i32::from(width);
            bmi.bmiHeader.biHeight = -i32::from(height); // Top-down DIB
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let mut raw_bits: *mut std::ffi::c_void = ptr::null_mut();
            let hbm = CreateDIBSection(
                hdc_mem,
                &bmi,
                DIB_RGB_COLORS,
                &mut raw_bits,
                ptr::null_mut() as HMODULE,
                0,
            );

            if hbm.is_null() || raw_bits.is_null() {
                DeleteDC(hdc_mem);
                ReleaseDC(ptr::null_mut(), hdc_screen);
                return Err("Failed to create DIB section for frame buffer".to_string());
            }

            SelectObject(hdc_mem, hbm);

            Ok(Self {
                display_id: display.id,
                x: display.x,
                y: display.y,
                width,
                height,
                hdc_screen,
                hdc_mem,
                hbm,
                raw_bits: raw_bits.cast::<u8>(),
                prev_rgba: Vec::new(),
            })
        }
    }

    /// Capture a frame, extract cursor info, convert BGRA to RGBA, and track dirty tiles.
    pub fn capture_frame(&mut self) -> Result<CapturedFrame, String> {
        let w = i32::from(self.width);
        let h = i32::from(self.height);
        let byte_len = (self.width as usize) * (self.height as usize) * 4;

        unsafe {
            // Blit desktop pixels directly into our DIB section buffer
            let success = BitBlt(
                self.hdc_mem,
                0,
                0,
                w,
                h,
                self.hdc_screen,
                self.x,
                self.y,
                SRCCOPY | CAPTUREBLT,
            );

            if success == 0 {
                return Err("BitBlt screen capture failed".to_string());
            }

            // Convert BGRA (Windows DIB format) to standard RGBA8
            let mut rgba = vec![0u8; byte_len];
            let src_slice = std::slice::from_raw_parts(self.raw_bits, byte_len);

            for (src_chunk, dst_chunk) in src_slice.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
                dst_chunk[0] = src_chunk[2]; // R
                dst_chunk[1] = src_chunk[1]; // G
                dst_chunk[2] = src_chunk[0]; // B
                dst_chunk[3] = 255; // A
            }

            // Capture cursor position
            let mut pt: POINT = std::mem::zeroed();
            let cursor = if GetCursorPos(&mut pt) != 0 {
                let rel_x = pt.x - self.x;
                let rel_y = pt.y - self.y;
                if rel_x >= 0 && rel_x < w && rel_y >= 0 && rel_y < h {
                    Some(CursorInfo {
                        x: rel_x,
                        y: rel_y,
                        visible: true,
                    })
                } else {
                    None
                }
            } else {
                None
            };

            // Calculate dirty tiles against previous frame
            let dirty_rects =
                compute_dirty_rects_64x64(&self.prev_rgba, &rgba, self.width, self.height);
            self.prev_rgba = rgba.clone();

            let timestamp_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);

            Ok(CapturedFrame {
                width: self.width,
                height: self.height,
                rgba,
                dirty_rects,
                cursor,
                timestamp_ms,
            })
        }
    }
}

impl Drop for WindowsGdiCapturer {
    fn drop(&mut self) {
        unsafe {
            if !self.hbm.is_null() {
                DeleteObject(self.hbm);
            }
            if !self.hdc_mem.is_null() {
                DeleteDC(self.hdc_mem);
            }
            if !self.hdc_screen.is_null() {
                ReleaseDC(ptr::null_mut(), self.hdc_screen);
            }
        }
    }
}
