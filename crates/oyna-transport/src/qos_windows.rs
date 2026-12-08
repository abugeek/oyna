//! Windows qWAVE (Quality Windows Audio/Video Experience) priority marking (D7 / N1).
//!
//! Windows disables standard `IP_TOS` socket marking for non-administrator
//! and non-domain-policy applications. qWAVE (`qwave.dll`) allows user-mode
//! multimedia applications to establish priority flows that mark IP packets
//! with DSCP AF41 and map 802.11 frames to WMM Video priority (AC_VI).

#![allow(
    unsafe_code,
    clippy::borrow_as_ptr,
    clippy::ref_as_ptr,
    clippy::cast_possible_truncation,
    clippy::unnecessary_cast,
    clippy::ptr_as_ptr
)]

use std::net::SocketAddr;
use std::sync::Arc;

/// Traffic prioritization types supported by qWAVE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum QosTrafficType {
    /// Best effort traffic (default).
    BestEffort = 0,
    /// Background traffic.
    Background = 1,
    /// Excellent effort traffic.
    ExcellentEffort = 2,
    /// Audio/Video traffic, mapped to DSCP AF41 and 802.11 WMM Video priority (AC_VI).
    AudioVideo = 3,
    /// Voice traffic, mapped to DSCP EF and 802.11 WMM Voice priority (AC_VO).
    Voice = 4,
    /// Control traffic.
    Control = 5,
}

/// Abstraction over the Windows qWAVE API for unit testing and platform abstraction.
pub trait QosApi: Send + Sync + 'static {
    /// Creates a new qWAVE client handle.
    ///
    /// # Errors
    ///
    /// Returns error message on failure to initialize qWAVE.
    fn create_handle(&self) -> Result<usize, String>;

    /// Closes an existing qWAVE client handle.
    ///
    /// # Errors
    ///
    /// Returns error message on failure.
    fn close_handle(&self, handle: usize) -> Result<(), String>;

    /// Adds a connected UDP socket to a prioritized traffic flow.
    ///
    /// # Errors
    ///
    /// Returns error message if flow addition fails.
    fn add_socket_to_flow(
        &self,
        handle: usize,
        socket: usize,
        dest: SocketAddr,
        traffic_type: QosTrafficType,
    ) -> Result<u32, String>;

    /// Removes a socket from an active prioritized traffic flow.
    ///
    /// # Errors
    ///
    /// Returns error message on failure.
    fn remove_socket_from_flow(
        &self,
        handle: usize,
        socket: usize,
        flow_id: u32,
    ) -> Result<(), String>;
}

/// Real Windows implementation using `qwave.dll`.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, Copy, Default)]
pub struct WasapiQosApi;

#[cfg(target_os = "windows")]
impl QosApi for WasapiQosApi {
    fn create_handle(&self) -> Result<usize, String> {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::NetworkManagement::QoS::{QOS_VERSION, QOSCreateHandle};

        let version = QOS_VERSION {
            MajorVersion: 1,
            MinorVersion: 0,
        };
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: `version` points to a stack QOS_VERSION; `handle` is an out-pointer.
        let ok = unsafe { QOSCreateHandle(&version, &mut handle) };
        if ok == 0 || handle.is_null() {
            let err = std::io::Error::last_os_error();
            return Err(format!("QOSCreateHandle failed: {err}"));
        }
        Ok(handle as usize)
    }

