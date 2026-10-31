//! Windows Display Enumeration, GDI High-Performance Capturer & Anti-Mirror Protection

use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{BOOL, HMODULE, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, HBITMAP,
    HDC, HGDIOBJ, HMONITOR, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, MONITORINFOF_PRIMARY, SetWindowDisplayAffinity,
};

use crate::differ::compute_dirty_rects_64x64;
use crate::{CaptureError, CapturedFrame, CursorInfo, DisplayInfo, FramePool};

/// Set display affinity on a window handle to exclude it from screen capture (anti-mirror).
pub fn set_window_capture_affinity(hwnd: isize, exclude: bool) -> bool {
    // WDA_NONE = 0x00000000, WDA_EXCLUDEFROMCAPTURE = 0x00000011 (17)
    let affinity: u32 = if exclude { 0x0000_0011 } else { 0 };
    // SAFETY: `hwnd` is the caller's window handle and the affinity value is
    // one of the two documented WDA constants.
    unsafe { SetWindowDisplayAffinity(hwnd as HWND, affinity) != 0 }
}

/// Safety: the caller passes a valid `MONITORINFOEXW` out-pointer via `lparam`
/// and the callback runs synchronously on this thread for the duration of
/// `EnumDisplayMonitors`.
unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `EnumDisplayMonitors` passes back the `&mut Vec<DisplayInfo>`
    // pointer we supplied, which outlives the synchronous enumeration.
    let displays = unsafe { &mut *(lparam as *mut Vec<DisplayInfo>) };
    // SAFETY: MONITORINFOEXW is a plain C struct whose zero value has a null
    // device-name string and zeroed geometry, both valid until filled below.
    let mut mi: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

    let mi_ptr: *mut MONITORINFOEXW = &raw mut mi;
    // SAFETY: `mi` is a zero-initialized MONITORINFOEXW with `cbSize` set, as
    // `GetMonitorInfoW` requires.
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

    // SAFETY: `ptr_displays` points at a local Vec that outlives this
    // synchronous call, and `monitor_enum_proc` only appends to it.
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

/// Owns a screen DC and releases it on drop.
#[derive(Debug)]
struct ScreenDc(HDC);

impl ScreenDc {
    fn acquire() -> Result<Self, CaptureError> {
        // SAFETY: a null window handle asks for the entire virtual screen.
        let hdc = unsafe { GetDC(ptr::null_mut()) };
        if hdc.is_null() {
            return Err(CaptureError::ScreenDc);
        }
        Ok(Self(hdc))
    }

    fn get(&self) -> HDC {
        self.0
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: this DC came from `GetDC(null)` and is released exactly once.
        unsafe {
            ReleaseDC(ptr::null_mut(), self.0);
        }
    }
}

/// Owns a memory DC and deletes it on drop.
#[derive(Debug)]
struct MemoryDc(HDC);

impl MemoryDc {
    fn create(screen: HDC) -> Result<Self, CaptureError> {
        // SAFETY: `screen` is a live DC owned by `ScreenDc`.
        let hdc = unsafe { CreateCompatibleDC(screen) };
        if hdc.is_null() {
            return Err(CaptureError::MemoryDc);
        }
        Ok(Self(hdc))
    }

    fn get(&self) -> HDC {
        self.0
    }
}

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: no bitmap is selected into this DC by the time it drops: the
        // `DibSection` field is declared first and restores the previous
        // bitmap before this DC is deleted.
        unsafe {
            DeleteDC(self.0);
        }
    }
}

/// Owns the DIB section selected into the memory DC.
///
/// `Drop` restores the bitmap that was selected before it, then deletes the
/// DIB. Deleting a bitmap while it is still selected into a DC is undefined,
/// so this order is part of the type's invariant.
#[derive(Debug)]
struct DibSection {
    hdc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
}

