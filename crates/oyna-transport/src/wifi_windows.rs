//! Windows WLAN Media Streaming Mode (Plan 10 N1 / M4 & Phase 2 D7).
//!
//! Windows WLAN background channel scanning (which occurs every 60 seconds)
//! causes periodic 100–200ms latency spikes and frame drops on Wi-Fi links.
//! Enabling Media Streaming Mode (`wlan_intf_opcode_media_streaming_mode`)
//! suppresses background network scanning while an active streaming session is running.
//!
//! When the handle is closed on drop, Windows automatically clears the media
//! streaming mode and restores normal background scanning.

#![allow(
    unsafe_code,
    clippy::borrow_as_ptr,
    clippy::ref_as_ptr,
    clippy::cast_possible_truncation,
    clippy::unnecessary_cast,
    clippy::ptr_as_ptr
)]

use std::sync::Arc;

/// Abstraction over the Windows WLAN API for testing and platform abstraction.
pub trait WlanApi: Send + Sync + 'static {
    /// Opens a new WLAN client handle.
    ///
    /// # Errors
    ///
    /// Returns an error if the WLAN service is unavailable or handle allocation fails.
    fn open_handle(&self) -> Result<usize, String>;

    /// Closes an open WLAN client handle.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    fn close_handle(&self, handle: usize) -> Result<(), String>;

    /// Enumerates all Wi-Fi interfaces currently present on the system.
    ///
    /// Returns interface GUID raw bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if interface enumeration fails.
    fn enum_interfaces(&self, handle: usize) -> Result<Vec<[u8; 16]>, String>;

    /// Sets or clears media streaming mode on the specified interface.
    ///
    /// # Errors
    ///
    /// Returns an error if applying the setting fails.
    fn set_media_streaming_mode(
        &self,
        handle: usize,
        guid_bytes: &[u8; 16],
        enable: bool,
    ) -> Result<(), String>;
}

/// Real Windows implementation using `wlanapi.dll`.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, Copy, Default)]
pub struct RealWlanApi;

#[cfg(target_os = "windows")]
impl WlanApi for RealWlanApi {
    fn open_handle(&self) -> Result<usize, String> {
        use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
        use windows_sys::Win32::NetworkManagement::WiFi::WlanOpenHandle;

        let mut negotiated_version = 0u32;
        let mut handle: HANDLE = std::ptr::null_mut();
        // Client version 2: Vista / Windows 7 / 8 / 10 / 11
        // SAFETY: handle is an out-pointer to receive the client handle.
        let status =
            unsafe { WlanOpenHandle(2, std::ptr::null(), &mut negotiated_version, &mut handle) };
        if status != ERROR_SUCCESS || handle.is_null() {
            return Err(format!("WlanOpenHandle failed with status {status}"));
        }
        Ok(handle as usize)
    }

    fn close_handle(&self, handle: usize) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
        use windows_sys::Win32::NetworkManagement::WiFi::WlanCloseHandle;