    fn close_handle(&self, handle: usize) -> Result<(), String> {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::NetworkManagement::QoS::QOSCloseHandle;

        let h = handle as HANDLE;
        // SAFETY: `h` is a valid handle previously returned by QOSCreateHandle.
        let ok = unsafe { QOSCloseHandle(h) };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!("QOSCloseHandle failed: {err}"));
        }
        Ok(())
    }

    fn add_socket_to_flow(
        &self,
        handle: usize,
        socket: usize,
        dest: SocketAddr,
        traffic_type: QosTrafficType,
    ) -> Result<u32, String> {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::NetworkManagement::QoS::{
            QOS_NON_ADAPTIVE_FLOW, QOSAddSocketToFlow,
        };
        use windows_sys::Win32::Networking::WinSock::{
            AF_INET, AF_INET6, IN_ADDR, IN6_ADDR, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKET,
        };

        let mut flow_id: u32 = 0;
        let traffic = traffic_type as i32;

        let ok = match dest {
            SocketAddr::V4(v4) => {
                let sin = SOCKADDR_IN {
                    sin_family: AF_INET as u16,
                    sin_port: v4.port().to_be(),
                    sin_addr: IN_ADDR {
                        S_un: windows_sys::Win32::Networking::WinSock::IN_ADDR_0 {
                            S_addr: u32::from_ne_bytes(v4.ip().octets()),
                        },
                    },
                    sin_zero: [0; 8],
                };
                // SAFETY: sin is an initialized stack SOCKADDR_IN cast to *const SOCKADDR.
                unsafe {
                    QOSAddSocketToFlow(
                        handle as HANDLE,
                        socket as SOCKET,
                        &sin as *const SOCKADDR_IN as *const SOCKADDR,
                        traffic,
                        QOS_NON_ADAPTIVE_FLOW,
                        &mut flow_id,
                    )
                }
            }
            SocketAddr::V6(v6) => {
                let sin6 = SOCKADDR_IN6 {
                    sin6_family: AF_INET6 as u16,
                    sin6_port: v6.port().to_be(),
                    sin6_flowinfo: 0,
                    sin6_addr: IN6_ADDR {
                        u: windows_sys::Win32::Networking::WinSock::IN6_ADDR_0 {
                            Byte: v6.ip().octets(),
                        },
                    },
                    Anonymous: windows_sys::Win32::Networking::WinSock::SOCKADDR_IN6_0 {
                        sin6_scope_id: v6.scope_id(),
                    },
                };
                // SAFETY: sin6 is an initialized stack SOCKADDR_IN6 cast to *const SOCKADDR.
                unsafe {
                    QOSAddSocketToFlow(
                        handle as HANDLE,
                        socket as SOCKET,
                        &sin6 as *const SOCKADDR_IN6 as *const SOCKADDR,
                        traffic,
                        QOS_NON_ADAPTIVE_FLOW,
                        &mut flow_id,
                    )
                }
            }
        };

        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!("QOSAddSocketToFlow failed: {err}"));
        }
        Ok(flow_id)
    }

    fn remove_socket_from_flow(
        &self,
        handle: usize,
        socket: usize,
        flow_id: u32,
    ) -> Result<(), String> {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::NetworkManagement::QoS::QOSRemoveSocketFromFlow;
        use windows_sys::Win32::Networking::WinSock::SOCKET;

        // SAFETY: handle, socket and flow_id are valid references previously added to flow.
        let ok = unsafe { QOSRemoveSocketFromFlow(handle as HANDLE, socket as SOCKET, flow_id, 0) };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!("QOSRemoveSocketFromFlow failed: {err}"));
        }
        Ok(())
    }
}

/// Fallback implementation when compiling for non-Windows platforms.
#[cfg(not(target_os = "windows"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct FallbackQosApi;

#[cfg(not(target_os = "windows"))]
impl QosApi for FallbackQosApi {
    fn create_handle(&self) -> Result<usize, String> {
        Err("qWAVE is Windows-only".to_string())
    }

    fn close_handle(&self, _handle: usize) -> Result<(), String> {
        Ok(())
    }

    fn add_socket_to_flow(
        &self,
        _handle: usize,
        _socket: usize,
        _dest: SocketAddr,
        _traffic_type: QosTrafficType,
    ) -> Result<u32, String> {
        Err("qWAVE is Windows-only".to_string())
    }