impl DibSection {
    fn create(hdc: HDC, width: u16, height: u16) -> Result<Self, CaptureError> {
        // SAFETY: BITMAPINFO is a plain C struct; zero is a valid start and
        // every field used by CreateDIBSection is set below.
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = i32::from(width);
        bmi.bmiHeader.biHeight = -i32::from(height); // Top-down DIB
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut raw_bits: *mut std::ffi::c_void = ptr::null_mut();
        // SAFETY: `bmi` describes a 32-bit top-down DIB and `raw_bits` is a
        // valid out-pointer for the section's base address.
        let bitmap = unsafe {
            CreateDIBSection(
                hdc,
                &bmi,
                DIB_RGB_COLORS,
                &mut raw_bits,
                ptr::null_mut() as HMODULE,
                0,
            )
        };

        if bitmap.is_null() || raw_bits.is_null() {
            if !bitmap.is_null() {
                // SAFETY: the bitmap was created above and is not selected.
                unsafe {
                    DeleteObject(bitmap);
                }
            }
            return Err(CaptureError::DibSection);
        }

        // SAFETY: `hdc` is a live memory DC and `bitmap` is a compatible DIB.
        // The returned handle is the previously selected object, restored in
        // `Drop` before the bitmap is deleted.
        let previous = unsafe { SelectObject(hdc, bitmap) };
        if previous.is_null() {
            // SAFETY: the bitmap was created above and was not selected.
            unsafe {
                DeleteObject(bitmap);
            }
            return Err(CaptureError::SelectObject);
        }

        Ok(Self {
            hdc,
            bitmap,
            previous,
            bits: raw_bits.cast::<u8>(),
        })
    }
}

impl Drop for DibSection {
    fn drop(&mut self) {
        // SAFETY: `previous` is the object `SelectObject` reported as selected
        // before `bitmap`, so this restores the DC to its original state.
        unsafe {
            SelectObject(self.hdc, self.previous);
        }
        // SAFETY: `bitmap` is no longer selected into any DC and was created
        // by `CreateDIBSection`, so it is deleted exactly once here.
        unsafe {
            DeleteObject(self.bitmap);
        }
    }
}

/// High-performance Windows GDI desktop capturer using DIB section direct memory access.
#[derive(Debug)]
pub struct WindowsGdiCapturer {
    pub display_id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    // Field order matters: the DIB is deselected/deleted before the memory DC
    // is deleted, and the memory DC before the screen DC is released.
    dib: DibSection,
    hdc_mem: MemoryDc,
    hdc_screen: ScreenDc,
    pool: FramePool,
}

// WindowsGdiCapturer owns GDI handles (MemoryDc, ScreenDc, DibSection) which
// have thread affinity under Win32 GDI (CreateCompatibleDC / SelectObject).
// Therefore, WindowsGdiCapturer does not implement Send or Sync; callers must
// keep it on the thread that created it.

impl WindowsGdiCapturer {
    /// Create a new capturer for a specific display.
    pub fn new(display: &DisplayInfo) -> Result<Self, CaptureError> {
        let width = u16::try_from(display.width).map_err(|_| CaptureError::Dimensions {
            width: display.width,
            height: display.height,
        })?;
        let height = u16::try_from(display.height).map_err(|_| CaptureError::Dimensions {
            width: display.width,
            height: display.height,
        })?;

        let hdc_screen = ScreenDc::acquire()?;
        let hdc_mem = MemoryDc::create(hdc_screen.get())?;
        let dib = DibSection::create(hdc_mem.get(), width, height)?;

        Ok(Self {
            display_id: display.id,
            x: display.x,
            y: display.y,
            width,
            height,
            dib,
            hdc_mem,
            hdc_screen,
            pool: FramePool::new(),
        })
    }

    /// Capture a frame, extract cursor info, convert BGRA to RGBA, and track dirty tiles.
    pub fn capture_frame(&mut self) -> Result<CapturedFrame, CaptureError> {
        let w = i32::from(self.width);
        let h = i32::from(self.height);
        let byte_len = (self.width as usize) * (self.height as usize) * 4;

        // SAFETY: `hdc_mem` has `dib` selected, and the DIB is `byte_len`
        // bytes. The screen DC and the monitor-relative origin are valid for
        // this capturer's lifetime.
        let success = unsafe {
            BitBlt(
                self.hdc_mem.get(),
                0,
                0,
                w,
                h,
                self.hdc_screen.get(),
                self.x,
                self.y,
                SRCCOPY | CAPTUREBLT,
            )
        };
        if success == 0 {
            return Err(CaptureError::BitBlt);
        }

        let mut rgba = self.pool.next(byte_len);
        // SAFETY: `CreateDIBSection` returned `bits` for a `byte_len`-byte
        // top-down BGRA buffer that stays alive for `&mut self`.
        let src_slice = unsafe { std::slice::from_raw_parts(self.dib.bits, byte_len) };
        for (src_chunk, dst_chunk) in src_slice.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
            dst_chunk[0] = src_chunk[2]; // R
            dst_chunk[1] = src_chunk[1]; // G
            dst_chunk[2] = src_chunk[0]; // B
            dst_chunk[3] = 255; // A
        }