        let h = handle as HANDLE;
        // SAFETY: h is a valid handle returned by WlanOpenHandle.
        let status = unsafe { WlanCloseHandle(h, std::ptr::null_mut()) };
        if status != ERROR_SUCCESS {
            return Err(format!("WlanCloseHandle failed with status {status}"));
        }
        Ok(())
    }

    fn enum_interfaces(&self, handle: usize) -> Result<Vec<[u8; 16]>, String> {
        use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
        use windows_sys::Win32::NetworkManagement::WiFi::{
            WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WlanEnumInterfaces, WlanFreeMemory,
        };

        let h = handle as HANDLE;
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: list_ptr receives a pointer to a newly allocated WLAN_INTERFACE_INFO_LIST.
        let status = unsafe { WlanEnumInterfaces(h, std::ptr::null(), &mut list_ptr) };
        if status != ERROR_SUCCESS || list_ptr.is_null() {
            return Err(format!("WlanEnumInterfaces failed with status {status}"));
        }

        let mut guids = Vec::new();
        // SAFETY: list_ptr is non-null and valid. Memory must be freed with WlanFreeMemory.
        unsafe {
            let count = (*list_ptr).dwNumberOfItems as usize;
            let first_info_ptr = (*list_ptr).InterfaceInfo.as_ptr();
            for i in 0..count {
                let info_ptr: *const WLAN_INTERFACE_INFO = first_info_ptr.add(i);
                let guid = (*info_ptr).InterfaceGuid;
                let mut bytes = [0u8; 16];
                bytes[0..4].copy_from_slice(&guid.data1.to_ne_bytes());
                bytes[4..6].copy_from_slice(&guid.data2.to_ne_bytes());
                bytes[6..8].copy_from_slice(&guid.data3.to_ne_bytes());
                bytes[8..16].copy_from_slice(&guid.data4);
                guids.push(bytes);
            }
            WlanFreeMemory(list_ptr.cast());
        }

        Ok(guids)
    }

    fn set_media_streaming_mode(
        &self,
        handle: usize,
        guid_bytes: &[u8; 16],
        enable: bool,
    ) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{BOOL, ERROR_SUCCESS, HANDLE};
        use windows_sys::Win32::NetworkManagement::WiFi::{
            WlanSetInterface, wlan_intf_opcode_media_streaming_mode,
        };
        use windows_sys::core::GUID;

        let guid = GUID {
            data1: u32::from_ne_bytes([guid_bytes[0], guid_bytes[1], guid_bytes[2], guid_bytes[3]]),
            data2: u16::from_ne_bytes([guid_bytes[4], guid_bytes[5]]),
            data3: u16::from_ne_bytes([guid_bytes[6], guid_bytes[7]]),
            data4: [
                guid_bytes[8],
                guid_bytes[9],
                guid_bytes[10],
                guid_bytes[11],
                guid_bytes[12],
                guid_bytes[13],
                guid_bytes[14],
                guid_bytes[15],
            ],
        };

        let val: BOOL = i32::from(enable);
        let h = handle as HANDLE;
        // SAFETY: guid is a valid stack GUID; val is an initialized BOOL.
        let status = unsafe {
            WlanSetInterface(
                h,
                &guid,
                wlan_intf_opcode_media_streaming_mode,
                std::mem::size_of::<BOOL>() as u32,
                (&val as *const BOOL).cast(),
                std::ptr::null(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "WlanSetInterface media streaming mode failed: status {status}"
            ));
        }
        Ok(())
    }
}

/// Fallback implementation when compiling for non-Windows platforms.
#[cfg(not(target_os = "windows"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct FallbackWlanApi;

#[cfg(not(target_os = "windows"))]
impl WlanApi for FallbackWlanApi {
    fn open_handle(&self) -> Result<usize, String> {
        Err("WLAN Media Streaming Mode is Windows-only".to_string())
    }

    fn close_handle(&self, _handle: usize) -> Result<(), String> {
        Ok(())
    }

    fn enum_interfaces(&self, _handle: usize) -> Result<Vec<[u8; 16]>, String> {
        Ok(Vec::new())
    }

    fn set_media_streaming_mode(
        &self,
        _handle: usize,
        _guid_bytes: &[u8; 16],
        _enable: bool,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub type DefaultWlanApi = RealWlanApi;

#[cfg(not(target_os = "windows"))]
pub type DefaultWlanApi = FallbackWlanApi;

/// RAII guard holding Windows WLAN Media Streaming Mode.
///
/// Disables media streaming mode and closes the client handle on drop, restoring
/// normal background channel scanning.
#[derive(Debug)]
pub struct WlanMediaStreamingGuard<A: WlanApi = DefaultWlanApi> {
    api: Arc<A>,
    handle: usize,
    interfaces: Vec<[u8; 16]>,
    closed: bool,
}

impl<A: WlanApi> WlanMediaStreamingGuard<A> {
    /// Creates a new guard for an active WLAN client session.
    #[must_use]
    pub fn new(api: Arc<A>, handle: usize, interfaces: Vec<[u8; 16]>) -> Self {
        Self {
            api,
            handle,
            interfaces,
            closed: false,
        }
    }

    /// Number of active Wi-Fi interfaces prioritized for media streaming.
    #[must_use]
    pub fn interface_count(&self) -> usize {
        self.interfaces.len()
    }
}

impl<A: WlanApi> Drop for WlanMediaStreamingGuard<A> {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            for guid in &self.interfaces {
                if let Err(error) = self.api.set_media_streaming_mode(self.handle, guid, false) {
                    tracing::debug!(%error, "failed to disable media streaming mode on interface");
                }
            }
            if let Err(error) = self.api.close_handle(self.handle) {
                tracing::debug!(%error, "failed to close WLAN client handle");
            }
            tracing::info!("Windows WLAN media streaming mode released; background scan restored");
        }
    }
}