    fn remove_socket_from_flow(
        &self,
        _handle: usize,
        _socket: usize,
        _flow_id: u32,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub type DefaultQosApi = WasapiQosApi;

#[cfg(not(target_os = "windows"))]
pub type DefaultQosApi = FallbackQosApi;

/// RAII guard maintaining an active qWAVE socket priority flow.
///
/// Removes the socket from the flow and closes the client handle on drop.
#[derive(Debug)]
pub struct QosFlowGuard<A: QosApi = DefaultQosApi> {
    api: Arc<A>,
    handle: usize,
    socket: usize,
    flow_id: u32,
    closed: bool,
}

impl<A: QosApi> QosFlowGuard<A> {
    /// Creates a new guard for an active qWAVE flow.
    #[must_use]
    pub fn new(api: Arc<A>, handle: usize, socket: usize, flow_id: u32) -> Self {
        Self {
            api,
            handle,
            socket,
            flow_id,
            closed: false,
        }
    }

    /// Flow id allocated by qWAVE.
    #[must_use]
    pub fn flow_id(&self) -> u32 {
        self.flow_id
    }
}

impl<A: QosApi> Drop for QosFlowGuard<A> {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            if let Err(error) =
                self.api
                    .remove_socket_from_flow(self.handle, self.socket, self.flow_id)
            {
                tracing::debug!(%error, flow_id = self.flow_id, "failed to remove socket from qWAVE flow");
            }
            if let Err(error) = self.api.close_handle(self.handle) {
                tracing::debug!(%error, "failed to close qWAVE handle");
            }
        }
    }
}

/// Applies qWAVE priority marking to a raw socket handle on Windows.
#[cfg(target_os = "windows")]
#[must_use]
pub fn apply_qwave_marking_raw(
    raw_socket: usize,
    dest: SocketAddr,
    traffic_type: QosTrafficType,
) -> Option<QosFlowGuard<DefaultQosApi>> {
    let api = Arc::new(WasapiQosApi);
    let handle = match api.create_handle() {
        Ok(h) => h,
        Err(err) => {
            tracing::debug!(%err, "qWAVE not available on this system; skipping flow priority");
            return None;
        }
    };
    let flow_id = match api.add_socket_to_flow(handle, raw_socket, dest, traffic_type) {
        Ok(fid) => fid,
        Err(err) => {
            tracing::debug!(%err, %dest, "failed to add socket to qWAVE flow; continuing without QoS");
            if let Err(close_err) = api.close_handle(handle) {
                tracing::debug!(%close_err, "failed to close qWAVE handle after flow error");
            }
            return None;
        }
    };
    tracing::info!(%dest, ?traffic_type, flow_id, "Windows qWAVE Wi-Fi priority flow established");
    Some(QosFlowGuard::new(api, handle, raw_socket, flow_id))
}

/// Applies qWAVE priority marking to any socket implementing `AsRawSocket` on Windows.
///
/// On non-Windows platforms, returns `None` (Unix platforms use standard `IP_TOS`).
#[cfg(target_os = "windows")]
#[must_use]
pub fn apply_qwave_marking<S: std::os::windows::io::AsRawSocket>(
    socket: &S,
    dest: SocketAddr,
    traffic_type: QosTrafficType,
) -> Option<QosFlowGuard<DefaultQosApi>> {
    let raw_sock = socket.as_raw_socket() as usize;
    apply_qwave_marking_raw(raw_sock, dest, traffic_type)
}

/// Fallback for non-Windows platforms.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn apply_qwave_marking<S>(
    _socket: &S,
    _dest: SocketAddr,
    _traffic_type: QosTrafficType,
) -> Option<QosFlowGuard<DefaultQosApi>> {
    None
}

/// Fallback for non-Windows platforms.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn apply_qwave_marking_raw(
    _raw_socket: usize,
    _dest: SocketAddr,
    _traffic_type: QosTrafficType,
) -> Option<QosFlowGuard<DefaultQosApi>> {
    None
}

/// RAII guard for 1 ms Windows multimedia timer resolution (`timeBeginPeriod(1)`).
///
/// Windows defaults to a ~15.6 ms system clock tick; without this, sub-4 ms
/// `Condvar::wait_timeout` sleeps in the UDP pacer and viewer NACK/input loops
/// quantize to 15.6 ms. No-op on non-Windows platforms.
#[derive(Debug)]
pub struct HighResTimerGuard {
    active: bool,
}

