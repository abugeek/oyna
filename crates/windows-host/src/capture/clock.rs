use std::sync::OnceLock;
use windows::Win32::System::Performance::QueryPerformanceCounter;
use windows::Win32::System::Performance::QueryPerformanceFrequency;
/// Returns a system-wide microsecond clock.
///
/// `Instant::now()` has an arbitrary process-local origin, so a WGC worker in
/// another process cannot share PTS or host timing values with its parent.
/// QPC is monotonic and has the same origin (boot) in every process on the
/// machine, which lets the parent and worker exchange capture/send stamps
/// directly and keeps audio and video on one session timeline.
pub fn host_monotonic_us() -> u64 {
    let frequency = qpc_frequency();
    let mut counter = 0i64;
    // SAFETY: `counter` is a valid out-pointer for QueryPerformanceCounter.
    if unsafe { QueryPerformanceCounter(&mut counter) }.is_err() || counter < 0 {
        return 0;
    }
    let micros =
        u128::try_from(counter).unwrap_or(0) * 1_000_000 / u128::try_from(frequency).unwrap_or(1);
    u64::try_from(micros).unwrap_or(u64::MAX)
}

/// QPC ticks per second, falling back to 1 so callers never divide by zero.
fn qpc_frequency() -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut value = 0i64;
        // SAFETY: `value` is a valid out-pointer for QueryPerformanceFrequency.
        if unsafe { QueryPerformanceFrequency(&mut value) }.is_err() || value <= 0 {
            1
        } else {
            value
        }
    })
}

/// Converts a raw QPC value from WASAPI into [host_monotonic_us] units.
///
/// `IAudioCaptureClient::GetBuffer` reports the performance counter at which
/// the endpoint rendered the first frame of the packet, which is the moment
/// the audio was actually audible rather than when the capture thread woke.
pub fn qpc_us(qpc: u64) -> u64 {
    let micros = u128::from(qpc) * 1_000_000 / u128::try_from(qpc_frequency()).unwrap_or(1);
    u64::try_from(micros).unwrap_or(u64::MAX)
}