/// Enables Windows WLAN Media Streaming Mode on all available Wi-Fi interfaces.
///
/// Suppresses periodic background channel scans during an active streaming session.
/// Returns `None` on non-Windows platforms, systems without Wi-Fi adapters, or if
/// the WLAN AutoConfig service is stopped.
#[cfg(target_os = "windows")]
#[must_use]
pub fn enable_media_streaming_mode() -> Option<WlanMediaStreamingGuard<DefaultWlanApi>> {
    let api = Arc::new(RealWlanApi);
    let handle = match api.open_handle() {
        Ok(h) => h,
        Err(err) => {
            tracing::debug!(%err, "WLAN service not available; skipping media streaming mode");
            return None;
        }
    };

    let interfaces = match api.enum_interfaces(handle) {
        Ok(list) => list,
        Err(err) => {
            tracing::debug!(%err, "failed to enumerate WLAN interfaces; skipping media streaming mode");
            let _ = api.close_handle(handle);
            return None;
        }
    };

    if interfaces.is_empty() {
        tracing::debug!("no Wi-Fi interfaces found; skipping media streaming mode");
        let _ = api.close_handle(handle);
        return None;
    }

    let mut enabled_interfaces = Vec::new();
    for guid in interfaces {
        match api.set_media_streaming_mode(handle, &guid, true) {
            Ok(()) => enabled_interfaces.push(guid),
            Err(err) => {
                tracing::debug!(%err, "failed to enable media streaming mode on WLAN interface");
            }
        }
    }

    if enabled_interfaces.is_empty() {
        tracing::debug!("failed to enable media streaming mode on any WLAN interface");
        let _ = api.close_handle(handle);
        return None;
    }

    tracing::info!(
        interfaces = enabled_interfaces.len(),
        "Windows WLAN media streaming mode enabled (background scans suppressed)"
    );
    Some(WlanMediaStreamingGuard::new(
        api,
        handle,
        enabled_interfaces,
    ))
}

/// Fallback for non-Windows platforms.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn enable_media_streaming_mode() -> Option<WlanMediaStreamingGuard<DefaultWlanApi>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct MockState {
        handles_opened: usize,
        handles_closed: usize,
        interfaces_enabled: usize,
        interfaces_disabled: usize,
    }

    #[derive(Debug, Clone, Default)]
    struct MockWlanApi {
        state: Arc<Mutex<MockState>>,
        mock_interfaces: Vec<[u8; 16]>,
    }

    impl WlanApi for MockWlanApi {
        fn open_handle(&self) -> Result<usize, String> {
            let mut s = self.state.lock().expect("lock");
            s.handles_opened += 1;
            Ok(s.handles_opened)
        }

        fn close_handle(&self, _handle: usize) -> Result<(), String> {
            let mut s = self.state.lock().expect("lock");
            s.handles_closed += 1;
            Ok(())
        }

        fn enum_interfaces(&self, _handle: usize) -> Result<Vec<[u8; 16]>, String> {
            Ok(self.mock_interfaces.clone())
        }

        fn set_media_streaming_mode(
            &self,
            _handle: usize,
            _guid_bytes: &[u8; 16],
            enable: bool,
        ) -> Result<(), String> {
            let mut s = self.state.lock().expect("lock");
            if enable {
                s.interfaces_enabled += 1;
            } else {
                s.interfaces_disabled += 1;
            }
            Ok(())
        }
    }

    #[test]
    fn test_media_streaming_guard_lifecycle() {
        let api = Arc::new(MockWlanApi {
            state: Arc::new(Mutex::new(MockState::default())),
            mock_interfaces: vec![[1u8; 16], [2u8; 16]],
        });

        let handle = api.open_handle().expect("open");
        let interfaces = api.enum_interfaces(handle).expect("enum");
        assert_eq!(interfaces.len(), 2);

        for guid in &interfaces {
            api.set_media_streaming_mode(handle, guid, true)
                .expect("enable");
        }
        assert_eq!(api.state.lock().expect("lock").interfaces_enabled, 2);

        {
            let guard = WlanMediaStreamingGuard::new(Arc::clone(&api), handle, interfaces);
            assert_eq!(guard.interface_count(), 2);
        } // guard dropped here

        let s = api.state.lock().expect("lock");
        assert_eq!(
            s.interfaces_disabled, 2,
            "both interfaces restored to normal scan"
        );
        assert_eq!(s.handles_closed, 1, "WLAN handle closed on drop");
    }
}