        // Capture cursor position
        // SAFETY: POINT is a plain C struct; zero is a valid value and
        // GetCursorPos overwrites it.
        let mut pt: POINT = unsafe { std::mem::zeroed() };
        // SAFETY: `pt` is a valid POINT out-pointer.
        let cursor = if unsafe { GetCursorPos(&mut pt) } != 0 {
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

        // Calculate dirty tiles against the previous frame before this buffer
        // becomes the new previous frame.
        let dirty_rects =
            compute_dirty_rects_64x64(self.pool.previous(), &rgba, self.width, self.height);
        let rgba = self.pool.publish(rgba);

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

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{
        GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources,
    };

    fn gdi_objects() -> u32 {
        // SAFETY: `GetCurrentProcess` is a valid pseudo-handle and
        // `GR_GDIOBJECTS` is the documented flag for the GDI handle count.
        unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
    }

    #[test]
    fn oversized_display_is_a_typed_error() {
        let display = DisplayInfo {
            id: 0,
            name: "oversized".to_string(),
            x: 0,
            y: 0,
            width: 70_000,
            height: 1080,
            is_primary: true,
            scale_factor: 1.0,
        };
        assert_eq!(
            WindowsGdiCapturer::new(&display).unwrap_err(),
            CaptureError::Dimensions {
                width: 70_000,
                height: 1080
            }
        );
    }

    /// RUST-12: each capturer must release its screen DC, memory DC and DIB in
    /// the right order, including when the process creates them repeatedly.
    #[test]
    #[ignore = "needs an interactive display; checks the real GDI handle count"]
    fn gdi_capturer_create_destroy_does_not_leak_handles() {
        let display = enumerate_windows_displays()
            .into_iter()
            .next()
            .expect("at least one display");
        let before = gdi_objects();
        for _ in 0..100 {
            let mut capturer = WindowsGdiCapturer::new(&display).expect("capturer");
            let _ = capturer.capture_frame();
        }
        let after = gdi_objects();
        assert!(
            after <= before.saturating_add(2),
            "GDI objects grew from {before} to {after} over 100 capturers"
        );
    }

    /// EXTRA-13 / RUST-12: Verify the dedicated-thread ownership model.
    /// `WindowsGdiCapturer` is `!Send` and `!Sync` because Win32 memory DCs
    /// have thread affinity. It must be created and driven on a dedicated
    /// worker thread, with captured frames (`CapturedFrame: Send`) communicated
    /// over channels.
    #[test]
    #[ignore = "needs an interactive display"]
    fn gdi_capturer_runs_on_dedicated_thread_and_delivers_frames_via_channel() {
        let Some(display) = enumerate_windows_displays().into_iter().next() else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let mut capturer = WindowsGdiCapturer::new(&display).expect("create capturer");
            let result = capturer.capture_frame();
            tx.send(result).expect("send capture result over channel");
        });
        let result = rx.recv().expect("receive from owning thread");
        match result {
            Ok(frame) => {
                assert!(frame.width > 0);
                assert!(frame.height > 0);
                assert!(!frame.rgba.is_empty());
            }
            Err(CaptureError::BitBlt) => {
                // When running under a locked screen or non-interactive session,
                // Win32 BitBlt fails with ERROR_ACCESS_DENIED (5). Creation and
                // thread ownership succeeded.
            }
            Err(other) => panic!("unexpected capture error: {other:?}"),
        }
        worker.join().expect("join worker thread");
    }
}