impl HighResTimerGuard {
    /// Requests 1 ms timer resolution on Windows for the lifetime of this guard.
    #[must_use]
    pub fn acquire() -> Self {
        #[cfg(target_os = "windows")]
        {
            // SAFETY: WinMM `timeBeginPeriod(1)` takes a plain `u32` period (1 ms) with
            // no pointers and is balanced 1:1 by `timeEndPeriod(1)` in `Drop`.
            let active = unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) } == 0;
            Self { active }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self { active: false }
        }
    }

    /// Returns whether 1 ms timer resolution was acquired.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        if self.active {
            // SAFETY: Paired 1:1 with the successful `timeBeginPeriod(1)` call in `acquire()`.
            unsafe {
                windows_sys::Win32::Media::timeEndPeriod(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct MockState {
        handles_created: usize,
        handles_closed: usize,
        flows_added: usize,
        flows_removed: usize,
        last_traffic_type: Option<QosTrafficType>,
    }

    #[derive(Debug, Clone, Default)]
    struct MockQosApi(Arc<Mutex<MockState>>);

    impl QosApi for MockQosApi {
        fn create_handle(&self) -> Result<usize, String> {
            let mut state = self.0.lock().expect("lock");
            state.handles_created += 1;
            Ok(state.handles_created)
        }

        fn close_handle(&self, _handle: usize) -> Result<(), String> {
            let mut state = self.0.lock().expect("lock");
            state.handles_closed += 1;
            Ok(())
        }

        fn add_socket_to_flow(
            &self,
            _handle: usize,
            _socket: usize,
            _dest: SocketAddr,
            traffic_type: QosTrafficType,
        ) -> Result<u32, String> {
            let mut state = self.0.lock().expect("lock");
            state.flows_added += 1;
            state.last_traffic_type = Some(traffic_type);
            let offset = u32::try_from(state.flows_added).unwrap_or(0);
            Ok(100 + offset)
        }

        fn remove_socket_from_flow(
            &self,
            _handle: usize,
            _socket: usize,
            _flow_id: u32,
        ) -> Result<(), String> {
            let mut state = self.0.lock().expect("lock");
            state.flows_removed += 1;
            Ok(())
        }
    }

    #[test]
    fn test_qos_flow_guard_lifecycle() {
        let api = Arc::new(MockQosApi::default());
        let handle = api.create_handle().expect("handle");
        assert_eq!(api.0.lock().expect("lock").handles_created, 1);

        let dest: SocketAddr = "192.168.1.50:5902".parse().expect("addr");
        let flow_id = api
            .add_socket_to_flow(handle, 42, dest, QosTrafficType::AudioVideo)
            .expect("flow");
        assert_eq!(flow_id, 101);
        assert_eq!(
            api.0.lock().expect("lock").last_traffic_type,
            Some(QosTrafficType::AudioVideo)
        );

        {
            let guard = QosFlowGuard::new(Arc::clone(&api), handle, 42, flow_id);
            assert_eq!(guard.flow_id(), 101);
        } // guard dropped here

        let state = api.0.lock().expect("lock");
        assert_eq!(state.flows_removed, 1, "flow was removed on drop");
        assert_eq!(state.handles_closed, 1, "handle was closed on drop");
    }

    #[test]
    fn test_high_res_timer_guard() {
        let guard = HighResTimerGuard::acquire();
        #[cfg(target_os = "windows")]
        {
            assert!(guard.is_active(), "timeBeginPeriod(1) should succeed");
            let t0 = std::time::Instant::now();
            std::thread::sleep(std::time::Duration::from_millis(2));
            let elapsed = t0.elapsed();
            assert!(
                elapsed < std::time::Duration::from_millis(12),
                "sleep(2ms) with 1ms timer took {elapsed:?}"
            );
        }
        drop(guard);
    }
}
