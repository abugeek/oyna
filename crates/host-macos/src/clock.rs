//! The host monotonic clock.

use oyna_host_engine::HostClock;

use crate::sys;

/// `CLOCK_UPTIME_RAW` in microseconds, the clock the capture and encode
/// timestamps use and the same one the Swift host reads through
/// `DispatchTime.now()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacClock;

impl HostClock for MacClock {
    fn now_us(&self) -> u64 {
        sys::monotonic_now_us()
    }
}
